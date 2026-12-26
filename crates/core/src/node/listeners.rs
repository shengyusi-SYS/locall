//! Each enabled entry owns its accept task. Only that task can admit a new
//! flow or report an error for this binding, including after a port change.

use super::{
    Node,
    runtime::{State, StoppingTasks},
};
use crate::{
    CoreError, Entry, EntryStatus, Protocol, Result, RuntimeState, adapter::discovery::Publication,
};
use std::{io::ErrorKind, net::ToSocketAddrs, sync::Arc};
use tokio::net::{TcpListener, UdpSocket};
use tokio_util::task::AbortOnDropHandle;

pub(super) enum Listener {
    Listening(ActiveListener),
    Blocked(CoreError),
}

pub(super) struct ActiveListener {
    binding: Arc<Entry>,
    task: AbortOnDropHandle<()>,
    last_error: Option<CoreError>,
    publication: Option<Publication>,
}

pub(super) enum Socket {
    Tcp(TcpListener),
    Udp(UdpSocket),
}

impl Socket {
    pub(super) fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        match self {
            Self::Tcp(s) => s.local_addr(),
            Self::Udp(s) => s.local_addr(),
        }
    }
}

/// Reserve the exact socket that will be used after the transaction commits.
pub(super) fn bind(protocol: Protocol, address: impl ToSocketAddrs) -> Result<Socket> {
    let open = || -> std::io::Result<Socket> {
        match protocol {
            Protocol::Tcp => {
                let socket = std::net::TcpListener::bind(address)?;
                socket.set_nonblocking(true)?;
                TcpListener::from_std(socket).map(Socket::Tcp)
            }
            Protocol::Udp => {
                let socket = std::net::UdpSocket::bind(address)?;
                socket.set_nonblocking(true)?;
                UdpSocket::from_std(socket).map(Socket::Udp)
            }
        }
    };
    open().map_err(|error| match error.kind() {
        ErrorKind::AddrInUse => CoreError::port_in_use(),
        _ => CoreError::new("HOST_UNAVAILABLE", "Cannot listen on the local port"),
    })
}

impl Listener {
    pub(super) fn published(&self) -> bool {
        matches!(self, Self::Listening(a) if a.publication.as_ref().is_some_and(Publication::active) && !a.task.is_finished())
    }

    pub(super) fn publish(&mut self, name: &str, kind: &str) {
        if let Self::Listening(a) = self {
            if let Some(publication) = &mut a.publication {
                publication.refresh();
            } else if let Ok(address) = a.binding.listen_addr.parse() {
                a.publication = Publication::new(kind, name, address).ok();
            }
        }
    }

    pub(super) fn withdraw(&mut self) {
        if let Self::Listening(a) = self {
            a.publication = None;
        }
    }

    pub(super) fn status(&self) -> (EntryStatus, Option<CoreError>) {
        match self {
            Self::Listening(active) if !active.task.is_finished() => {
                (EntryStatus::Listening, active.last_error.clone())
            }
            Self::Listening(_) => (
                EntryStatus::Blocked,
                Some(CoreError::new(
                    "HOST_UNAVAILABLE",
                    "The local listener stopped",
                )),
            ),
            Self::Blocked(error) => (EntryStatus::Blocked, Some(error.clone())),
        }
    }

    pub(super) fn stop(self, tasks: &mut StoppingTasks) {
        if let Self::Listening(active) = self {
            active.task.abort();
            tasks.push(active.task);
        }
    }

    fn start(node: &Node, entry: &Entry, reserved: Option<Socket>) -> Self {
        match reserved.map_or_else(|| bind(entry.protocol, &entry.listen_addr), Ok) {
            Ok(socket) => {
                let binding = Arc::new(entry.clone());
                let task = match socket {
                    Socket::Tcp(tcp) => tokio::spawn(accept(node.clone(), binding.clone(), tcp)),
                    Socket::Udp(udp) => tokio::spawn(node.clone().listen_udp(binding.clone(), udp)),
                };
                Self::Listening(ActiveListener {
                    binding,
                    publication: None,
                    task: AbortOnDropHandle::new(task),
                    last_error: None,
                })
            }
            Err(error) => Self::Blocked(error),
        }
    }
}

impl State {
    pub(super) fn listen(&mut self, node: &Node, entry: &mut Entry, reserved: Option<Socket>) {
        if !entry.enabled || *self.runtime.borrow() != RuntimeState::Running {
            entry.status = EntryStatus::Stopped;
            entry.last_error = None;
            return;
        }
        if reserved.is_some() || entry.status != EntryStatus::Listening {
            let listener = Listener::start(node, entry, reserved);
            (entry.status, entry.last_error) = listener.status();
            self.listeners.insert(entry.id.clone(), listener);
        }
    }

    pub(super) fn stop_listener(&mut self, id: &str, tasks: &mut StoppingTasks) {
        if let Some(listener) = self.listeners.remove(id) {
            listener.stop(tasks);
        }
    }

    pub(super) fn stop_entry(&mut self, id: &str) -> StoppingTasks {
        let mut tasks = self.collect_flows(None, None, Some(id));
        self.stop_listener(id, &mut tasks);
        tasks
    }

    // Rebinding preserves the entry ID. Only the current socket owns this Arc.
    pub(super) fn active_listener(&mut self, binding: &Arc<Entry>) -> Option<&mut ActiveListener> {
        match self.listeners.get_mut(&binding.id)? {
            Listener::Listening(active) if Arc::ptr_eq(&active.binding, binding) => Some(active),
            _ => None,
        }
    }
}

impl Node {
    // The existing peer maintenance pass retries failed listeners. It already
    // loads these entries to decide which connections to maintain.
    pub(crate) async fn listening_entries(&self) -> Result<Vec<Entry>> {
        let node = self.clone();
        let available = self.service_availability().await;
        let (entries, tasks) = self
            .execute(move |state| {
                Box::pin(async move { state.restore_entries(&node, &available).await })
            })
            .await?;
        super::runtime::drain(tasks).await;
        Ok(entries)
    }

    pub(crate) async fn clear_peer_connection_errors(&self, peer: &str) -> Result<()> {
        let peer = peer.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                for listener in state.listeners.values_mut() {
                    if let Listener::Listening(active) = listener
                        && active.binding.peer_id == peer
                        && active.last_error.as_ref().is_some_and(|e| {
                            matches!(e.code.as_str(), "CONNECT_TIMEOUT" | "PEER_UNAVAILABLE")
                        })
                    {
                        active.last_error = None;
                    }
                }
                Ok(())
            })
        })
        .await
    }

    pub(crate) async fn record_entry_error(&self, binding: &Arc<Entry>, error: Option<CoreError>) {
        let binding = binding.clone();
        let _ = self
            .execute(move |state| {
                Box::pin(async move {
                    if let Some(active) = state.active_listener(&binding) {
                        active.last_error = error;
                    }
                    Ok(())
                })
            })
            .await;
    }
}

async fn accept(node: Node, entry: Arc<Entry>, socket: TcpListener) {
    let Ok(runtime) = node.transport().await else {
        return;
    };
    loop {
        let (tcp, _) = match socket.accept().await {
            Ok(connection) => connection,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionAborted
                        | ErrorKind::ConnectionReset
                        | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "entry listener stopped");
                return;
            }
        };
        let forwarder = runtime.clone();
        let target = entry.clone();
        let local = node.clone();
        let forward = async move {
            let result = forwarder.forward_outgoing(&local, &target, tcp).await;
            if let Err(error) = &result {
                local.record_entry_error(&target, Some(error.clone())).await;
            }
            result
        };
        if let Err(error) = node.spawn_outgoing_flow(entry.clone(), forward).await {
            node.record_entry_error(&entry, Some(error)).await;
        }
    }
}

impl Node {
    /// One session per local source. Queue the initial burst while the service
    /// handshake is running, without delaying packets for established sources.
    pub(crate) async fn listen_udp(self, entry: Arc<Entry>, socket: UdpSocket) {
        use bytes::Bytes;
        use tokio::sync::mpsc;
        let Ok(runtime) = self.transport().await else {
            return;
        };
        let socket = Arc::new(socket);
        let mut senders = std::collections::HashMap::<_, mpsc::Sender<Bytes>>::new();
        let mut buffer = vec![0; 65536];
        loop {
            let (len, source) = match socket.recv_from(&mut buffer).await {
                Ok(received) => received,
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::Interrupted
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionRefused
                    ) =>
                {
                    continue;
                }
                Err(error) => {
                    tracing::warn!(%error, "UDP entry listener stopped");
                    return;
                }
            };
            let packet = Bytes::copy_from_slice(&buffer[..len]);
            let first = match senders.get(&source) {
                Some(sender) => match sender.try_send(packet) {
                    Ok(()) => continue,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        runtime.udp_drop(&entry);
                        continue;
                    }
                    Err(mpsc::error::TrySendError::Closed(packet)) => packet,
                },
                None => packet,
            };
            senders.retain(|_, tx| !tx.is_closed());
            let (tx, rx) = mpsc::channel(64);
            let target = entry.clone();
            let local = self.clone();
            let forwarder = runtime.clone();
            let reply = socket.clone();
            let task = async move {
                let result = forwarder
                    .forward_udp(&local, &target, reply, source, rx, first)
                    .await;
                if let Err(error) = &result {
                    local.record_entry_error(&target, Some(error.clone())).await;
                }
                result
            };
            match self.spawn_outgoing_flow(entry.clone(), task).await {
                Ok(()) => {
                    senders.insert(source, tx);
                }
                Err(error) => self.record_entry_error(&entry, Some(error)).await,
            }
        }
    }
}
