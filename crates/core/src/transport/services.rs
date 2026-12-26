use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    sync::{Arc, Mutex},
};

use bytes::BytesMut;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use noq::StreamAffinity;
use tokio::{
    io::{AsyncReadExt, copy_bidirectional},
    net::TcpStream,
    sync::{Mutex as AsyncMutex, oneshot, watch},
    time::{Instant, timeout},
};
use tokio_util::io::InspectWriter;

use crate::{
    ConnectionPath, CoreError, Entry, LinkEnd, LinkMode, Node, Result, SendProfile,
    ServiceConnection, ServiceConnectionKey as Key, ServiceConnectionState, ServiceDirection,
    ServiceLink, ServiceLinkQuality,
    protocol::{self, Envelope, Response, ServiceRequest},
};

mod adaptive;
mod datagrams;
mod demand;
mod links;
mod measurement;
mod monitoring;
mod parallel;
mod policy;
mod routing;
mod udp;
use monitoring::Activity;

use super::{
    CONNECT_WAIT, TARGET_WAIT, TransportRuntime,
    links::{History, Reading, connection_end, relay_host},
    peer_error,
    peers::IDLE_LEASE,
    send_control, stream_ended,
    tcp::TcpSubscription,
};

impl Key {
    fn outgoing(entry: &Entry) -> Self {
        Self {
            peer_id: entry.peer_id.clone(),
            service_id: entry.service_id.clone(),
            direction: ServiceDirection::Outgoing,
        }
    }
}

#[derive(Default)]
pub(super) struct Services(Mutex<HashMap<Key, Slot>>);

/// A failed directory request cannot invalidate an independent service
/// connection. Its evidence only applies to that service and direction.
#[derive(Default)]
pub(crate) struct ServiceAvailability {
    directories: HashSet<String>,
    outgoing: HashMap<String, HashSet<String>>,
}

impl ServiceAvailability {
    pub(crate) fn includes(&self, service: &crate::RemoteService) -> bool {
        service.available
            && (self.directories.contains(&service.peer_id)
                || self
                    .outgoing
                    .get(&service.peer_id)
                    .is_some_and(|ids| ids.contains(&service.id)))
    }
}

#[derive(Default)]
struct Slot {
    dial: Arc<AsyncMutex<()>>,
    session: Option<Arc<Session>>,
    activity: Arc<Activity>,
    idle_released_at: Option<i64>,
}

impl Slot {
    fn retire(&mut self, reason: &[u8]) {
        let Some(session) = self.session.take() else {
            return;
        };
        let end = session
            .connection
            .close_reason()
            .map(connection_end)
            .unwrap_or_else(|| {
                session.connection.close(0u32.into(), reason);
                LinkEnd::ConnectionClosed
            });
        self.activity.observe(None, Some(end));
    }

    fn install(&mut self, session: Arc<Session>) {
        self.retire(b"replaced");
        self.idle_released_at = None;
        self.session = Some(session);
        self.activity.reset_counters();
    }

    fn live_session(&self) -> Option<&Arc<Session>> {
        self.session
            .as_ref()
            .filter(|session| session.connection.close_reason().is_none())
    }

    fn view(&self, key: &Key) -> ServiceConnection {
        let session = self.live_session();
        let (route, quality) = session.and_then(|session| session.link_quality()).unzip();
        let path = route.as_ref().map(|route| route.path);
        let state = if path.is_some() {
            ServiceConnectionState::Connected
        } else if session.is_some() || self.dial.try_lock().is_err() {
            ServiceConnectionState::Connecting
        } else {
            ServiceConnectionState::Disconnected
        };
        let (traffic, last_attempt) = self.activity.snapshot(path.is_some());
        ServiceConnection {
            idle_released_at: self.idle_released_at,
            peer_id: key.peer_id.clone(),
            service_id: key.service_id.clone(),
            direction: key.direction,
            state,
            link_mode: session.map(|session| session.link.mode),
            active_flows: session.map_or(0, |session| session.usage.lock().unwrap().active_flows),
            path,
            local_egress: route.map(|r| r.exit),
            quality,
            traffic,
            datagrams: session.and_then(|s| s.datagrams.stats(&s.connection)),
            last_attempt,
        }
    }
}

struct Session {
    connection: Connection,
    sender: SendProfile,
    link: ServiceLink,
    routing: links::Routing,
    quality: Mutex<adaptive::Quality>,
    path: watch::Sender<Option<links::Route>>,
    usage: Mutex<Usage>,
    datagrams: datagrams::Datagrams,
    pressure: demand::Pressure,
    next_udp: std::sync::atomic::AtomicU32,
    tcp_ports: tokio::sync::Semaphore,
    udp_open: AsyncMutex<()>,
    tcp_validation: Mutex<Option<crate::TcpAttempt>>,
    activity: Arc<Activity>,
}

struct Usage {
    leases: usize,
    active_flows: usize,
    idle_since: Instant,
}

struct Lease {
    session: Arc<Session>,
    active: bool,
}

impl Session {
    fn new(
        connection: Connection,
        sender: SendProfile,
        link: ServiceLink,
        activity: Arc<Activity>,
        routing: links::Routing,
    ) -> Arc<Self> {
        Arc::new(Self {
            connection,
            sender,
            link,
            routing,
            quality: Mutex::default(),
            path: watch::Sender::new(None),
            datagrams: Default::default(),
            pressure: Default::default(),
            next_udp: std::sync::atomic::AtomicU32::new(1),
            tcp_ports: tokio::sync::Semaphore::new(link.extra_ports()),
            udp_open: AsyncMutex::new(()),
            tcp_validation: Mutex::default(),
            usage: Mutex::new(Usage {
                leases: 0,
                active_flows: 0,
                idle_since: Instant::now(),
            }),
            activity,
        })
    }

    fn lease(self: &Arc<Self>) -> Lease {
        self.usage.lock().unwrap().leases += 1;
        Lease {
            session: self.clone(),
            active: false,
        }
    }

    async fn start_channel(
        &self,
        node: &Node,
        request: ServiceRequest,
        affinity: StreamAffinity,
    ) -> Result<(SendStream, RecvStream)> {
        let (mut send, recv) = self.connection.open_bi().await.map_err(peer_error)?;
        send.set_affinity(affinity).map_err(peer_error)?;
        send_control(node, &mut send, request).await?;
        Ok((send, recv))
    }

    async fn accept_reply(&self, node: &Node, response: Envelope<Response>) -> Result<Response> {
        let _ = node
            .update_peer_name(&self.connection.remote_id().to_string(), response.node_name)
            .await;
        match response.message {
            Response::Error(error) => Err(error),
            reply => Ok(reply),
        }
    }

    async fn open_channel(
        &self,
        node: &Node,
        request: ServiceRequest,
        affinity: StreamAffinity,
    ) -> Result<(Response, SendStream, RecvStream, BytesMut)> {
        let (send, mut recv) = self.start_channel(node, request, affinity).await?;
        let (response, prefix) = protocol::read_message(&mut recv)
            .await
            .map_err(peer_error)?;
        Ok((self.accept_reply(node, response).await?, send, recv, prefix))
    }

    fn expired(&self) -> Option<LinkEnd> {
        if let Some(reason) = self.connection.close_reason() {
            return Some(connection_end(reason));
        }
        let usage = self.usage.lock().unwrap();
        if usage.leases == 0 && usage.idle_since.elapsed() >= IDLE_LEASE {
            self.connection.close(0u32.into(), b"idle");
            return Some(LinkEnd::Idle);
        }
        None
    }

    fn reading(&self) -> Option<Reading> {
        let selected = self.path.borrow();
        let route = selected.as_ref()?;
        let paths = self.connection.paths();
        let path = paths.get(route.id)?;
        Some(
            Reading::new(&self.connection, &path, &self.candidate(&path)?)
                .with_service(self.activity.totals(), route.reason)
                .include_members(&self.connection, &route.members[1..])
                .with_egress(route.exit.clone()),
        )
    }

    fn link_quality(&self) -> Option<(links::Route, ServiceLinkQuality)> {
        let route = self.path.borrow().clone()?;
        let paths = self.connection.paths();
        let path = paths.get(route.id)?;
        let stats = path.stats();
        // congestion_state clones the controller, including BBR's packet history.
        let pacing_bps = if matches!(route.sender, SendProfile::Brutal { .. }) {
            route
                .members
                .iter()
                .map(|id| {
                    self.connection
                        .congestion_state(*id)?
                        .metrics()
                        .pacing_rate
                        .map(|bytes| bytes * 8)
                })
                .sum()
        } else {
            None
        };
        let mut quality = ServiceLinkQuality {
            active_paths: 1,
            relay_host: relay_host(path.remote_addr()),
            sender: route.sender,
            pacing_bps,
            congestion_window_bytes: stats.cwnd,
            rtt_ms: stats.rtt.as_secs_f64() * 1000.0,
            bandwidth_estimate_bps: stats.bandwidth_estimate,
            sent_packets: stats.sent_packets,
            lost_packets: stats.lost_packets,
        };
        for member in route.members[1..].iter().filter_map(|id| paths.get(*id)) {
            let stats = member.stats();
            quality.active_paths += 1;
            quality.sent_packets += stats.sent_packets;
            quality.lost_packets += stats.lost_packets;
            quality.congestion_window_bytes += stats.cwnd;
            quality.bandwidth_estimate_bps = quality
                .bandwidth_estimate_bps
                .zip(stats.bandwidth_estimate)
                .map(|(a, b)| a + b);
        }
        Some((route, quality))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut usage = self.session.usage.lock().unwrap();
        usage.leases -= 1;
        if self.active {
            usage.active_flows -= 1;
        }
        if usage.leases == 0 {
            usage.idle_since = Instant::now();
        }
    }
}

impl Lease {
    // The handshake ends the attempt. Subsequent I/O affects the live flow only.
    async fn admit<T>(
        &mut self,
        endpoint_id: &str,
        handshake: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let result = timeout(CONNECT_WAIT, handshake).await.unwrap_or_else(|_| {
            Err(CoreError::new(
                "CONNECT_TIMEOUT",
                "Service connection timed out",
            ))
        });
        self.session
            .activity
            .attempt(endpoint_id, result.as_ref().err().cloned());
        let channel = result?;
        self.session.usage.lock().unwrap().active_flows += 1;
        self.active = true;
        Ok(channel)
    }

    async fn forward(
        self,
        mut tcp: TcpStream,
        send: SendStream,
        recv: RecvStream,
        prefix: BytesMut,
    ) -> Result<()> {
        let activity = &self.session.activity;
        let sender = send.clone();
        let (read, write) = tcp.split();
        let write = self.session.pressure.receiver.writer(write);
        let mut tcp = tokio::io::join(
            read,
            InspectWriter::new(write, |bytes: &[u8]| activity.received(bytes.len())),
        );
        let send = self.session.pressure.sender.writer(send);
        let send = InspectWriter::new(send, |bytes: &[u8]| activity.sent(bytes.len()));
        let mut stream = tokio::io::join(Cursor::new(prefix).chain(recv), send);
        self.on_path(sender, links::Route::affinity, async {
            stream_ended(copy_bidirectional(&mut tcp, &mut stream).await)
        })
        .await
    }

    /// Track path changes even when a flow is waiting for send credit. The
    /// control stream that owns a datagram mapping must follow its data too.
    async fn on_path(
        &self,
        mut sender: SendStream,
        policy: fn(&links::Route) -> StreamAffinity,
        copy: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let mut path = self.session.path.subscribe();
        let Some(affinity) = path.borrow_and_update().as_ref().map(policy) else {
            let _ = sender.reset(0u32.into());
            return Err(self.session.unavailable());
        };
        sender.set_affinity(affinity).map_err(peer_error)?;
        tokio::pin!(copy);
        loop {
            tokio::select! {
                result = &mut copy => return result,
                _ = path.changed() => {},
            }
            let current = path.borrow_and_update();
            let affinity = match current.as_ref() {
                Some(route) => policy(route),
                None if self.session.link.mode == LinkMode::Auto => StreamAffinity::Block,
                None => {
                    let _ = sender.reset(0u32.into());
                    return Err(self.session.unavailable());
                }
            };
            // A half-closed sender can still be receiving the response.
            let _ = sender.set_affinity(affinity);
        }
    }
}

impl Services {
    pub(super) fn availability(&self, directories: HashSet<String>) -> ServiceAvailability {
        let mut outgoing = HashMap::<_, HashSet<_>>::new();
        for (key, slot) in self.0.lock().unwrap().iter() {
            if key.direction == ServiceDirection::Outgoing
                && !directories.contains(&key.peer_id)
                && slot.live_session().is_some()
            {
                outgoing
                    .entry(key.peer_id.clone())
                    .or_default()
                    .insert(key.service_id.clone());
            }
        }
        ServiceAvailability {
            directories,
            outgoing,
        }
    }

    fn for_each_live(&self, mut update: impl FnMut(&Session)) {
        for session in self
            .0
            .lock()
            .unwrap()
            .values()
            .filter_map(Slot::live_session)
        {
            update(session);
        }
    }

    pub(super) fn refresh_routes(&self, tracker: &super::tracker::Tracker) {
        self.for_each_live(|session| {
            session.tcp_validation.lock().unwrap().take();
            session.refresh_route(tracker);
        });
    }

    /// Snapshot only live, validated UDP routes for the peer. No address cache
    /// survives a path change, service removal, or network rebind.
    pub(super) fn udp_routes(
        &self,
        peer: iroh::EndpointId,
    ) -> Vec<(Connection, iroh::endpoint::PathId)> {
        let mut routes = Vec::new();
        self.for_each_live(|session| {
            if session.connection.remote_id() == peer {
                for id in session.udp_paths() {
                    routes.push((session.connection.clone(), id));
                }
            }
        });
        routes
    }

    pub(super) fn history(&self, key: &Key) -> crate::LinkHistory {
        self.0
            .lock()
            .unwrap()
            .get(key)
            .map(|slot| {
                let mut history = slot.activity.history();
                if let Some(session) = slot.live_session() {
                    let paths = session.routes();
                    history.tcp_attempt = session.tcp_validation.lock().unwrap().clone();
                    history.routing = Some(paths.routing);
                    history.open_paths = paths.open_paths;
                }
                history
            })
            .unwrap_or_else(|| History::default().snapshot())
    }

    fn prepare(&self, key: &Key) -> (Arc<AsyncMutex<()>>, Arc<Activity>) {
        let mut entries = self.0.lock().unwrap();
        let slot = entries.entry(key.clone()).or_default();
        slot.idle_released_at = None;
        (slot.dial.clone(), slot.activity.clone())
    }

    fn lease(&self, key: &Key) -> Option<Lease> {
        let entries = self.0.lock().unwrap();
        Some(entries.get(key)?.live_session()?.lease())
    }

    fn insert_incoming(
        &self,
        key: Key,
        connection: Connection,
        sender: SendProfile,
        link: ServiceLink,
        routing: links::Routing,
    ) -> Arc<Session> {
        let mut entries = self.0.lock().unwrap();
        let slot = entries.entry(key).or_default();
        let session = Session::new(connection, sender, link, slot.activity.clone(), routing);
        slot.install(session.clone());
        session
    }

    fn insert_outgoing(
        &self,
        key: &Key,
        dial: &Arc<AsyncMutex<()>>,
        session: Arc<Session>,
    ) -> Result<()> {
        let mut entries = self.0.lock().unwrap();
        let slot = entries
            .get_mut(key)
            .ok_or_else(|| CoreError::new("PAIR_REQUIRED", "Device unpaired"))?;
        if !Arc::ptr_eq(&slot.dial, dial) {
            return Err(CoreError::new(
                "SERVICE_RULE_CHANGED",
                "Service settings changed. Reconnect",
            ));
        }
        slot.install(session);
        Ok(())
    }

    fn close(&self, matches: impl Fn(&Key) -> bool) {
        self.0.lock().unwrap().retain(|key, slot| {
            if !matches(key) {
                return true;
            }
            if let Some(session) = &slot.session {
                session.connection.close(0u32.into(), b"service closed");
            }
            false
        });
    }
}

impl TransportRuntime {
    pub(super) fn maintain_services(&self, node: &Node, entries: &[Entry]) {
        let entries: HashSet<_> = entries
            .iter()
            .map(|entry| (entry.peer_id.as_str(), entry.service_id.as_str()))
            .collect();
        let mut tcp_peers = HashSet::new();
        self.services.0.lock().unwrap().retain(|key, slot| {
            let dialing = Arc::strong_count(&slot.dial) > 1;
            let mut ended = None;
            if !dialing && let Some(session) = &slot.session {
                ended = session.expired();
                if let Some(reason) = ended {
                    slot.idle_released_at = (reason == LinkEnd::Idle).then(crate::model::now_ms);
                    slot.session = None;
                } else if session.needs_tcp() {
                    tcp_peers.insert(session.connection.remote_id());
                }
            }
            let (recent, observation) = slot.activity.observe(slot.session.as_deref(), ended);
            if let (Some(session), Some(window)) = (&slot.session, observation) {
                self.refresh_quality(node, session, key.direction, window);
            }
            dialing
                || slot.session.is_some()
                || (recent
                    && (key.direction == ServiceDirection::Incoming
                        || entries.contains(&(key.peer_id.as_str(), key.service_id.as_str()))))
        });
        for peer in tcp_peers {
            self.maybe_connect_tcp(node, peer, None);
        }
    }
}

impl Node {
    async fn entry_key(&self, id: &str) -> Result<Key> {
        let entry = self.entry(id).await?;
        if !entry.enabled {
            return Err(CoreError::new("ENTRY_PAUSED", "Resume this entry first"));
        }
        Ok(Key::outgoing(&entry))
    }

    /// Retry the service path without sending data to the target program.
    pub async fn connect_entry(&self, id: &str) -> Result<()> {
        let runtime = self.transport().await?;
        let key = self.entry_key(id).await?;
        let lease = runtime.service_lease(self, &key).await?;
        lease.session.ready_path().await?;
        Ok(())
    }
}

impl TransportRuntime {
    async fn service_lease(&self, node: &Node, key: &Key) -> Result<Lease> {
        if let Some(lease) = self.services.lease(key) {
            return Ok(lease);
        }
        if key.direction == ServiceDirection::Incoming {
            return Err(CoreError::new(
                "MEASUREMENT_NO_CONNECTION",
                "Wait for the other device to connect before testing",
            ));
        }
        let (dial, activity) = self.services.prepare(key);
        self.outgoing_service(node, key, &dial, &activity).await
    }

    pub(crate) fn service_connections(&self) -> Vec<ServiceConnection> {
        self.services
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|(key, slot)| slot.view(key))
            .collect()
    }

    pub(crate) fn disconnect_service(&self, service_id: &str, peer: Option<&str>) {
        // Keep traffic counters, but invalidate any outgoing bind using old settings.
        for (key, slot) in self.services.0.lock().unwrap().iter_mut() {
            let matches = match peer {
                None => key.direction == ServiceDirection::Incoming,
                Some(id) => key.direction == ServiceDirection::Outgoing && key.peer_id == id,
            };
            if matches && key.service_id == service_id {
                slot.idle_released_at = None;
                if peer.is_some() {
                    slot.dial = Arc::default();
                }
                slot.retire(b"service settings changed");
            }
        }
        if peer.is_some() {
            self.peers.wake.notify_one();
        }
    }

    pub(crate) fn close_provided_service(&self, service_id: &str, peer_id: Option<&str>) {
        self.services.close(|key| {
            key.direction == ServiceDirection::Incoming
                && key.service_id == service_id
                && peer_id.is_none_or(|id| key.peer_id == id)
        });
    }

    pub(crate) fn close_peer_services(&self, peer_id: &str) {
        self.services.close(|key| key.peer_id == peer_id);
    }

    fn watch_service(&self, node: &Node, session: &Arc<Session>, routes: TcpSubscription) {
        let routes = session
            .link
            .mode
            .allows(ConnectionPath::Tcp)
            .then_some(routes);
        self.connect_preferred_tcp(node, session);
        self.maintain_ports(node, session);
        let session = session.clone();
        let receiver = session.clone();
        self.spawn(async move { receiver.drive_datagrams().await });
        let infrastructure = self.infrastructure.clone();
        let node = node.clone();
        self.spawn(async move {
            tokio::select! {
                _ = session.watch_paths(routes, &infrastructure) => {}
                _ = session.remember_paths(&node) => {}
            }
        });
    }

    async fn outgoing_service(
        &self,
        node: &Node,
        key: &Key,
        dial: &Arc<AsyncMutex<()>>,
        activity: &Arc<Activity>,
    ) -> Result<Lease> {
        timeout(CONNECT_WAIT, self.bind_outgoing(node, key, dial, activity))
            .await
            .map_err(|_| CoreError::new("CONNECT_TIMEOUT", "Service connection timed out"))?
    }

    async fn bind_outgoing(
        &self,
        node: &Node,
        key: &Key,
        dial: &Arc<AsyncMutex<()>>,
        activity: &Arc<Activity>,
    ) -> Result<Lease> {
        let _dial = dial.lock().await;
        if let Some(lease) = self.services.lease(key) {
            return Ok(lease);
        }
        let tuning = node
            .remote_tuning(key.service_id.clone(), key.peer_id.clone())
            .await?
            .resolve(self.settings.transport);
        let peer = self.peers.get(&key.peer_id).await;
        // Reserve the subscription before the provider can initiate its half
        // of TCP setup.
        let routes = peer.tcp.subscribe();
        let connection = self
            .dial(node, &key.peer_id, protocol::SERVICE_ALPN, None)
            .await?;
        let (mut send, mut recv) = connection.open_bi().await.map_err(peer_error)?;
        send_control(
            node,
            &mut send,
            ServiceRequest::Bind {
                service_id: key.service_id.clone(),
                download_mbps: tuning.download_mbps,
            },
        )
        .await?;
        let _ = send.finish();
        let (response, _): (Envelope<Response>, _) = protocol::read_message(&mut recv)
            .await
            .map_err(peer_error)?;
        let (link, download_mbps, preference) = match response.message {
            Response::ServiceBound {
                link,
                download_mbps,
                preference,
            } => (link, download_mbps, preference),
            Response::Error(error) => return Err(error),
            _ => {
                return Err(CoreError::new(
                    "VERSION_UNSUPPORTED",
                    "Incompatible device protocol",
                ));
            }
        };
        let session = Session::new(
            connection,
            tuning.negotiate(download_mbps),
            link,
            activity.clone(),
            links::Routing::new(preference, self),
        );
        let lease = session.lease();
        self.services.insert_outgoing(key, dial, session.clone())?;
        self.watch_service(node, &session, routes);
        let runtime = self.clone();
        let node = node.clone();
        self.spawn(async move { runtime.accept_service_streams(node, None, session).await });
        Ok(lease)
    }

    pub(super) async fn accept_service(&self, node: Node, connection: Connection) {
        let Ok(Ok((service_id, session))) =
            timeout(CONNECT_WAIT, self.bind_service(&node, &connection)).await
        else {
            connection.close(0u32.into(), b"service unavailable");
            return;
        };
        self.accept_service_streams(node, Some(service_id), session)
            .await;
    }

    async fn accept_service_streams(
        &self,
        node: Node,
        provided_service: Option<String>,
        session: Arc<Session>,
    ) {
        while let Ok((send, recv)) = session.connection.accept_bi().await {
            let lease = session.lease();
            let node = node.clone();
            let runtime = self.clone();
            let provided_service = provided_service.clone();
            self.spawn(async move {
                runtime
                    .serve_stream(node, provided_service, lease, send, recv)
                    .await;
            });
        }
    }

    async fn bind_service(
        &self,
        node: &Node,
        connection: &Connection,
    ) -> Result<(String, Arc<Session>)> {
        let peer_id = connection.remote_id().to_string();
        let (mut send, mut recv) = connection.accept_bi().await.map_err(peer_error)?;
        let (request, _): (Envelope<ServiceRequest>, _) = protocol::read_message(&mut recv)
            .await
            .map_err(peer_error)?;
        let ServiceRequest::Bind {
            service_id,
            download_mbps,
        } = request.message
        else {
            return Err(CoreError::invalid("Service connection not established"));
        };
        let services = self.services.clone();
        let register_connection = connection.clone();
        let key = Key {
            peer_id: peer_id.clone(),
            service_id: service_id.clone(),
            direction: ServiceDirection::Incoming,
        };
        let defaults = self.settings.transport;
        let peer = self.peers.get(&peer_id).await;
        let runtime = self.clone();
        let (session, download_mbps) = match node
            .bind_service(&peer_id, &service_id, move |link, overrides, preference| {
                let tuning = overrides.resolve(defaults);
                let sender = tuning.negotiate(download_mbps);
                Ok((
                    services.insert_incoming(
                        key,
                        register_connection,
                        sender,
                        link,
                        links::Routing::new(preference, &runtime),
                    ),
                    tuning.download_mbps,
                ))
            })
            .await
        {
            Ok(session) => session,
            Err(error) => {
                send_control(node, &mut send, Response::Error(error.clone())).await?;
                let _ = send.finish();
                // Deliver the refusal before the connection is closed.
                let _ = send.stopped().await;
                return Err(error);
            }
        };
        let routes = peer.tcp.subscribe();
        send_control(
            node,
            &mut send,
            Response::ServiceBound {
                link: session.link,
                preference: session.routing.preference(),
                download_mbps,
            },
        )
        .await?;
        let _ = send.finish();
        self.watch_service(node, &session, routes);
        Ok((service_id, session))
    }

    async fn serve_stream(
        &self,
        node: Node,
        provided_service: Option<String>,
        mut lease: Lease,
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let Ok(Ok((request, prefix))) = timeout(
            CONNECT_WAIT,
            protocol::read_message::<_, Envelope<ServiceRequest>>(&mut recv),
        )
        .await
        else {
            return;
        };
        let (service_id, endpoint_id) = match (provided_service, &request.message) {
            (
                Some(_),
                ServiceRequest::TcpPort {
                    primary,
                    candidates,
                    nonce,
                },
            ) => {
                // An extra carrier must not extend the idle lease of a service.
                let session = lease.session.clone();
                drop(lease);
                if let Err(error) = self
                    .accept_port(
                        &node,
                        &session,
                        primary,
                        (candidates.clone(), *nonce),
                        (send, recv, prefix),
                    )
                    .await
                {
                    tracing::debug!(%error,"Additional TCP port ended");
                }
                return;
            }
            (
                provided,
                ServiceRequest::ProbePath { .. }
                | ServiceRequest::OpenPath(_)
                | ServiceRequest::PrepareTcp { .. }
                | ServiceRequest::ReviewPath { .. }
                | ServiceRequest::Delivery { .. }
                | ServiceRequest::JoinPath { .. }
                | ServiceRequest::ChoosePath(_)
                | ServiceRequest::ApplyPath(_),
            ) => {
                self.serve_routing(
                    &node,
                    &lease.session,
                    provided.as_deref(),
                    (send, recv),
                    request.message,
                )
                .await;
                return;
            }
            (_, ServiceRequest::Measure { mode }) => {
                self.serve_measurement(&node, &lease, send, recv, prefix, *mode)
                    .await;
                return;
            }
            (
                Some(service_id),
                ServiceRequest::OpenUdp { endpoint_id, .. } | ServiceRequest::Open { endpoint_id },
            ) => (service_id, endpoint_id.clone()),
            _ => return,
        };
        let peer_id = lease.session.connection.remote_id().to_string();
        let activity = lease.session.activity.clone();
        let _ = node.update_peer_name(&peer_id, request.node_name).await;
        // Keep the response stream here until the control queue registers the flow.
        let (handoff, receive) = oneshot::channel::<SendStream>();
        let result = async {
            let route = lease.session.ready_path().await?;
            let permit = node.prepare_open(&peer_id, &service_id, &endpoint_id).await?;
            if let ServiceRequest::OpenUdp { digest, .. } = request.message {
                return Self::serve_udp(&node, lease, permit, digest, route, receive, recv).await;
            }
            permit.verify_target(crate::Protocol::Tcp).await?;
            let tcp = tokio::select! {
                _ = permit.cancellation.cancelled() => return Err(CoreError::new("GRANT_STALE", "Access changed")),
                result = timeout(TARGET_WAIT, TcpStream::connect(permit.target)) => match result {
                    Ok(Ok(stream)) => stream,
                    _ => return Err(CoreError::new("TARGET_UNAVAILABLE", "Service temporarily unavailable")),
                },
            };
            let response_node = node.clone();
            let target_id = permit.endpoint_id.clone();
            node.spawn_flow(permit, async move {
                let send = lease.admit(&target_id, async {
                    let mut send = receive.await.map_err(|_| CoreError::internal())?;
                    send_control(&response_node, &mut send, Response::Ready).await?;
                    Ok(send)
                }).await?;
                lease.forward(tcp, send, recv, prefix).await
            }).await
        }.await;
        match result {
            Ok(_) => {
                let _ = handoff.send(send);
            }
            Err(error) => {
                activity.attempt(&endpoint_id, Some(error.clone()));
                let _ = send_control(&node, &mut send, Response::Error(error)).await;
                let _ = send.finish();
            }
        }
    }

    async fn prepare_access(
        &self,
        node: &Node,
        entry: &Entry,
        request: impl Future<Output = Result<ServiceRequest>>,
    ) -> Result<(Lease, links::Route, ServiceRequest)> {
        let key = Key::outgoing(entry);
        let (dial, activity) = self.services.prepare(&key);
        async {
            let request = request.await?;
            let lease = self.outgoing_service(node, &key, &dial, &activity).await?;
            let route = lease.session.ready_path().await?;
            Ok((lease, route, request))
        }
        .await
        .inspect_err(|error: &CoreError| activity.attempt(&entry.endpoint_id, Some(error.clone())))
    }

    pub(crate) async fn forward_outgoing(
        &self,
        node: &Node,
        entry: &Arc<Entry>,
        tcp: TcpStream,
    ) -> Result<()> {
        let (mut lease, route, request) = self
            .prepare_access(node, entry, async {
                Ok(ServiceRequest::Open {
                    endpoint_id: entry.endpoint_id.clone(),
                })
            })
            .await?;
        let session = lease.session.clone();
        let (send, recv, prefix) = lease
            .admit(&entry.endpoint_id, async {
                let (response, send, recv, prefix) = session
                    .open_channel(node, request, StreamAffinity::Sticky(route.id))
                    .await?;
                match response {
                    Response::Ready => Ok((send, recv, prefix)),
                    _ => Err(CoreError::new(
                        "VERSION_UNSUPPORTED",
                        "Incompatible device protocol",
                    )),
                }
            })
            .await?;
        node.record_entry_error(entry, None).await;
        lease.forward(tcp, send, recv, prefix).await
    }
}
