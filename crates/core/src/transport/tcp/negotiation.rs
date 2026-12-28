//! A TCP socket is negotiated over an authenticated control or service stream.
//! Fixed addresses reuse the listener. A punched path needs a fresh simultaneous open.
use super::{
    Attempt, Origin, Port, Socket, SocketPath, TransportRuntime,
    bootstrap::Ticket,
    candidates::{Candidates, Prepared},
    direct::Direct,
    hints::DirectHint,
    progress::Phase,
    send_control,
};
use crate::{
    Node,
    protocol::{self, Envelope, Request, Response, ServiceRequest, TcpTargets},
};
use bytes::BytesMut;
use iroh::{
    TransportAddr,
    endpoint::{Connection, PathId, RecvStream, SendStream},
};
use serde::{Deserialize, Serialize};
use std::io::{self, Cursor};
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
    Race(Prepared<'a>),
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

    async fn gather(&self, nonce: [u8; 16]) -> io::Result<(TcpTargets, Option<Candidates<'a>>)> {
        let mut settings = self.runtime.settings.tcp;
        if let Some((_, primary)) = &self.primary {
            if primary.origin != Origin::Punch {
                return Ok((TcpTargets::default(), None));
            }
            settings.bind = Some(primary.next_source());
            settings.candidate = None;
        }
        let direct = if self.primary.is_none() {
            Some(
                Direct::prepare(
                    self.runtime,
                    self.conn.remote_id(),
                    self.node,
                    nonce,
                    self.attempt.ipv6,
                )
                .await?,
            )
        } else {
            None
        };
        let transport = self.runtime;
        let addr = transport.endpoint.addr();
        let (targets, local) = Candidates::gather(
            settings,
            &transport.network,
            addr.ip_addrs().map(|a| a.ip()),
            DirectHint::current(transport, self.conn.remote_id(), Some(self.conn)),
            self.attempt,
            direct,
        )
        .await?;
        Ok((targets, Some(local)))
    }

    async fn prepare(
        &self,
        local: Option<Candidates<'a>>,
        remote: TcpTargets,
        nonce: [u8; 16],
    ) -> io::Result<Connect<'_>> {
        if let Some(local) = local {
            return Ok(Connect::Race(
                local
                    .prepare(&self.runtime.network, remote, self.attempt)
                    .await?,
            ));
        }
        match &self.primary {
            Some((_, base)) if matches!(base.origin, Origin::Dial | Origin::Advertised) => {
                Ok(Connect::Dial(base))
            }
            Some((_, base)) if base.origin == Origin::Listener => {
                Ok(Connect::Listen(self.runtime.tcp_listener.reserve(nonce)?))
            }
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    pub(in crate::transport) async fn offer(&self) -> io::Result<Port> {
        self.offer_with(rand::random()).await
    }

    pub(super) async fn offer_with(&self, nonce: [u8; 16]) -> io::Result<Port> {
        let (plan, mut send, recv) = self
            .attempt
            .timed(Phase::Exchange, async {
                let (targets, local) = self.gather(nonce).await?;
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
                            candidates: targets.candidates,
                            nonce,
                        },
                    )
                    .await
                } else {
                    send_control(
                        self.node,
                        &mut send,
                        Request::TcpLink {
                            targets,
                            nonce,
                            ipv6: self.attempt.ipv6,
                        },
                    )
                    .await
                }
                .map_err(io::Error::other)?;
                let response: Envelope<Response> = protocol::read_frame(&mut recv).await?;
                let remote = match response.message {
                    Response::TcpCandidates(remote) => remote.into(),
                    Response::TcpTargets(remote) => remote,
                    Response::Error(error) => return Err(io::Error::other(error)),
                    _ => return Err(io::Error::other("expected a TCP candidate")),
                };
                let plan = self.prepare(local, remote, nonce).await?;
                Ok((plan, send, recv))
            })
            .await?;
        let punching = matches!(plan, Connect::Race(_));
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
        (remote, nonce): (TcpTargets, [u8; 16]),
        (mut send, recv, prefix): (SendStream, RecvStream, BytesMut),
    ) -> io::Result<Port> {
        let plan = self
            .attempt
            .timed(Phase::Exchange, async {
                if let Some((id, _)) = &self.primary {
                    send.set_affinity(noq::StreamAffinity::Sticky(*id))
                        .map_err(io::Error::other)?;
                }
                let extended = remote.hints.is_some();
                let prepared = async {
                    let (targets, local) = self.gather(nonce).await?;
                    let plan = self.prepare(local, remote, nonce).await?;
                    Ok((targets, plan))
                }
                .await;
                let (targets, plan) = match prepared {
                    Ok(value) => value,
                    Err(err) => {
                        let error = self.attempt.error(&err);
                        let _ = send_control(self.node, &mut send, Response::Error(error)).await;
                        let _ = send.finish();
                        return Err(err);
                    }
                };
                let response = if extended {
                    Response::TcpTargets(targets)
                } else {
                    Response::TcpCandidates(targets.candidates)
                };
                send_control(self.node, &mut send, response)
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
        let (stream, origin, mapping) = self
            .attempt
            .timed(Phase::Connect, async {
                Ok(match plan {
                    Connect::Race(plan) => plan.connect(nonce, offerer).await?,
                    Connect::Dial(base) => (
                        self.runtime
                            .dial_extra(base, self.conn.remote_id(), nonce)
                            .await?,
                        Origin::Parallel,
                        None,
                    ),
                    Connect::Listen(mut ticket) => (
                        (&mut ticket.socket).await.map_err(io::Error::other)?,
                        Origin::Parallel,
                        None,
                    ),
                })
            })
            .await?;
        let origin = if self.primary.is_some() {
            Origin::Parallel
        } else {
            origin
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
