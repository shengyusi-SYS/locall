//! A reachable TCP socket can bootstrap an ordinary authenticated iroh
//! connection. The socket carries packets for the endpoint, not for one ALPN.
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{Mutex as StdMutex, RwLock},
    time::Duration,
};

use backon::{ExponentialBuilder, Retryable};
use iroh::{
    EndpointAddr, EndpointId, TransportAddr,
    endpoint::{Connection, Side, transports::PathError},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Mutex, oneshot},
    task::JoinHandle,
    time::timeout,
};

use super::{Attempt, CONNECT_WAIT, Origin, SocketPath};
use crate::{
    CoreError, Node, Result, protocol,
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
        let mut socket = self
            .network
            .tcp_socket(route.next_source())?
            .connect(route.peer_addr)
            .await?;
        let mut hint = [0; 32];
        socket.read_exact(&mut hint).await?;
        if &hint != id.as_bytes() {
            return Err(io::ErrorKind::InvalidData.into());
        }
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

    pub(in crate::transport) async fn start_tcp_listener(&self) {
        let listener = &self.tcp_listener;
        self.carrier.refresh(&self.network);
        let port = self.settings.direct_port;
        if port == 0 {
            return;
        }
        let mut tasks = listener.tasks.lock().await;
        // Bound wildcard listeners follow address changes. Only Windows
        // binds the listener to a specific IP in prefer-physical mode.
        if !tasks.is_empty() && !(cfg!(windows) && self.network.constrained()) {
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

    pub(super) async fn tcp_hint(
        &self,
        address: SocketAddr,
        attempt: Attempt<'_>,
    ) -> io::Result<(EndpointId, TcpStream)> {
        let ipv6 = address.is_ipv6();
        attempt.start_sockets(ipv6, 1, false);
        let mut socket = self
            .network
            .connect_tcp(address)
            .await
            .inspect_err(|_| attempt.socket_result(ipv6, crate::TcpStage::Dial))?;
        attempt.socket_result(ipv6, crate::TcpStage::Connected);
        let mut id = [0; 32];
        socket.read_exact(&mut id).await?;
        let hint =
            EndpointId::from_bytes(&id).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        Ok((hint, socket))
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
            Some(conn) if conn.side() == Side::Client && !peer.tcp.active() => conn,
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
            // A new connection can authenticate over UDP before the peer
            // issues IDs for additional paths. Keep the original dial deadline.
            (|| conn.open_custom_path(route.local.clone(), route.remote.clone()))
                .retry(
                    ExponentialBuilder::default()
                        .with_min_delay(Duration::from_millis(20))
                        .without_max_times(),
                )
                .when(|e| *e == PathError::RemoteCidsExhausted && conn.close_reason().is_none())
                .await
                .map_err(peer_error)?;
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
            let id = tokio::select! {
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
                _ = peer.tcp.route.closed() => {},
            }
            peer.tcp.retire(&runtime.endpoint, id, remote).await;
        });
        Ok(route)
    }
}
