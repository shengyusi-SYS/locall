//! A TCP socket is negotiated over an authenticated control or service stream.
//! Fixed addresses reuse the listener. A punched path needs a fresh simultaneous open.
use super::{
    Attempt, Origin, Port, Socket, SocketPath, TransportRuntime,
    bootstrap::Ticket,
    candidates::{Candidates, Prepared},
    progress::Phase,
    send_control,
};
use crate::{
    Node,
    protocol::{self, Envelope, Request, Response, ServiceRequest},
};
use bytes::BytesMut;
use iroh::{
    TransportAddr,
    endpoint::{Connection, PathId, RecvStream, SendStream},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Cursor},
    net::SocketAddr,
};
use tokio::{
    io::{AsyncReadExt, Chain},
    time::sleep,
};
use tokio_util::codec::{FramedRead, LengthDelimitedCodec};

type SignalReader = FramedRead<Chain<Cursor<BytesMut>, RecvStream>, LengthDelimitedCodec>;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Signal {
    TcpSync,
    TcpReady,
}

pub(in crate::transport) struct Handshake<'a> {
    runtime: &'a TransportRuntime,
    conn: &'a Connection,
    node: &'a Node,
    attempt: Attempt<'a>,
    primary: Option<(PathId, SocketPath)>,
}

enum Connect<'a> {
    Punch(Prepared),
    Dial(&'a SocketPath),
    Listen(Ticket<'a>),
}

impl<'a> Handshake<'a> {
    pub(super) fn peer(
        runtime: &'a TransportRuntime,
        conn: &'a Connection,
        node: &'a Node,
        attempt: Attempt<'a>,
    ) -> Self {
        Self {
            runtime,
            conn,
            node,
            attempt,
            primary: None,
        }
    }

    pub(in crate::transport) fn parallel(
        runtime: &'a TransportRuntime,
        conn: &'a Connection,
        node: &'a Node,
        id: PathId,
    ) -> io::Result<Self> {
        let paths = conn.paths();
        let path = paths.get(id).ok_or(io::ErrorKind::NotConnected)?;
        let TransportAddr::Custom(addr) = path.remote_addr() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let base = runtime
            .carrier
            .path(addr)
            .ok_or(io::ErrorKind::NotConnected)?;
        if base.origin == Origin::Parallel {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            runtime,
            conn,
            node,
            attempt: Attempt::parallel(),
            primary: Some((id, base)),
        })
    }

    async fn gather(&self) -> io::Result<(Vec<SocketAddr>, Option<Candidates>)> {
        let mut settings = self.runtime.settings.tcp;
        if let Some((_, primary)) = &self.primary {
            if primary.origin != Origin::Punch {
                return Ok((Vec::new(), None));
            }
            settings.bind = Some(primary.next_source());
            settings.candidate = None;
        }
        let mut local = Candidates::gather(settings, self.runtime, self.conn, self.attempt).await?;
        Ok((local.take_addresses(), Some(local)))
    }

    fn prepare(
        &self,
        local: Option<Candidates>,
        remote: Vec<SocketAddr>,
        nonce: [u8; 16],
    ) -> io::Result<Connect<'_>> {
        if let Some(local) = local {
            return Ok(Connect::Punch(local.prepare(
                &self.runtime.network,
                remote,
                self.attempt,
            )?));
        }
        match &self.primary {
            Some((_, base)) if base.origin == Origin::Dial => Ok(Connect::Dial(base)),
            Some((_, base)) if base.origin == Origin::Listener => {
                Ok(Connect::Listen(self.runtime.tcp_listener.reserve(nonce)?))
            }
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    pub(in crate::transport) async fn offer(&self) -> io::Result<Port> {
        let nonce = rand::random();
        let (plan, mut send, recv) = self
            .attempt
            .timed(Phase::Exchange, async {
                let (candidates, local) = self.gather().await?;
                let (mut send, recv) = self.conn.open_bi().await.map_err(io::Error::other)?;
                let mut recv = signal_reader(recv, BytesMut::new());
                if let Some((id, _)) = &self.primary {
                    send.set_affinity(noq::StreamAffinity::Sticky(*id))
                        .map_err(io::Error::other)?;
                    send_control(
                        self.node,
                        &mut send,
                        ServiceRequest::TcpPort {
                            primary: id.to_string(),
                            candidates,
                            nonce,
                        },
                    )
                    .await
                } else {
                    send_control(
                        self.node,
                        &mut send,
                        Request::TcpLink {
                            candidates,
                            nonce,
                            ipv6: self.attempt.ipv6,
                        },
                    )
                    .await
                }
                .map_err(io::Error::other)?;
                let response: Envelope<Response> = protocol::read_frame(&mut recv).await?;
                let remote = match response.message {
                    Response::TcpCandidates(remote) => remote,
                    Response::Error(error) => return Err(io::Error::other(error)),
                    _ => return Err(io::Error::other("expected a TCP candidate")),
                };
                let plan = self.prepare(local, remote, nonce)?;
                Ok((plan, send, recv))
            })
            .await?;
        let punching = matches!(plan, Connect::Punch(_));
        self.attempt
            .timed(Phase::Sync, async {
                send_control(self.node, &mut send, Signal::TcpSync)
                    .await
                    .map_err(io::Error::other)?;
                if punching {
                    let delay = self
                        .conn
                        .paths()
                        .iter()
                        .find(|p| {
                            self.primary
                                .as_ref()
                                .map_or_else(|| p.is_selected(), |(id, _)| p.id() == *id)
                        })
                        .map(|p| p.rtt() / 2)
                        .unwrap_or_default();
                    sleep(delay).await;
                }
                Ok(())
            })
            .await?;
        self.connect(plan, nonce, true, send, recv).await
    }

    pub(in crate::transport) async fn answer(
        &self,
        (remote, nonce): (Vec<SocketAddr>, [u8; 16]),
        (mut send, recv, prefix): (SendStream, RecvStream, BytesMut),
    ) -> io::Result<Port> {
        let plan = self
            .attempt
            .timed(Phase::Exchange, async {
                if let Some((id, _)) = &self.primary {
                    send.set_affinity(noq::StreamAffinity::Sticky(*id))
                        .map_err(io::Error::other)?;
                }
                let (candidates, local) = self.gather().await?;
                let plan = self.prepare(local, remote, nonce)?;
                send_control(self.node, &mut send, Response::TcpCandidates(candidates))
                    .await
                    .map_err(io::Error::other)?;
                Ok(plan)
            })
            .await?;
        let mut recv = signal_reader(recv, prefix);
        self.attempt
            .timed(Phase::Sync, expect_signal(&mut recv, Signal::TcpSync))
            .await?;
        self.connect(plan, nonce, false, send, recv).await
    }

    async fn connect(
        &self,
        plan: Connect<'_>,
        nonce: [u8; 16],
        offerer: bool,
        mut send: SendStream,
        mut recv: SignalReader,
    ) -> io::Result<Port> {
        let (stream, mapping) = self
            .attempt
            .timed(Phase::Connect, async {
                Ok(match plan {
                    Connect::Punch(plan) => plan.connect(nonce, offerer, self.attempt).await?,
                    Connect::Dial(base) => (
                        self.runtime
                            .dial_extra(base, self.conn.remote_id(), nonce)
                            .await?,
                        None,
                    ),
                    Connect::Listen(mut ticket) => {
                        ((&mut ticket.socket).await.map_err(io::Error::other)?, None)
                    }
                })
            })
            .await?;
        let origin = if self.primary.is_some() {
            Origin::Parallel
        } else {
            Origin::Punch
        };
        let path = SocketPath::tcp(&stream, origin)?;
        let pump = self
            .runtime
            .carrier
            .attach(&path, Socket::Tcp(stream), None)?;
        let mut pump = Box::pin(async move {
            let _mapping = mapping;
            pump.await
        });
        let exchange = async {
            send_control(self.node, &mut send, Signal::TcpReady)
                .await
                .map_err(io::Error::other)?;
            send.finish().map_err(io::Error::other)?;
            expect_signal(&mut recv, Signal::TcpReady).await
        };
        tokio::select! {
            result = &mut pump => {
                result?;
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            result = self.attempt.timed(Phase::Ready, exchange) => result?,
        }
        Ok(Port { path, pump })
    }
}

fn signal_reader(recv: RecvStream, prefix: BytesMut) -> SignalReader {
    FramedRead::new(Cursor::new(prefix).chain(recv), protocol::control_codec())
}

async fn expect_signal(recv: &mut SignalReader, expected: Signal) -> io::Result<()> {
    let received: Envelope<Signal> = protocol::read_frame(recv).await?;
    if received.message != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected TCP link signal",
        ));
    }
    Ok(())
}
