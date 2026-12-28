use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use bytes::BytesMut;
use iroh::endpoint::{Connection, PathId, RecvStream, SendStream};
use noq::StreamAffinity;
use tokio::{
    net::TcpStream,
    sync::{Mutex as AsyncMutex, oneshot, watch},
    time::{Instant, timeout},
};

use crate::{
    ConnectionPath, CoreError, Entry, LinkEnd, LinkMode, Node, Result, SendProfile, SenderProfiles,
    ServiceConnection, ServiceConnectionKey as Key, ServiceConnectionState, ServiceDirection,
    ServiceLink, ServiceLinkQuality, ServicePaths,
    protocol::{self, Envelope, Response, ServiceRequest},
};

mod adaptive;
mod datagrams;
mod demand;
mod flow;
mod links;
mod measurement;
mod monitoring;
mod parallel;
mod policy;
mod routing;
mod tcp;
mod udp;
use monitoring::Activity;

use super::{
    CONNECT_WAIT, TARGET_WAIT, TransportRuntime,
    control::incompatible,
    links::{DirectPath, History, Reading, connection_end, relay_host},
    peer_error,
    peers::IDLE_LEASE,
    send_control,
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

// Keep the slot alive while preparing an outgoing request. A settings change
// replaces the dial lock, invalidating the pending bind but retaining counters.
struct Outgoing<'a> {
    key: &'a Key,
    dial: Arc<AsyncMutex<()>>,
    activity: Arc<Activity>,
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
        self.activity.tcp.new_session();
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
    sender: SenderProfiles,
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
    activity: Arc<Activity>,
}

struct Usage {
    leases: usize,
    business_flows: usize,
    active_flows: usize,
    failover_checks: Option<Arc<[PathId]>>,
    fast_paths: Option<Arc<[PathId]>>,
    idle_since: Instant,
}

struct Lease {
    session: Arc<Session>,
}

type Streams = (SendStream, RecvStream);

impl Session {
    fn new(
        connection: Connection,
        sender: SenderProfiles,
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
            usage: Mutex::new(Usage {
                leases: 0,
                business_flows: 0,
                active_flows: 0,
                failover_checks: None,
                fast_paths: None,
                idle_since: Instant::now(),
            }),
            activity,
        })
    }

    fn lease(self: &Arc<Self>) -> Lease {
        self.usage.lock().unwrap().leases += 1;
        Lease {
            session: self.clone(),
        }
    }

    async fn start_channel(
        &self,
        node: &Node,
        request: ServiceRequest,
        affinity: StreamAffinity,
    ) -> Result<Streams> {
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

    async fn read_reply(&self, node: &Node, recv: &mut RecvStream) -> Result<(Response, BytesMut)> {
        let (response, prefix) = protocol::read_message(recv).await.map_err(peer_error)?;
        Ok((self.accept_reply(node, response).await?, prefix))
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
        if usage.leases == 0 {
            usage.idle_since = Instant::now();
        }
    }
}

async fn service_handshake<T>(operation: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(CONNECT_WAIT, operation)
        .await
        .map_err(|_| CoreError::new("CONNECT_TIMEOUT", "Service connection timed out"))?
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
        for slot in self.0.lock().unwrap().values() {
            slot.activity.tcp.clear();
            if let Some(session) = slot.live_session() {
                session.refresh_route(tracker);
            }
        }
    }

    /// Snapshot only live, validated direct routes for the peer. No address cache
    /// survives a path change, service removal, or network rebind.
    pub(super) fn direct_routes(&self, peer: iroh::EndpointId) -> Vec<(DirectPath, bool)> {
        let mut routes = Vec::new();
        self.for_each_live(|session| {
            if session.connection.remote_id() == peer {
                session.direct_paths(&mut routes);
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
                    history.routing = Some(paths.routing);
                    history.open_paths = paths.open_paths;
                }
                history
            })
            .unwrap_or_else(|| History::default().snapshot())
    }

    fn prepare<'a>(&self, key: &'a Key) -> Outgoing<'a> {
        let mut entries = self.0.lock().unwrap();
        let slot = entries.entry(key.clone()).or_default();
        slot.idle_released_at = None;
        Outgoing {
            key,
            dial: slot.dial.clone(),
            activity: slot.activity.clone(),
        }
    }

    fn lease(&self, key: &Key) -> Option<Lease> {
        let entries = self.0.lock().unwrap();
        Some(entries.get(key)?.live_session()?.lease())
    }

    fn lease_by_session(&self, id: &str) -> Option<(Key, Lease)> {
        self.0.lock().unwrap().iter().find_map(|(key, slot)| {
            let session = slot.live_session()?;
            (session.routing.id == id).then(|| (key.clone(), session.lease()))
        })
    }

    fn insert_incoming(
        &self,
        key: Key,
        connection: Connection,
        sender: SenderProfiles,
        link: ServiceLink,
        routing: links::Routing,
    ) -> Arc<Session> {
        let mut entries = self.0.lock().unwrap();
        let slot = entries.entry(key).or_default();
        let session = Session::new(connection, sender, link, slot.activity.clone(), routing);
        slot.install(session.clone());
        session
    }

    fn insert_outgoing(&self, pending: &Outgoing<'_>, session: Arc<Session>) -> Result<()> {
        let mut entries = self.0.lock().unwrap();
        let slot = entries
            .get_mut(pending.key)
            .ok_or_else(|| CoreError::new("PAIR_REQUIRED", "Device unpaired"))?;
        if !Arc::ptr_eq(&slot.dial, &pending.dial) {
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
        self.services.0.lock().unwrap().retain(|key, slot| {
            let dialing = Arc::strong_count(&slot.dial) > 1;
            let mut ended = None;
            if !dialing && let Some(session) = &slot.session {
                ended = session.expired();
                if let Some(reason) = ended {
                    slot.idle_released_at = (reason == LinkEnd::Idle).then(crate::model::now_ms);
                    slot.session = None;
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
    }
}

impl Node {
    async fn entry_key(&self, id: &str) -> Result<Key> {
        let entry = self.entry(id).await?;
        entry.check_service()?;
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
        let pending = self.services.prepare(key);
        service_handshake(self.bind_outgoing(node, &pending)).await
    }

    pub(crate) fn active_paths(&self) -> Vec<ServicePaths> {
        self.services
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(key, slot)| {
                let paths = slot.live_session()?.routes();
                Some(ServicePaths {
                    peer_id: key.peer_id.clone(),
                    peer_name: None,
                    service_id: key.service_id.clone(),
                    service_name: None,
                    direction: key.direction,
                    local_egress: paths.local_egress,
                    routing: paths.routing,
                    open_paths: paths.open_paths,
                })
            })
            .collect()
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
        self.maintain_ports(node, session);
        let session = session.clone();
        let receiver = session.clone();
        self.spawn(async move { receiver.drive_datagrams().await });
        let infrastructure = self.infrastructure.clone();
        let runtime = self.clone();
        let node = node.clone();
        self.spawn(async move {
            tokio::select! {
                _ = session.watch_paths(routes, &infrastructure) => {}
                _ = runtime.restore_tcp(&node, &session), if session.link.mode.allows(ConnectionPath::Tcp) => {}
                _ = session.remember_paths(&node) => {}
            }
        });
    }

    async fn bind_outgoing(&self, node: &Node, pending: &Outgoing<'_>) -> Result<Lease> {
        let key = pending.key;
        let _dial = pending.dial.lock().await;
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
                tcp_plan: true,
                download_mbps: tuning.download_mbps,
            },
        )
        .await?;
        let _ = send.finish();
        let (response, _): (Envelope<Response>, _) = protocol::read_message(&mut recv)
            .await
            .map_err(peer_error)?;
        let (link, download_mbps, preference, tcp_plan) = match response.message {
            Response::ServiceBound {
                link,
                download_mbps,
                preference,
                tcp_plan,
            } => (link, download_mbps, preference, tcp_plan),
            Response::Error(error) => return Err(error),
            _ => return Err(incompatible()),
        };
        let session = Session::new(
            connection,
            tuning.negotiate(download_mbps),
            link,
            pending.activity.clone(),
            links::Routing::new(preference, tcp_plan, self),
        );
        let lease = session.lease();
        self.services.insert_outgoing(pending, session.clone())?;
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
            tcp_plan,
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
                        links::Routing::new(preference, tcp_plan, &runtime),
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
                tcp_plan: true,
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
        lease: Lease,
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
                | ServiceRequest::PrepareTcp(_)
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
        let (handoff, receive) = oneshot::channel::<Streams>();
        let result = async {
            lease.session.ready_path().await?;
            let permit = node.prepare_open(&peer_id, &service_id, &endpoint_id).await?;
            if let ServiceRequest::OpenUdp { digest, .. } = request.message {
                return Self::serve_udp(&node, lease, permit, digest, receive).await;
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
                let (flow, (send, recv)) = lease.admit(&target_id, receive, async |mut send, recv| {
                    send_control(&response_node, &mut send, Response::Ready).await?;
                    Ok((send, recv))
                }).await?;
                flow.forward(tcp, send, recv, prefix).await
            }).await
        }.await;
        match result {
            Ok(_) => {
                let _ = handoff.send((send, recv));
            }
            Err(error) => {
                activity.attempt(&endpoint_id, Some(error.clone()));
                let _ = send_control(&node, &mut send, Response::Error(error)).await;
                let _ = send.finish();
            }
        }
    }
}
