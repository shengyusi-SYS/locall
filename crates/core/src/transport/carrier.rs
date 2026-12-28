//! Packet I/O shared by extra UDP sockets and length-delimited TCP carriers.
//! Each registered socket has one opaque address pair for its lifetime.
mod queue;
mod socket_stats;

use queue::SendQueue;
use std::{
    collections::{HashMap, hash_map::Entry},
    future::Future,
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};

use super::{
    Peer,
    tcp::{Channel, TcpSubscription},
};
use crate::network::Network;
use backon::{ExponentialBuilder, Retryable};
use bytes::{Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use iroh::endpoint::transports::{
    Addr, CustomAddr, CustomEndpoint, CustomSender, CustomTransport, DefaultPathSelector,
    PathError, PathSelection, PathSelectionContext, PathSelector, RecvInfo, Transmit,
};
use iroh::{
    EndpointId, TransportAddr,
    endpoint::{Builder, Connection, PathId},
};
use n0_watcher::{Direct, Watchable};
use noq_udp::RecvMeta;
use tokio::{
    net::{TcpStream, UdpSocket},
    sync::{mpsc, oneshot},
};
use tokio_util::codec::{FramedRead, FramedWrite, LengthDelimitedCodec};
use tokio_util::sync::CancellationToken;

// Native paths remain the default for control and unpinned traffic. If
// TCP is the only route it must also be visible as the selected path.
#[derive(Debug)]
struct PreferNative {
    native: DefaultPathSelector,
    all: DefaultPathSelector,
}

impl PathSelector for PreferNative {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        if ctx
            .paths()
            .any(|p| !matches!(p.network_path().remote(), Addr::Custom(_)) && p.stats().is_some())
        {
            self.native.select(ctx)
        } else {
            self.all.select(ctx)
        }
    }
}

const TCP_ID: u64 = 0x4c4f_4341_4c4c_5450;
const UDP_ID: u64 = 0x4c4f_4341_4c4c_5550;

pub(super) fn kind(addr: &CustomAddr) -> Option<crate::ConnectionPath> {
    match addr.id() {
        UDP_ID => Some(crate::ConnectionPath::Direct),
        TCP_ID => Some(crate::ConnectionPath::Tcp),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Punch,
    Dial,
    Advertised,
    Listener,
    Parallel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SocketPath {
    pub(super) local: CustomAddr,
    pub(super) remote: CustomAddr,
    pub(super) local_addr: SocketAddr,
    pub(super) peer_addr: SocketAddr,
    pub(super) origin: Origin,
}

impl SocketPath {
    /// A fresh QUIC connection may not yet have received spare connection IDs.
    /// The caller's validation deadline also bounds these retries.
    pub(super) async fn open(&self, conn: &Connection) -> Result<PathId, PathError> {
        (|| conn.open_custom_path(self.local.clone(), self.remote.clone()))
            .retry(
                ExponentialBuilder::default()
                    .with_min_delay(std::time::Duration::from_millis(20))
                    .with_max_delay(std::time::Duration::from_millis(500))
                    .with_max_times(10),
            )
            .when(|e| *e == PathError::RemoteCidsExhausted && conn.close_reason().is_none())
            .await
    }

    pub(super) fn tcp(stream: &TcpStream, origin: Origin) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        // Keep control traffic and path changes from queuing behind megabytes
        // of unsent data, without capping TCP's in-flight window.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let _ = socket2::SockRef::from(stream).set_tcp_notsent_lowat(16 * 1024);
        Ok(Self::new(
            TCP_ID,
            stream.local_addr()?,
            stream.peer_addr()?,
            origin,
        ))
    }

    pub(super) fn udp(socket: &UdpSocket) -> io::Result<Self> {
        Ok(Self::new(
            UDP_ID,
            socket.local_addr()?,
            socket.peer_addr()?,
            Origin::Parallel,
        ))
    }

    pub(super) fn next_source(&self) -> SocketAddr {
        let mut source = self.local_addr;
        source.set_port(0);
        source
    }

    fn new(id: u64, local_addr: SocketAddr, peer_addr: SocketAddr, origin: Origin) -> Self {
        // Opaque handles are endpoint-local. QUIC authenticates the peer.
        Self {
            local: CustomAddr::from_parts(id, &rand::random::<[u8; 16]>()),
            remote: CustomAddr::from_parts(id, &rand::random::<[u8; 16]>()),
            local_addr,
            peer_addr,
            origin,
        }
    }
}

pub(super) struct Port {
    pub(super) path: SocketPath,
    pub(super) pump: futures_util::future::BoxFuture<'static, io::Result<()>>,
}

pub(super) enum Socket {
    Tcp(TcpStream),
    Udp(UdpSocket),
}

const QUEUED_PACKETS: usize = 64;
const MAX_DATAGRAM_SIZE: usize = u16::MAX as usize - 8;

#[derive(Clone, Debug)]
pub(super) struct Carrier {
    state: Arc<CarrierState>,
}

#[derive(Debug)]
struct CarrierState {
    routes: Mutex<HashMap<CustomAddr, Route>>,
    incoming: mpsc::Sender<Packet>,
    receiver: Mutex<Option<mpsc::Receiver<Packet>>>,
}

#[derive(Debug)]
struct Route {
    path: SocketPath,
    outgoing: Arc<SendQueue>,
    tcp: Option<socket2::Socket>,
    authenticated: Option<oneshot::Sender<(EndpointId, Arc<Channel>)>>,
    owner: Option<EndpointId>,
    stop: CancellationToken,
}

#[derive(Debug)]
struct Packet {
    bytes: Bytes,
    addresses: RecvInfo,
}

impl Default for Carrier {
    fn default() -> Self {
        let (incoming, receiver) = mpsc::channel(QUEUED_PACKETS);
        Self {
            state: Arc::new(CarrierState {
                routes: Mutex::default(),
                incoming,
                receiver: Mutex::new(Some(receiver)),
            }),
        }
    }
}

impl Carrier {
    pub(super) fn configure_endpoint(&self, builder: Builder) -> Builder {
        builder
            .add_custom_transport(Arc::new(self.clone()))
            .path_selector(Arc::new(PreferNative {
                native: DefaultPathSelector::native_only(),
                all: DefaultPathSelector::default(),
            }))
    }

    /// Bind a fresh socket to a peer only after iroh authenticated that peer
    /// over a matching path. The first clear-text node ID is merely a hint.
    pub(super) fn retain_control(&self, conn: &Connection, peer: &Peer) -> Option<TcpSubscription> {
        let id = conn.remote_id();
        for path in conn.paths().iter() {
            let TransportAddr::Custom(remote) = path.remote_addr() else {
                continue;
            };
            let pending = {
                let mut routes = self.state.routes.lock().unwrap();
                let Some(route) = routes.get_mut(remote) else {
                    continue;
                };
                route.authenticated.take().map(|sender| {
                    route.owner = Some(id);
                    (sender, route.path.clone())
                })
            };
            if let Some((authenticated, socket)) = pending {
                let mut token = [0; 16];
                conn.export_keying_material(
                    &mut token,
                    b"locall TCP bootstrap",
                    path.id().to_string().as_bytes(),
                )
                .ok()?;
                peer.tcp
                    .publish_bootstrap(&peer.network, socket, token, id, authenticated);
            }
        }
        let mut hold = peer.tcp.subscribe();
        (!hold.track(conn).is_empty()).then_some(hold)
    }

    pub(super) fn path(&self, remote: &CustomAddr) -> Option<SocketPath> {
        self.state
            .routes
            .lock()
            .unwrap()
            .get(remote)
            .map(|r| r.path.clone())
    }

    pub(super) fn socket_addrs(&self, remote: &CustomAddr) -> Option<(SocketAddr, SocketAddr)> {
        self.state
            .routes
            .lock()
            .unwrap()
            .get(remote)
            .map(|r| (r.path.local_addr, r.path.peer_addr))
    }

    pub(super) fn port_stats(
        &self,
        remote: &CustomAddr,
    ) -> Option<(u16, u16, Option<crate::TcpCarrierStats>)> {
        let routes = self.state.routes.lock().unwrap();
        let route = routes.get(remote)?;
        let tcp = (remote.id() == TCP_ID).then(|| {
            route
                .outgoing
                .stats(route.tcp.as_ref().and_then(socket_stats::read))
        });
        Some((
            route.path.local_addr.port(),
            route.path.peer_addr.port(),
            tcp,
        ))
    }

    pub(super) fn authenticated_path(
        &self,
        conn: &Connection,
        matches: impl Fn(&SocketPath) -> bool,
    ) -> bool {
        let id = conn.remote_id();
        conn.paths().iter().any(|path| {
            let TransportAddr::Custom(remote) = path.remote_addr() else {
                return false;
            };
            self.state
                .routes
                .lock()
                .unwrap()
                .get(remote)
                .is_some_and(|route| route.owner == Some(id) && matches(&route.path))
        })
    }

    pub(super) fn refresh(&self, network: &Network) {
        for route in self.state.routes.lock().unwrap().values() {
            if !network.source_permitted(route.path.local_addr.ip()) {
                route.stop.cancel();
            }
        }
    }

    /// Dropping or completing the future removes the route.
    pub(super) fn attach(
        &self,
        path: &SocketPath,
        socket: Socket,
        authenticated: Option<oneshot::Sender<(EndpointId, Arc<Channel>)>>,
    ) -> io::Result<impl Future<Output = io::Result<()>> + Send + 'static + use<>> {
        let remote = path.remote.clone();
        let stop = CancellationToken::new();
        let (outgoing, mut receiver) = SendQueue::channel();
        let tcp = match &socket {
            Socket::Tcp(tcp) => socket2::SockRef::from(tcp).try_clone().ok(),
            Socket::Udp(_) => None,
        };
        match self.state.routes.lock().unwrap().entry(remote.clone()) {
            Entry::Occupied(_) => return Err(io::ErrorKind::AddrInUse.into()),
            Entry::Vacant(entry) => {
                entry.insert(Route {
                    path: path.clone(),
                    outgoing: outgoing.clone(),
                    tcp,
                    authenticated,
                    owner: None,
                    stop: stop.clone(),
                });
            }
        }
        let addresses = RecvInfo::new(remote.clone(), Some(path.local.clone()));
        let registration = Registration {
            state: self.state.clone(),
            remote,
        };
        let incoming = self.state.incoming.clone();

        Ok(async move {
            let _registration = registration;
            tokio::select! {
                _ = stop.cancelled() => Ok(()),
                result = socket.pump(&outgoing, &mut receiver, &incoming, addresses) => result,
            }
        })
    }
}

impl Socket {
    async fn pump(
        self,
        queue: &SendQueue,
        outgoing: &mut mpsc::Receiver<Bytes>,
        incoming: &mpsc::Sender<Packet>,
        addresses: RecvInfo,
    ) -> io::Result<()> {
        let deliver = |bytes| {
            incoming.send(Packet {
                bytes,
                addresses: addresses.clone(),
            })
        };
        match self {
            Self::Udp(udp) => {
                let read = async {
                    let mut buf = BytesMut::new();
                    loop {
                        buf.reserve(MAX_DATAGRAM_SIZE);
                        // Connected sockets can report an earlier send's MTU error on receive.
                        if let Err(error) = udp.recv_buf(&mut buf).await {
                            if noq_udp::is_msg_size_err(&error) {
                                continue;
                            }
                            return Err(error);
                        }
                        if deliver(buf.split().freeze()).await.is_err() {
                            return Ok(());
                        }
                    }
                };
                let write = async {
                    while let Some(packet) = outgoing.recv().await {
                        // QUIC discovers the path MTU by trying larger packets.
                        if let Err(error) = udp.send(&packet).await {
                            if !noq_udp::is_msg_size_err(&error) {
                                return Err(error);
                            }
                            tracing::debug!(bytes = packet.len(), "UDP probe exceeded path MTU");
                        }
                    }
                    Ok(())
                };
                tokio::select! { result = read => result, result = write => result }
            }
            Self::Tcp(tcp) => {
                let codec = LengthDelimitedCodec::builder()
                    .max_frame_length(MAX_DATAGRAM_SIZE)
                    .new_codec();
                let (reader, writer) = tcp.into_split();
                let mut reader = FramedRead::new(reader, codec.clone());
                let mut writer = FramedWrite::new(writer, codec);
                let read = async {
                    while let Some(frame) = reader.next().await {
                        if deliver(frame?.freeze()).await.is_err() {
                            break;
                        }
                    }
                    Ok(())
                };
                let write = async {
                    let mut batch = Vec::with_capacity(queue::BATCH);
                    while outgoing.recv_many(&mut batch, queue::BATCH).await != 0 {
                        queue.wake();
                        let write = async {
                            for packet in batch.drain(..) {
                                writer.feed(packet).await?;
                            }
                            SinkExt::<Bytes>::flush(&mut writer).await
                        };
                        queue.write(write).await?;
                    }
                    Ok(())
                };
                tokio::select! { result = read => result, result = write => result }
            }
        }
    }
}

struct Registration {
    state: Arc<CarrierState>,
    remote: CustomAddr,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let route = self.state.routes.lock().unwrap().remove(&self.remote);
        if let Some(route) = route {
            route.outgoing.wake();
        }
    }
}

impl CustomTransport for Carrier {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        let receiver = self
            .state
            .receiver
            .lock()
            .unwrap()
            .take()
            .ok_or(io::ErrorKind::AddrInUse)?;
        Ok(Box::new(CarrierEndpoint {
            state: self.state.clone(),
            advertised_addresses: Watchable::new(Vec::new()),
            receiver,
        }))
    }
}

#[derive(Debug)]
struct CarrierEndpoint {
    state: Arc<CarrierState>,
    advertised_addresses: Watchable<Vec<CustomAddr>>,
    receiver: mpsc::Receiver<Packet>,
}

impl CustomEndpoint for CarrierEndpoint {
    fn watch_local_addrs(&self) -> Direct<Vec<CustomAddr>> {
        self.advertised_addresses.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        self.state.clone()
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        bufs: &mut [io::IoSliceMut<'_>],
        metas: &mut [RecvMeta],
        recv_infos: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        if bufs.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let Some(first) = ready!(self.receiver.poll_recv(cx)) else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        let mut count = 0;
        let packets =
            std::iter::once(first).chain(std::iter::from_fn(|| self.receiver.try_recv().ok()));
        for (buf, packet) in bufs.iter_mut().zip(packets) {
            let len = packet.bytes.len();
            if len > buf.len() {
                break;
            }
            buf[..len].copy_from_slice(&packet.bytes);
            metas[count] = RecvMeta::default();
            metas[count].len = len;
            metas[count].stride = len;
            recv_infos[count] = packet.addresses;
            count += 1;
        }
        Poll::Ready(Ok(count))
    }
}

impl CustomSender for CarrierState {
    fn poll_writable(&self, dst: &CustomAddr, cx: &mut Context<'_>) -> Poll<()> {
        if dst.id() == TCP_ID
            && let Some(route) = self.routes.lock().unwrap().get(dst)
        {
            return route.outgoing.poll_writable(cx);
        }
        Poll::Ready(())
    }

    fn is_valid_send_addr(&self, addr: &CustomAddr) -> bool {
        self.routes
            .lock()
            .unwrap()
            .get(addr)
            .is_some_and(|route| !route.stop.is_cancelled())
    }

    fn poll_send(
        &self,
        _cx: &mut Context<'_>,
        dst: &CustomAddr,
        src: Option<&CustomAddr>,
        transmit: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        let routes = self.routes.lock().unwrap();
        let Some(route) = routes.get(dst) else {
            return Poll::Ready(Err(io::ErrorKind::AddrNotAvailable.into()));
        };
        if src.is_some_and(|addr| addr != &route.path.local) {
            return Poll::Ready(Err(io::ErrorKind::AddrNotAvailable.into()));
        }
        let segment_size = transmit
            .segment_size
            .unwrap_or(transmit.contents.len())
            .max(1);
        Poll::Ready(route.outgoing.send(transmit.contents, segment_size))
    }
}
