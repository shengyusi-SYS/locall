//! A service flow owns its route, admission and forwarding lifetime.
use bytes::BytesMut;
use iroh::endpoint::{RecvStream, SendStream};
use noq::StreamAffinity;
use std::{io::Cursor, sync::Arc};
use tokio::{
    io::{AsyncReadExt, copy_bidirectional},
    net::TcpStream,
};
use tokio_util::io::InspectWriter;

use super::{
    Entry, Key, Lease, Node, Response, ServiceRequest, Session, Streams, TransportRuntime,
    incompatible, links::Route, peer_error, send_control, service_handshake,
};
use crate::{CoreError, LinkMode, Result, transport::stream_ended};

impl TransportRuntime {
    pub(super) async fn prepare_access(
        &self,
        node: &Node,
        entry: &Entry,
        request: impl Future<Output = Result<ServiceRequest>>,
    ) -> Result<(Lease, ServiceRequest)> {
        let key = Key::outgoing(entry);
        let pending = self.services.prepare(&key);
        async {
            let request = request.await?;
            let lease = service_handshake(self.bind_outgoing(node, &pending)).await?;
            lease.session.ready_path().await?;
            Ok((lease, request))
        }
        .await
        .inspect_err(|error: &CoreError| {
            pending
                .activity
                .attempt(&entry.endpoint_id, Some(error.clone()))
        })
    }

    pub(crate) async fn forward_outgoing(
        &self,
        node: &Node,
        entry: &Arc<Entry>,
        tcp: TcpStream,
    ) -> Result<()> {
        let (lease, request) = self
            .prepare_access(node, entry, async {
                Ok(ServiceRequest::Open {
                    endpoint_id: entry.endpoint_id.clone(),
                })
            })
            .await?;
        let (flow, (send, recv, prefix)) = lease
            .open(
                node,
                entry,
                request,
                async |reply, (send, recv), prefix| match reply {
                    Response::Ready => Ok((send, recv, prefix)),
                    _ => Err(incompatible()),
                },
            )
            .await?;
        flow.forward(tcp, send, recv, prefix).await
    }
}

/// A business stream follows the service route from Open through the last byte.
/// Dropping any noq SendStream clone finishes the stream, so the handle used
/// to change its affinity must live as long as the writer.
pub(super) struct Flow<'s> {
    pub(super) session: &'s Session,
    sender: SendStream,
    active: bool,
}

impl Lease {
    pub(super) async fn open<T>(
        &self,
        node: &Node,
        entry: &Arc<Entry>,
        request: ServiceRequest,
        accept: impl AsyncFnOnce(Response, Streams, BytesMut) -> Result<T>,
    ) -> Result<(Flow<'_>, T)> {
        let session = &self.session;
        let opened = self
            .admit(
                &entry.endpoint_id,
                session.connection.open_bi(),
                async |mut send, mut recv| {
                    send_control(node, &mut send, request).await?;
                    let (reply, prefix) = session.read_reply(node, &mut recv).await?;
                    accept(reply, (send, recv), prefix).await
                },
            )
            .await?;
        node.record_entry_error(entry, None).await;
        Ok(opened)
    }

    // An idle direct path can outlive the entire admission timeout. Arm
    // failover before sending Open, but only count an accepted flow as active.
    pub(super) async fn admit<T, E: std::fmt::Display>(
        &self,
        endpoint_id: &str,
        streams: impl Future<Output = std::result::Result<Streams, E>>,
        handshake: impl AsyncFnOnce(SendStream, RecvStream) -> Result<T>,
    ) -> Result<(Flow<'_>, T)> {
        let session = &self.session;
        let result = service_handshake(async {
            let (send, recv) = streams.await.map_err(peer_error)?;
            let mut flow = Flow::new(session, send.clone());
            let channel = flow.on_path(Route::primary, handshake(send, recv)).await?;
            session.usage.lock().unwrap().active_flows += 1;
            flow.active = true;
            Ok((flow, channel))
        })
        .await;
        session
            .activity
            .attempt(endpoint_id, result.as_ref().err().cloned());
        result
    }
}

impl Drop for Flow<'_> {
    fn drop(&mut self) {
        let session = self.session;
        let mut usage = session.usage.lock().unwrap();
        if self.active {
            usage.active_flows -= 1;
            if usage.active_flows == 0 {
                session.activity.idle();
            }
        }
        usage.business_flows -= 1;
        if usage.business_flows == 0 {
            session.refresh_liveness(&mut usage);
        }
    }
}

impl<'s> Flow<'s> {
    fn new(session: &'s Session, sender: SendStream) -> Self {
        {
            let mut usage = session.usage.lock().unwrap();
            usage.business_flows += 1;
            if usage.business_flows == 1 {
                session.refresh_liveness(&mut usage);
            }
        }
        Self {
            session,
            sender,
            active: false,
        }
    }

    pub(super) async fn forward(
        mut self,
        mut tcp: TcpStream,
        send: SendStream,
        recv: RecvStream,
        prefix: BytesMut,
    ) -> Result<()> {
        let session = self.session;
        let activity = &session.activity;
        let (read, write) = tcp.split();
        let write = session.pressure.receiver.writer(write);
        let mut tcp = tokio::io::join(
            read,
            InspectWriter::new(write, |bytes: &[u8]| activity.received(bytes.len())),
        );
        let send = session.pressure.sender.writer(send);
        let send = InspectWriter::new(send, |bytes: &[u8]| activity.sent(bytes.len()));
        let mut stream = tokio::io::join(Cursor::new(prefix).chain(recv), send);
        self.on_path(Route::affinity, async {
            stream_ended(copy_bidirectional(&mut tcp, &mut stream).await)
        })
        .await
    }

    /// Track path changes even when a flow is waiting for send credit. The
    /// control stream that owns a datagram mapping must follow its data too.
    pub(super) async fn on_path<T>(
        &mut self,
        policy: fn(&Route) -> StreamAffinity,
        operation: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let session = self.session;
        let mut path = session.path.subscribe();
        let mut started = false;
        tokio::pin!(operation);
        loop {
            let affinity = match path.borrow_and_update().as_ref() {
                Some(route) => policy(route),
                None if session.link.mode == LinkMode::Auto => StreamAffinity::Block,
                None => {
                    let _ = self.sender.reset(0u32.into());
                    return Err(session.unavailable());
                }
            };
            // After the first write a half-closed sender can still be receiving.
            let update = self.sender.set_affinity(affinity);
            if !started {
                update.map_err(peer_error)?;
                started = true;
            }
            tokio::select! {
                result = &mut operation => return result,
                _ = path.changed() => {},
            }
        }
    }
}
