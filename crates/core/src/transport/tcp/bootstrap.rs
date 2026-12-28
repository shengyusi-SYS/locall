//! A reachable TCP socket can bootstrap an ordinary authenticated iroh
//! connection. The socket carries packets for the endpoint, not for one ALPN.
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{Mutex as StdMutex, RwLock},
};

use futures_util::{Stream, StreamExt, stream};
use iroh::{
    EndpointAddr, EndpointId, TransportAddr,
    endpoint::{Connection, Side},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Mutex, oneshot},
    task::JoinHandle,
    time::timeout,
};

use super::{
    Attempt, CONNECT_WAIT, Origin, SocketPath,
    addresses::{MAX_ADDRESSES, in_scope, listener_sources},
    hints::DirectHint,
};
use crate::{
    CoreError, Node, Result, TcpStage, protocol,
    transport::{TransportRuntime, peer_error},
};

#[derive(Default)]
pub(in crate::transport) struct Listener {
    tasks: Mutex<Vec<JoinHandle<()>>>,
    status: RwLock<(Vec<SocketAddr>, Option<CoreError>)>,
    pending: StdMutex<HashMap<[u8; 16], oneshot::Sender<TcpStream>>>,
}

// The normal length-prefixed QUIC frames always start with a zero byte.
// A nonzero prefix identifies a socket requested on a bound service stream.
const ADD_PORT: u8 = 1;

pub(super) struct Ticket<'a> {
    listener: &'a Listener,
    nonce: [u8; 16],
    pub(super) socket: oneshot::Receiver<TcpStream>,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.listener.pending.lock().unwrap().remove(&self.nonce);
    }
}

impl Listener {
    pub(super) fn reserve(&self, nonce: [u8; 16]) -> io::Result<Ticket<'_>> {
        let (tx, socket) = oneshot::channel();
        let mut pending = self.pending.lock().unwrap();
        let std::collections::hash_map::Entry::Vacant(entry) = pending.entry(nonce) else {
            return Err(io::ErrorKind::AlreadyExists.into());
        };
        entry.insert(tx);
        Ok(Ticket {
            listener: self,
            nonce,
            socket,
        })
    }
}

impl TransportRuntime {
    async fn receive_tcp(&self, mut socket: TcpStream) -> io::Result<()> {
        // Android binds outgoing traffic by network handle. An accepted
        // wildcard connection still needs to match the selected local IP.
        if !self.network.accepts_source(socket.local_addr()?.ip()) {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        socket.write_all(self.endpoint.id().as_bytes()).await?;
        let mut prefix = [0];
        if socket.peek(&mut prefix).await? == 0 {
            return Ok(());
        }
        match prefix[0] {
            0 => {
                self.attach_bootstrap(socket, Origin::Listener)?;
            }
            ADD_PORT => {
                let mut message = [0; 17];
                socket.read_exact(&mut message).await?;
                if let Some(tx) = self
                    .tcp_listener
                    .pending
                    .lock()
                    .unwrap()
                    .remove(&message[1..])
                {
                    let _ = tx.send(socket);
                }
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
        Ok(())
    }

    pub(super) async fn dial_extra(
        &self,
        route: &SocketPath,
        id: EndpointId,
        nonce: [u8; 16],
    ) -> io::Result<TcpStream> {
        let socket = self
            .network
            .tcp_socket(route.next_source())?
            .connect(route.peer_addr)
            .await?;
        let (hint, socket) = Self::read_hint(socket).await?;
        if hint != id {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Self::claim_listener(socket, nonce).await
    }

    async fn read_hint(mut socket: TcpStream) -> io::Result<(EndpointId, TcpStream)> {
        let mut hint = [0; 32];
        socket.read_exact(&mut hint).await?;
        let id = EndpointId::from_bytes(&hint).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok((id, socket))
    }

    pub(super) async fn claim_listener(
        mut socket: TcpStream,
        nonce: [u8; 16],
    ) -> io::Result<TcpStream> {
        let mut message = [ADD_PORT; 17];
        message[1..].copy_from_slice(&nonce);
        socket.write_all(&message).await?;
        Ok(socket)
    }
}

impl TransportRuntime {
    pub(in crate::transport) fn tcp_listener_status(&self) -> (Vec<SocketAddr>, Option<CoreError>) {
        self.tcp_listener.status.read().unwrap().clone()
    }

    pub(in crate::transport) async fn start_tcp_listener(&self, rebind: bool) {
        let listener = &self.tcp_listener;
        let port = self.settings.direct_port;
        if port == 0 {
            return;
        }
        let mut tasks = listener.tasks.lock().await;
        // Wildcards follow address changes. Device-bound listeners also depend
        // on the interface handle, and Windows binds to a concrete local IP.
        if !tasks.is_empty() && !rebind && !(cfg!(windows) && self.network.constrained()) {
            return;
        }
        for task in tasks.drain(..) {
            task.abort();
            let _ = task.await;
        }
        let status = match self.network.tcp_listeners(port) {
            Ok(listeners) => {
                let mut addresses = Vec::new();
                for socket in listeners {
                    addresses.extend(socket.local_addr());
                    let runtime = self.clone();
                    tasks.push(self.tasks.spawn(async move {
                        tokio::select! {
                            _ = runtime.cancellation.cancelled() => {},
                            _ = runtime.accept_tcp(socket) => {},
                        }
                    }));
                }
                (addresses, None)
            }
            Err(error) => {
                let reason = if error.kind() == io::ErrorKind::AddrInUse {
                    CoreError::new("PORT_IN_USE", "TCP listening port is already in use")
                } else {
                    CoreError::new("HOST_UNAVAILABLE", "Cannot listen on this network")
                };
                (Vec::new(), Some(reason))
            }
        };
        *listener.status.write().unwrap() = status;
    }

    async fn accept_tcp(&self, listener: TcpListener) {
        loop {
            match listener.accept().await {
                Ok((socket, _)) => {
                    let runtime = self.clone();
                    self.spawn(async move {
                        let _ = timeout(CONNECT_WAIT, runtime.receive_tcp(socket)).await;
                    });
                }
                Err(error) => {
                    tracing::debug!(%error, "TCP accept failed");
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        }
    }

    pub(in crate::transport) fn accepts_tcp_pairing(&self, conn: &Connection) -> bool {
        self.carrier
            .authenticated_path(conn, |route| route.origin == Origin::Listener)
    }

    /// A silent or unexpected listener must not win the source-address race.
    /// Initial pairing has no expected peer, but still skips our own listener.
    pub(super) fn tcp_hint<'a>(
        &'a self,
        address: SocketAddr,
        expected: Option<EndpointId>,
        attempt: Attempt<'a>,
        origin: Origin,
        hints: &[DirectHint],
    ) -> impl Future<Output = Option<(EndpointId, TcpStream)>> + 'a + use<'a> {
        let sockets = self.tcp_hints(address, attempt, origin, hints);
        async move {
            sockets
                .filter(|(id, _)| {
                    std::future::ready(
                        *id != self.endpoint.id() && expected.is_none_or(|peer| peer == *id),
                    )
                })
                .next()
                .await
        }
    }

    pub(super) fn tcp_hints<'a>(
        &'a self,
        address: SocketAddr,
        attempt: Attempt<'a>,
        origin: Origin,
        hints: &[DirectHint],
    ) -> impl Stream<Item = (EndpointId, TcpStream)> + Unpin + 'a + use<'a> {
        let ipv6 = address.is_ipv6();
        let in_scope = origin == Origin::Dial || in_scope(&self.network, hints, address);
        attempt.target(address);
        let dial = move |source| async move {
            attempt.start_sockets(ipv6, 1, in_scope);
            let socket = self
                .network
                .outbound_socket(address, source)
                .inspect_err(|e| attempt.socket_failed(ipv6, TcpStage::Bind, e))?;
            let socket = self
                .network
                .connect_socket(socket, address)
                .await
                .inspect_err(|e| attempt.socket_failed(ipv6, TcpStage::Dial, e))?;
            attempt.connected(origin, address);
            Self::read_hint(socket).await
        };
        stream::iter(listener_sources(&self.network, hints, address))
            .map(dial)
            .buffer_unordered(MAX_ADDRESSES)
            .filter_map(|result| std::future::ready(result.ok()))
    }

    pub(super) async fn bootstrap_control(
        &self,
        node: &Node,
        id: EndpointId,
        socket: TcpStream,
    ) -> Result<Connection> {
        // Repeating a pairing request must not open a second custom path to
        // an already authenticated listener. The clear-text hint alone is insufficient.
        let address = socket.peer_addr().map_err(peer_error)?;
        let peer = self.peers.get(&id.to_string()).await;
        let control = peer.connection().await;
        if let Some(conn) = &control
            && self.carrier.authenticated_path(conn, |route| {
                route.origin == Origin::Dial && route.peer_addr == address
            })
        {
            return Ok(conn.clone());
        }
        let route = self
            .attach_bootstrap(socket, Origin::Dial)
            .map_err(peer_error)?;
        let remote = TransportAddr::Custom(route.remote.clone());
        // Only the QUIC client can add a path. Prefer the established control
        // connection if a native route won the original dial.
        let conn = match control {
            Some(conn) if conn.side() == Side::Client => conn,
            _ => self
                .endpoint
                .connect(
                    EndpointAddr::new(id).with_addrs([remote.clone()]),
                    protocol::ALPN,
                )
                .await
                .map_err(peer_error)?,
        };
        if !conn.paths().iter().any(|p| *p.remote_addr() == remote) {
            route.open(&conn).await.map_err(peer_error)?;
        }
        self.register_connection(node.clone(), conn.clone()).await;
        Ok(conn)
    }

    // A concurrent dial can win on this same socket. Its lifetime follows
    // authenticated users, independent of which dial installed the route.
    fn attach_bootstrap(&self, socket: TcpStream, origin: Origin) -> io::Result<SocketPath> {
        let route = SocketPath::tcp(&socket, origin)?;
        let (tx, auth) = oneshot::channel();
        let pipe = self
            .carrier
            .attach(&route, super::Socket::Tcp(socket), Some(tx))?;
        let remote = route.remote.clone();
        let runtime = self.clone();
        self.spawn(async move {
            tokio::pin!(pipe);
            let (id, channel) = tokio::select! {
                biased;
                result = timeout(CONNECT_WAIT, auth) => match result {
                    Ok(Ok(id)) => id,
                    _ => return,
                },
                _ = &mut pipe => return,
            };
            let peer = runtime.peers.get(&id.to_string()).await;
            tokio::select! {
                _ = pipe => {},
                _ = channel.unused() => {},
            }
            peer.tcp.retire(&runtime.endpoint, id, remote).await;
        });
        Ok(route)
    }
}
