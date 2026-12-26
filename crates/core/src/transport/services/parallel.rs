//! Extra sockets belong to one service, never to discovery or the peer's control route.
//! Only the QUIC client opens paths. A failed attempt leaves the primary untouched.

use std::{io, sync::Arc};

use iroh::{
    TransportAddr,
    endpoint::{Connection, LocalTransportAddr, PathId, RecvStream, SendStream, Side},
};
use tokio::{
    sync::oneshot,
    time::{Instant, sleep_until, timeout},
};

use super::super::{
    carrier::{Port, Socket, SocketPath},
    peers::backoff,
    tcp::Handshake,
};
use super::{
    CONNECT_WAIT, ConnectionPath, Node, ServiceRequest, Session, TransportRuntime, links::Route,
};

enum PortUse<'a> {
    Trial,
    Member { node: &'a Node, primary: &'a Route },
}

impl Route {
    fn still_primary(&self, route: &Option<Route>) -> bool {
        route
            .as_ref()
            .is_some_and(|r| r.id == self.id && r.same_exit(&self.exit))
    }
}

impl TransportRuntime {
    pub(super) fn maintain_ports(&self, node: &Node, session: &Arc<Session>) {
        if session.connection.side() != Side::Client || session.link.extra_ports() == 0 {
            return;
        }
        let (runtime, node, session) = (self.clone(), node.clone(), session.clone());
        self.spawn(async move {
            tokio::select! {
                _ = session.connection.closed() => (),
                _ = runtime.fill_ports(&node, &session) => (),
            }
        });
    }

    // A new QNT round supersedes the previous one. Fill one slot at a time,
    // sharing the retry budget, while all validated sockets keep forwarding.
    async fn fill_ports(&self, node: &Node, session: &Session) {
        let mut routes = session.path.subscribe();
        let missing = |r: &Option<Route>| r.as_ref().is_some_and(|r| r.needs_ports);
        loop {
            let Some(primary) = routes.wait_for(missing).await.ok().and_then(|r| r.clone()) else {
                return;
            };
            for delay in backoff() {
                let Err(error) = self.add_member(node, session, &primary).await else {
                    break;
                };
                if !primary.still_primary(&routes.borrow()) {
                    break;
                }
                let until = Instant::now() + delay;
                tracing::debug!(%error, primary = %primary.id, ?delay, "Additional service port unavailable");
                session
                    .routing
                    .state
                    .send_modify(|s| s.port_retry = Some(until));
                tokio::select! {
                    _ = routes.wait_for(|r| !primary.still_primary(r)) => break,
                    _ = sleep_until(until) => (),
                }
            }
        }
    }

    async fn add_member(&self, node: &Node, session: &Session, primary: &Route) -> io::Result<()> {
        let mut routes = session.path.subscribe();
        let open = async {
            let usage = PortUse::Member { node, primary };
            match primary.path {
                ConnectionPath::Direct => {
                    let _guard = session.udp_open.lock().await;
                    let port = self.udp_port(session, primary.id)?;
                    self.start_port(session, port, usage).await?
                }
                ConnectionPath::Tcp => {
                    let port = Handshake::parallel(self, &session.connection, node, primary.id)?
                        .offer()
                        .await?;
                    self.start_port(session, port, usage).await?
                }
                ConnectionPath::Relay => return Ok(()),
            };
            Ok(())
        };
        tokio::select! {
            _ = routes.wait_for(|r| !primary.still_primary(r)) => Ok(()),
            result = open => result,
        }
    }

    fn udp_port(&self, session: &Session, primary: PathId) -> io::Result<Port> {
        let paths = session.connection.paths();
        let path = paths.get(primary).ok_or(io::ErrorKind::NotConnected)?;
        let (source, remote) = match path.remote_addr() {
            TransportAddr::Ip(remote) => (
                match path.local_addr() {
                    LocalTransportAddr::Ip(ip) => *ip,
                    _ => None,
                },
                *remote,
            ),
            TransportAddr::Custom(addr) => {
                let socket = self.carrier.path(addr).ok_or(io::ErrorKind::NotConnected)?;
                (Some(socket.local_addr.ip()), socket.peer_addr)
            }
            _ => return Err(io::ErrorKind::AddrNotAvailable.into()),
        };
        let socket = self.network.parallel_udp(source, remote)?;
        let path = SocketPath::udp(&socket)?;
        let pump = Box::pin(self.carrier.attach(&path, Socket::Udp(socket), None)?);
        // Keep direct validation available even when the peer has no QNT support.
        if let Err(error) = session.connection.punch_udp_from(path.local_addr) {
            tracing::debug!(%error, "UDP traversal unavailable for additional port");
        }
        Ok(Port { path, pump })
    }

    // A manual trial is selectable on its own, never a member of the active bundle.
    pub(super) async fn new_udp_port(&self, session: &Session) -> super::Result<String> {
        use super::{CoreError, routing::unavailable};
        let _guard = session
            .routing
            .changes
            .try_lock()
            .map_err(|_| unavailable())?;
        let primary = session
            .path
            .borrow()
            .as_ref()
            .filter(|r| r.path == ConnectionPath::Direct)
            .ok_or_else(unavailable)?
            .id;
        session
            .routing
            .state
            .send_modify(|s| s.trials.retain(|&id| id == primary));
        let failure = |err: io::Error| match err.kind() {
            io::ErrorKind::TimedOut => {
                CoreError::new("UDP_PROBE_TIMEOUT", "New UDP port timed out")
            }
            _ => CoreError::new("PATH_UNAVAILABLE", format!("UDP port: {err}")),
        };
        let port = self.udp_port(session, primary).map_err(failure)?;
        self.start_port(session, port, PortUse::Trial)
            .await
            .map(|id| id.to_string())
            .map_err(failure)
    }

    // The pump owns the socket from the start. Dropping the sender before
    // validation finishes also retires the path, including on a route change.
    fn pump_port(&self, session: &Session, port: Port, trial: bool) -> oneshot::Sender<PathId> {
        let conn = session.connection.clone();
        let runtime = self.clone();
        let mut states = session.routing.state.subscribe();
        let mut routes = session.path.subscribe();
        let (publish, ready) = oneshot::channel();
        self.spawn(async move {
            let result = runtime.drive_port(&conn, port, async |_| {
                let Ok(id) = ready.await else { return Ok(()) };
                let mut paths = conn.paths_stream();
                tokio::select! {
                    _ = paths.wait_closed(id) => (),
                    _ = states.wait_for(|s| !s.trials.contains(&id)), if trial => (),
                    _ = routes.wait_for(|r| r.as_ref().is_none_or(|r| !r.members.contains(&id))), if !trial => (),
                }
                Ok(())
            }).await;
            if let Err(error) = result {
                tracing::debug!(%error, "Additional service socket closed");
            }
        });
        publish
    }

    async fn start_port(
        &self,
        session: &Session,
        port: Port,
        usage: PortUse<'_>,
    ) -> io::Result<PathId> {
        let path = port.path.clone();
        let trial = matches!(usage, PortUse::Trial);
        let mut publish = self.pump_port(session, port, trial);
        let wait = if trial {
            CONNECT_WAIT * 3 / 4
        } else {
            CONNECT_WAIT
        };
        let register = async {
            let id = open_port(&session.connection, &path).await?;
            match usage {
                PortUse::Trial => session.routing.state.send_modify(|s| s.trials.push(id)),
                PortUse::Member { node, primary } => {
                    if !primary.still_primary(&session.path.borrow()) {
                        return Err(io::ErrorKind::NotConnected.into());
                    }
                    let primary = primary.id.to_string();
                    let member = id.to_string();
                    session
                        .request(
                            node,
                            ServiceRequest::JoinPath {
                                primary: primary.clone(),
                                member: member.clone(),
                            },
                        )
                        .await
                        .map_err(io::Error::other)?;
                    session
                        .join_port(&primary, &member, &self.infrastructure.tracker)
                        .map_err(io::Error::other)?;
                }
            }
            Ok::<_, io::Error>(id)
        };
        let id = tokio::select! {
            _ = publish.closed() => return Err(io::ErrorKind::NotConnected.into()),
            result = timeout(wait, register) => result??,
        };
        publish.send(id).map_err(|_| io::ErrorKind::NotConnected)?;
        Ok(id)
    }

    pub(super) async fn accept_port(
        &self,
        node: &Node,
        session: &Session,
        primary: &str,
        offer: (Vec<std::net::SocketAddr>, [u8; 16]),
        channel: (SendStream, RecvStream, bytes::BytesMut),
    ) -> io::Result<()> {
        let _slot = session.tcp_ports.try_acquire().map_err(io::Error::other)?;
        let (id, target) = session.eligible(primary).map_err(io::Error::other)?;
        if target.path != ConnectionPath::Tcp {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let conn = &session.connection;
        let port = Handshake::parallel(self, conn, node, id)?
            .answer(offer, channel)
            .await?;
        self.drive_port(conn, port, async |path| {
            let mut paths = conn.paths_stream();
            let remote = TransportAddr::Custom(path.remote.clone());
            let opened = paths.wait_any(|p| p.remote_addr() == &remote);
            let id = timeout(CONNECT_WAIT, opened)
                .await?
                .ok_or(io::ErrorKind::NotConnected)?
                .id();
            paths.wait_closed(id).await;
            Ok(())
        })
        .await
    }

    // The socket and the validated path have the same lifetime on either side.
    async fn drive_port(
        &self,
        conn: &Connection,
        Port { path, pump }: Port,
        until_closed: impl AsyncFnOnce(&SocketPath) -> io::Result<()>,
    ) -> io::Result<()> {
        let result = tokio::select! {
            result = pump => result,
            result = until_closed(&path) => result,
            _ = conn.closed() => Ok(()),
        };
        self.endpoint
            .retire_custom_path(conn.remote_id(), path.remote)
            .await;
        result
    }
}

async fn open_port(conn: &Connection, path: &SocketPath) -> io::Result<PathId> {
    let mut paths = conn.paths_stream();
    let id = conn
        .open_custom_path(path.local.clone(), path.remote.clone())
        .await
        .map_err(io::Error::other)?;
    paths
        .wait_any(|p| p.id() == id)
        .await
        .ok_or(io::ErrorKind::NotConnected)?;
    Ok(id)
}
