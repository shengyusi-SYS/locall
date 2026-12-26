//! A reliable service stream opens and owns a UDP mapping. Closing either
//! half ends it, including when the target changes or a grant is revoked.
use super::{
    CoreError, Entry, Key, Lease, Node, RecvStream, Response, Result, SendStream, ServiceRequest,
    StreamAffinity, TransportRuntime, datagrams::Registration, demand::Writer, links::Route,
    peer_error, send_control,
};
use crate::{OpenPermit, Priority, Protocol, adapter};
use bytes::{Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use std::{
    io::Cursor,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::UdpSocket,
    sync::{mpsc, oneshot},
};
use tokio_util::codec::{FramedRead, FramedWrite, LengthDelimitedCodec};

const IDLE: Duration = Duration::from_secs(60);
use super::datagrams::MAX_PAYLOAD as MAX_PACKET;

type Script = (String, String);

#[derive(Default)]
struct Policy {
    priority: Priority,
    reliable: bool,
    script: Option<Script>,
}

impl OpenPermit {
    async fn udp_policy(&self, digest: Option<String>) -> Result<Policy> {
        self.verify_target(Protocol::Udp).await?;
        if self.adapter.as_ref().map(|a| &a.digest) != digest.as_ref() {
            return Err(CoreError::new(
                "SERVICE_RULE_CHANGED",
                "The app adapter changed. Refresh the service",
            ));
        }
        let Some(digest) = digest else {
            return Ok(Policy::default());
        };
        let package = self.node.adapter(digest).await?;
        let channel = package
            .channels
            .into_iter()
            .find(|c| Some(&c.key) == self.channel.as_ref())
            .ok_or_else(CoreError::not_found)?;
        Ok(Policy {
            priority: channel.priority,
            reliable: channel.reliable,
            script: package.provider_script.map(|source| (source, channel.key)),
        })
    }
}

enum Local {
    Source {
        socket: Arc<UdpSocket>,
        address: SocketAddr,
        rx: mpsc::Receiver<Bytes>,
    },
    Target {
        socket: UdpSocket,
        buffer: Vec<u8>,
    },
}

fn target_error(error: std::io::Error) -> CoreError {
    tracing::debug!(%error, "local UDP socket failed");
    CoreError::new("TARGET_UNAVAILABLE", "Local UDP port unavailable")
}

impl Local {
    async fn target(address: SocketAddr) -> Result<Self> {
        let ip = if address.is_ipv4() {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        };
        let socket = UdpSocket::bind((ip, 0)).await.map_err(target_error)?;
        socket.connect(address).await.map_err(target_error)?;
        Ok(Self::Target {
            socket,
            buffer: vec![0; MAX_PACKET],
        })
    }

    async fn receive(&mut self) -> Result<Option<Bytes>> {
        match self {
            Self::Source { rx, .. } => Ok(rx.recv().await),
            Self::Target { socket, buffer } => {
                let len = socket.recv(buffer).await.map_err(target_error)?;
                Ok(Some(Bytes::copy_from_slice(&buffer[..len])))
            }
        }
    }

    async fn send(&self, packet: &[u8]) -> Result<()> {
        match self {
            Self::Source {
                socket, address, ..
            } => socket.send_to(packet, *address).await,
            Self::Target { socket, .. } => socket.send(packet).await,
        }
        .map_err(target_error)?;
        Ok(())
    }
}

type Reader = FramedRead<tokio::io::Chain<Cursor<BytesMut>, RecvStream>, LengthDelimitedCodec>;

struct Wire<'a> {
    registration: Option<Registration<'a>>,
    priority: Priority,
    reader: Reader,
    writer: FramedWrite<Writer<'a, SendStream>, LengthDelimitedCodec>,
}

impl<'a> Wire<'a> {
    fn new(
        registration: Option<Registration<'a>>,
        priority: Priority,
        send: Writer<'a, SendStream>,
        recv: RecvStream,
        prefix: BytesMut,
    ) -> Self {
        let codec = LengthDelimitedCodec::builder()
            .max_frame_length(MAX_PACKET)
            .new_codec();
        Self {
            registration,
            priority,
            reader: FramedRead::new(Cursor::new(prefix).chain(recv), codec.clone()),
            writer: FramedWrite::new(send, codec),
        }
    }

    async fn receive(
        reader: &mut Reader,
        registration: &mut Option<Registration<'_>>,
    ) -> Result<Option<Bytes>> {
        if let Some(d) = registration {
            tokio::select! {
                packet = d.recv() => Ok(packet),
                _ = reader.next() => Ok(None),
            }
        } else {
            reader
                .next()
                .await
                .transpose()
                .map(|data| data.map(BytesMut::freeze))
                .map_err(peer_error)
        }
    }

    async fn inspect(&mut self, (source, channel): Script) -> Result<Bytes> {
        let initial = Self::receive(&mut self.reader, &mut self.registration)
            .await?
            .ok_or_else(|| peer_error("no first UDP packet"))?;
        let outcome = adapter::accept_packet(source, channel, initial.clone()).await;
        let response = match &outcome {
            Ok(()) => Bytes::new(),
            Err(error) => {
                Bytes::from(serde_json::to_vec(error).map_err(|_| CoreError::internal())?)
            }
        };
        self.writer.send(response).await.map_err(peer_error)?;
        outcome.map(|()| initial)
    }

    async fn accepted(&mut self) -> Result<()> {
        let reply = self
            .reader
            .next()
            .await
            .ok_or_else(|| peer_error("UDP session closed"))?
            .map_err(peer_error)?;
        if reply.is_empty() {
            Ok(())
        } else {
            Err(serde_json::from_slice(&reply).map_err(peer_error)?)
        }
    }
}

impl Lease {
    async fn copy_udp(&self, mut wire: Wire<'_>, mut local: Local) -> Result<()> {
        let activity = &self.session.activity;
        let sender = wire.writer.get_ref().inner.clone();
        let policy = if wire.registration.is_none() && wire.priority == Priority::Normal {
            Route::affinity
        } else {
            Route::primary
        };
        self.on_path(sender, policy, async {
            // The codec owns partial writes across polls. Backpressure in the
            // reliable direction must not stall the return path or idle expiry.
            let mut writing = None;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(IDLE) => return Ok(()),
                    packet = local.receive(), if writing.is_none() => {
                        let Some(packet) = packet? else { return Ok(()) };
                        self.session.udp_activity(wire.priority);
                        if let Some(d) = &wire.registration {
                            d.send(packet, wire.priority)?;
                        } else {
                            writing = Some(packet.len());
                            wire.writer.feed(packet).await.map_err(peer_error)?;
                        }
                    }
                    flushed = SinkExt::<Bytes>::flush(&mut wire.writer), if writing.is_some() => {
                        flushed.map_err(peer_error)?;
                        if let Some(len) = writing.take() {
                            activity.sent(len);
                        }
                    }
                    packet = Wire::receive(&mut wire.reader, &mut wire.registration) => {
                        let Some(packet) = packet? else { return Ok(()) };
                        self.session.udp_activity(wire.priority);
                        local.send(&packet).await?;
                        activity.received(packet.len());
                    }
                }
            }
        })
        .await
    }
}

impl TransportRuntime {
    pub(crate) fn udp_drop(&self, entry: &Entry) {
        if let Some(lease) = self.services.lease(&Key::outgoing(entry)) {
            lease.session.datagrams.record_drop();
        }
    }

    pub(crate) async fn forward_udp(
        &self,
        node: &Node,
        entry: &Arc<Entry>,
        socket: Arc<UdpSocket>,
        source: SocketAddr,
        rx: mpsc::Receiver<Bytes>,
        first: Bytes,
    ) -> Result<()> {
        let (mut lease, route, request) = self
            .prepare_access(node, entry, async {
                let (digest, script) = node.client_policy(entry).await?;
                if let Some((source, channel)) = script {
                    adapter::accept_packet(source, channel, first.clone()).await?;
                }
                Ok(ServiceRequest::OpenUdp {
                    endpoint_id: entry.endpoint_id.clone(),
                    digest,
                })
            })
            .await?;
        let session = lease.session.clone();
        let wire = lease
            .admit(&entry.endpoint_id, async {
                let (response, send, recv, prefix) = session
                    .open_channel(node, request, noq::StreamAffinity::Sticky(route.id))
                    .await?;
                let (id, priority, reliable, inspect) = match response {
                    Response::UdpReady {
                        session,
                        priority,
                        reliable,
                        inspect,
                    } => (session, priority, reliable, inspect),
                    _ => {
                        return Err(CoreError::new(
                            "VERSION_UNSUPPORTED",
                            "The other device does not support UDP channels",
                        ));
                    }
                };
                let registration = (!reliable)
                    .then(|| session.datagrams.register(id))
                    .transpose()?;
                let send = session.pressure.sender.writer(send);
                let mut wire = Wire::new(registration, priority, send, recv, prefix);
                if let Some(d) = &wire.registration {
                    d.send(first, priority)?;
                } else {
                    let len = first.len();
                    wire.writer.send(first).await.map_err(peer_error)?;
                    session.activity.sent(len);
                }
                if inspect {
                    wire.accepted().await?;
                }
                Ok(wire)
            })
            .await?;
        session.udp_activity(wire.priority);
        node.record_entry_error(entry, None).await;
        lease
            .copy_udp(
                wire,
                Local::Source {
                    socket,
                    address: source,
                    rx,
                },
            )
            .await
    }

    pub(super) async fn serve_udp(
        node: &Node,
        mut lease: Lease,
        permit: OpenPermit,
        digest: Option<String>,
        route: Route,
        receive: oneshot::Receiver<SendStream>,
        recv: RecvStream,
    ) -> Result<String> {
        let session = lease.session.clone();
        let policy = permit.udp_policy(digest).await?;
        let local = Local::target(permit.target).await?;
        let id = session
            .next_udp
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| CoreError::new("RESOURCE_LIMIT", "No UDP session IDs left. Reconnect"))?;
        let host = node.clone();
        let target_id = permit.endpoint_id.clone();
        node.spawn_flow(permit, async move {
            let wire = lease
                .admit(&target_id, async {
                    let mut send = receive.await.map_err(|_| CoreError::internal())?;
                    send.set_affinity(StreamAffinity::Sticky(route.id))
                        .map_err(peer_error)?;
                    let registration = (!policy.reliable)
                        .then(|| session.datagrams.register(id))
                        .transpose()?;
                    send_control(
                        &host,
                        &mut send,
                        Response::UdpReady {
                            session: id,
                            priority: policy.priority,
                            reliable: policy.reliable,
                            inspect: policy.script.is_some(),
                        },
                    )
                    .await?;
                    let send = session.pressure.sender.writer(send);
                    let mut wire =
                        Wire::new(registration, policy.priority, send, recv, BytesMut::new());
                    if let Some(script) = policy.script {
                        let packet = wire.inspect(script).await?;
                        session.udp_activity(wire.priority);
                        local.send(&packet).await?;
                        session.activity.received(packet.len());
                    }
                    Ok(wire)
                })
                .await?;
            lease.copy_udp(wire, local).await
        })
        .await
    }
}
