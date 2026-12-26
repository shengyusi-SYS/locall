mod carrier;
mod discovery;
mod infrastructure;
mod links;
mod pairing;
mod peers;
mod probes;
mod services;
mod share_links;
mod tcp;
mod tracker;
mod tuning;

use std::{collections::HashSet, sync::Arc, time::Duration};

use carrier::Carrier;
use discovery::Hint;
use futures_util::{StreamExt, stream};
use iroh::{
    Endpoint, EndpointAddr, Watcher,
    endpoint::{Connection, RecvStream, SendStream, Side},
};
use peers::{Peer, Peers, is_network_error};
pub(crate) use probes::validate_probes;
pub(crate) use services::ServiceAvailability;
use services::Services;
use tokio::{
    io::AsyncWrite,
    sync::Semaphore,
    time::{Instant, MissedTickBehavior, interval, sleep, timeout},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    CoreError, DeviceLabel, NetworkSetting, NetworkStatus, Node, Pairing, PeerConnection, Result,
    RuntimeState, Settings,
    protocol::{self, Envelope, Request, Response},
};

const CONNECT_WAIT: Duration = Duration::from_secs(10);
const TARGET_WAIT: Duration = Duration::from_secs(5);

fn invitation_not_ready() -> CoreError {
    CoreError::new(
        "INVITE_NOT_READY",
        "Cannot create an invitation. Check your network, discovery and relay settings",
    )
}

#[derive(Clone)]
pub struct TransportRuntime {
    endpoint: Endpoint,
    pub(crate) network: crate::network::Network,
    started_at: i64,
    cancellation: CancellationToken,
    tasks: TaskTracker,
    peers: Arc<Peers>,
    services: Arc<Services>,
    directory_slots: Arc<Semaphore>,
    measurement_slot: Arc<Semaphore>,
    link_checks: Arc<Semaphore>,
    carrier: Carrier,
    tcp_listener: Arc<tcp::Listener>,
    settings: Settings,
    infrastructure: infrastructure::Infrastructure,
    observations: Arc<probes::Observations>,
    discovery: Arc<discovery::Discovery>,
    window: Arc<pairing::Window>,
}

fn link_check_busy() -> CoreError {
    CoreError::new("LINK_CHECK_BUSY", "Another link check is in progress")
}

impl TransportRuntime {
    fn check_slot(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        self.link_checks
            .try_acquire()
            .map_err(|_| link_check_busy())
    }

    pub(crate) fn transport_defaults(&self) -> crate::TransportSettings {
        self.settings.transport
    }

    pub(crate) fn network_status(&self, saved: &Settings) -> NetworkStatus {
        let active = &self.settings;
        let mut network_pending = Vec::new();
        if saved.egress != active.egress {
            network_pending.push(NetworkSetting::Egress);
        }
        if infrastructure::changed(saved, active) {
            network_pending.push(NetworkSetting::Infrastructure);
        }
        if saved.direct_port != active.direct_port {
            network_pending.push(NetworkSetting::DirectPort);
        }
        if saved.tcp != active.tcp {
            network_pending.push(NetworkSetting::Tcp);
        }
        if saved.transport.defaults() != active.transport {
            network_pending.push(NetworkSetting::Transport);
        }
        NetworkStatus {
            active_egress: Some(active.egress.clone()),
            active_transport: Some(active.transport.resolved()),
            network_pending,
        }
    }

    async fn bind(node: &Node, mut settings: Settings) -> Result<Self> {
        settings.transport = settings.transport.defaults();
        let infrastructure = infrastructure::Infrastructure::new(&settings)?;
        let network = crate::network::Network::new(&settings).await?;
        let carrier = Carrier::default();
        let builder = network.endpoint(infrastructure.builder(), settings.direct_port)?;
        let endpoint = carrier
            .configure_endpoint(builder)
            .secret_key(node.secret_key())
            .transport_config(tuning::quic_config(settings.transport))
            .alpns(vec![
                protocol::ALPN.to_vec(),
                protocol::SERVICE_ALPN.to_vec(),
            ])
            .bind()
            .await
            .map_err(|error| {
                tracing::error!(%error, "endpoint initialization failed");
                if let iroh::endpoint::BindError::Sockets { source, .. } = &error {
                    if source.kind() == std::io::ErrorKind::AddrInUse {
                        return CoreError::port_in_use();
                    }
                    if matches!(settings.egress, crate::Egress::Interface { .. }) {
                        return crate::network::unavailable();
                    }
                }
                CoreError::new(
                    "HOST_UNAVAILABLE",
                    "Could not start device connections. Check network settings",
                )
            })?;
        Ok(Self {
            started_at: crate::model::now_ms(),
            discovery: discovery::Discovery::attach(&endpoint, settings.lan_discovery),
            window: Arc::default(),
            endpoint,
            cancellation: CancellationToken::new(),
            tasks: TaskTracker::new(),
            peers: Arc::new(Peers::new(network.clone())),
            network,
            services: Arc::default(),
            directory_slots: Arc::new(Semaphore::new(8)),
            measurement_slot: Arc::new(Semaphore::new(1)),
            link_checks: Arc::new(Semaphore::new(2)),
            carrier,
            tcp_listener: Arc::default(),
            settings,
            infrastructure,
            observations: Arc::default(),
        })
    }

    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        let cancellation = self.cancellation.clone();
        self.tasks.spawn(async move {
            tokio::select! {
                _ = cancellation.cancelled() => {},
                _ = future => {},
            }
        });
    }

    pub(crate) async fn peer_connections(
        &self,
        devices: &[DeviceLabel],
        wanted: &HashSet<String>,
    ) -> Vec<PeerConnection> {
        let mut result = Vec::with_capacity(devices.len());
        for device in devices {
            let peer = self.peers.get(&device.peer_id).await;
            result.push(
                peer.view(device.peer_id.clone(), wanted.contains(&device.peer_id))
                    .await,
            );
        }
        result
    }

    pub(crate) fn announce_change(&self, node: Node, changed_peer: Option<String>) {
        let runtime = self.clone();
        self.spawn(async move {
            let peers = runtime.peers.connected_peers(changed_peer.as_deref()).await;
            stream::iter(peers)
                .for_each_concurrent(8, |peer| {
                    let runtime = runtime.clone();
                    let node = node.clone();
                    async move {
                        if node
                            .require_paired_peer(&peer.remote_id().to_string())
                            .await
                            .is_ok()
                        {
                            let _ = timeout(
                                CONNECT_WAIT,
                                runtime.request_on(&node, &peer, Request::DirectoryChanged),
                            )
                            .await;
                        }
                    }
                })
                .await;
        });
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub(crate) async fn invitation_endpoint(&self) -> Result<EndpointAddr> {
        let has_relay = self.infrastructure.has_relay();
        let has_discovery = self.infrastructure.has_discovery();
        let ready = async {
            if self.settings.infrastructure_mode == "hybrid" {
                // A newly deployed discovery service may not be reachable yet.
                // A connected relay is enough to bootstrap pairing. Don't copy
                // the inviter's interface addresses into a hybrid invitation.
                let mut relays = self.endpoint.home_relay_status();
                loop {
                    if let Some(relay) = relays.get().into_iter().find(|relay| relay.is_connected())
                    {
                        return Ok(EndpointAddr::new(self.endpoint.id())
                            .with_relay_url(relay.url().clone()));
                    }
                    relays.updated().await.map_err(|_| invitation_not_ready())?;
                }
            }
            if has_relay {
                self.endpoint.online().await;
            }
            if has_relay && has_discovery {
                self.wait_for_publication().await?;
                return Ok(EndpointAddr::new(self.endpoint.id()));
            }
            // A private network without discoverable relay addresses needs hints.
            // A cold start can yield LAN addresses before the first UDP reply.
            if !has_relay && !self.infrastructure.probes.is_empty() {
                self.observations.wait_for_first().await;
            }
            let mut addresses = self.endpoint.watch_addr();
            loop {
                let mut address = addresses.get();
                if !has_relay {
                    self.observations.include_in(&mut address);
                }
                if !address.addrs.is_empty() {
                    return Ok(address);
                }
                addresses
                    .updated()
                    .await
                    .map_err(|_| invitation_not_ready())?;
            }
        };
        tokio::select! {
            _ = self.cancellation.cancelled() => Err(CoreError::new("CORE_STOPPED", "Start forwarding first")),
            result = timeout(CONNECT_WAIT, ready) => result.map_err(|_| invitation_not_ready())?,
        }
    }

    async fn wait_for_publication(&self) -> Result<()> {
        let lookup = self
            .endpoint
            .address_lookup()
            .map_err(|_| invitation_not_ready())?;
        let mut relays = self.endpoint.home_relay_status();
        loop {
            let results = lookup.resolve(self.endpoint.id());
            tokio::pin!(results);
            while let Some(result) = results.next().await {
                if let Ok(Ok(item)) = result {
                    let published = item.to_endpoint_addr();
                    if relays.get().iter().any(|relay| {
                        relay.is_connected() && published.relay_urls().any(|url| url == relay.url())
                    }) {
                        return Ok(());
                    }
                }
            }
            sleep(Duration::from_millis(400)).await;
        }
    }

    async fn connection(&self, node: &Node, peer_id: &str) -> Result<Connection> {
        self.connection_via(node, peer_id, None).await
    }

    async fn connection_via(
        &self,
        node: &Node,
        peer_id: &str,
        hint: Option<Hint<'_>>,
    ) -> Result<Connection> {
        let peer = self.peers.get(peer_id).await;
        let _dial = peer.dial.lock().await;
        if let Some(connection) = peer.connection().await {
            return Ok(connection);
        }
        let connection = match self.dial(node, peer_id, protocol::ALPN, hint).await {
            Ok(connection) => connection,
            Err(error) => {
                peer.failed(&error).await;
                return Err(error);
            }
        };
        self.register_connection(node.clone(), connection.clone())
            .await;
        Ok(connection)
    }

    async fn request_on(
        &self,
        node: &Node,
        connection: &Connection,
        request: Request,
    ) -> Result<Envelope<Response>> {
        let (mut send, mut recv) = connection.open_bi().await.map_err(peer_error)?;
        send_control(node, &mut send, request).await?;
        let response = protocol::read_reply(&mut recv).await.map_err(peer_error)?;
        let _ = send.finish();
        let peer_id = connection.remote_id().to_string();
        self.peers.get(&peer_id).await.responded().await;
        if let Response::Error(error) = response.message {
            return Err(error);
        }
        Ok(response)
    }

    async fn request(&self, node: &Node, peer_id: &str, request: Request) -> Result<Response> {
        let peer = self.peers.get(peer_id).await;
        let result = timeout(CONNECT_WAIT, async {
            let hint = match &request {
                Request::PairSync { pairing_id, .. } => Some(Hint::Pairing(pairing_id)),
                _ => None,
            };
            let connection = self.connection_via(node, peer_id, hint).await?;
            let response = self.request_on(node, &connection, request).await?;
            let _ = node.update_peer_name(peer_id, response.node_name).await;
            Ok(response.message)
        })
        .await
        .unwrap_or_else(|_| {
            Err(CoreError::new(
                "CONNECT_TIMEOUT",
                "Device request timed out",
            ))
        });
        if let Err(error) = &result {
            if is_network_error(error) {
                peer.failed(error).await;
            }
        }
        result
    }

    async fn accept_connections(self, node: Node) {
        while let Some(incoming) = self.endpoint.accept().await {
            let runtime = self.clone();
            let node = node.clone();
            self.spawn(async move {
                let connection = match incoming.await {
                    Ok(value) => value,
                    Err(_) => return,
                };
                if connection.alpn() == protocol::SERVICE_ALPN {
                    runtime.accept_service(node, connection).await;
                } else {
                    runtime.register_connection(node, connection).await;
                }
            });
        }
    }

    async fn register_connection(&self, node: Node, connection: Connection) {
        let peer_id = connection.remote_id().to_string();
        let peer = self.peers.get(&peer_id).await;
        if !peer.register(connection.clone()).await {
            return;
        }
        let tcp = self.carrier.retain_control(&connection, &peer.tcp);
        let runtime = self.clone();
        self.spawn(async move {
            let mut _tcp = tcp;
            // The listener may have no route back to the dialer. Reconcile
            // a half-commit on this authenticated stream before admitting
            // the first directory request. Never wait on an outbound dial.
            if connection.side() == Side::Server
                && let Ok(Some(pending)) = node.pending_commit(&peer_id).await
            {
                let exchange = runtime.request_on(&node, &connection, sync_request(&pending));
                if let Ok(reply) = timeout(CONNECT_WAIT, exchange).await {
                    apply_sync(&node, &pending, reply.map(|r| r.message)).await;
                }
            }
            let mut events = connection.path_events();
            let mut paths = links::path_changes(&mut events);
            loop {
                let stream = tokio::select! {
                    Some(loss) = paths.next() => {
                        _tcp = runtime.carrier.retain_control(&connection, &peer.tcp);
                        peer.path_changed(&connection, loss).await;
                        if let Some(path) = connection.paths().iter().find(|p| p.is_selected()) {
                            runtime.infrastructure.tracker.selected(path.remote_addr(), false);
                            if let iroh::TransportAddr::Ip(ip) = path.remote_addr()
                                && let Err(error) = node.remember_direct(connection.remote_id(), *ip).await
                            {
                                tracing::debug!(%error, "Failed to save direct address");
                            }
                        }
                        continue;
                    }
                    stream = connection.accept_bi() => stream,
                };
                let Ok((send, recv)) = stream else { break };
                let handler = runtime.clone();
                let node = node.clone();
                let connection = connection.clone();
                runtime.spawn(async move {
                    handler.handle_stream(node, connection, send, recv).await;
                });
            }
            peer.closed(&connection).await;
            runtime.peers.wake.notify_one();
        });
    }

    async fn handle_stream(
        &self,
        node: Node,
        connection: Connection,
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let request = timeout(
            CONNECT_WAIT,
            protocol::read_message::<_, Envelope<Request>>(&mut recv),
        )
        .await;
        let (request, prefix) = match request {
            Ok(Ok(value)) => value,
            _ => return,
        };
        let peer_id = connection.remote_id().to_string();
        let peer = self.peers.get(&peer_id).await;
        peer.responded().await;
        if let Request::TcpLink {
            candidates,
            nonce,
            ipv6,
        } = request.message
        {
            self.answer_tcp(
                &node,
                &connection,
                &peer.tcp,
                (candidates, nonce, ipv6),
                (send, recv, prefix),
            )
            .await;
            return;
        }
        let response = match self
            .handle_control(
                &node,
                &connection,
                &peer_id,
                &request.node_name,
                request.message,
            )
            .await
        {
            Ok(value) => value,
            Err(error) => Response::Error(error),
        };
        // PairSync may have just committed the first devices row.
        let _ = node.update_peer_name(&peer_id, request.node_name).await;
        if let Ok(settings) = node.settings().await {
            let _ = protocol::write_reply(
                &mut send,
                &Envelope {
                    node_name: settings.node_name,
                    message: response,
                },
            )
            .await;
        }
        let _ = send.finish();
    }

    async fn handle_control(
        &self,
        node: &Node,
        connection: &Connection,
        peer_id: &str,
        peer_name: &str,
        request: Request,
    ) -> Result<Response> {
        match request {
            Request::RequestInvite { tcp } => self.request_invite(node, connection, tcp).await,
            Request::PairBegin {
                invitation_id,
                token,
                address,
            } => {
                let route = pairing::route(connection, address, peer_name)?;
                self.claim(node, &invitation_id, &token, route).await
            }
            Request::PairSync {
                pairing_id,
                confirmed,
                committed,
            } => {
                let pairing = node
                    .receive_pairing_status(peer_id, &pairing_id, confirmed, committed)
                    .await?;
                Ok(Response::Pairing(pairing))
            }
            Request::ListServices => Ok(Response::Services(node.services_for_peer(peer_id).await?)),
            Request::SharePreview { link_id, token } => {
                let (service, already_authorized) =
                    node.preview_for_peer(peer_id, link_id, token).await?;
                Ok(Response::ShareOffer {
                    service: Box::new(service),
                    already_authorized,
                })
            }
            Request::ShareClaim {
                link_id,
                token,
                address,
            } => {
                let route = pairing::route(connection, address, peer_name)?;
                let service_id = node.grant_share_link(route, link_id, token).await?;
                Ok(Response::ShareClaimed {
                    service_id,
                    address: self.endpoint.addr(),
                })
            }
            Request::ClientScript { service_id, digest } => Ok(Response::ClientScript(
                node.share_client_script(peer_id, &service_id, &digest)
                    .await?,
            )),
            Request::DirectoryChanged => {
                node.require_paired_peer(peer_id).await?;
                let peer = self.peers.get(peer_id).await;
                peer.invalidate().await;
                // A changed grant can affect a paused entry or be the first service
                // shared with this peer. Refresh once without making it a keepalive.
                self.schedule_directory(node, peer_id.to_owned(), peer);
                Ok(Response::Ready)
            }
            Request::TcpLink { .. } => unreachable!("TCP link has its own control exchange"),
        }
    }

    async fn synchronize(&self, node: &Node) {
        if let Ok(pairings) = node.pairings(crate::node::PairingScope::Pending).await {
            stream::iter(pairings)
                .for_each_concurrent(8, |pairing| async move {
                    let reply = self
                        .request(node, &pairing.peer_id, sync_request(&pairing))
                        .await;
                    apply_sync(node, &pairing, reply).await;
                })
                .await;
        }
    }

    pub(crate) async fn refresh_peer_services(
        &self,
        node: &Node,
        id: &str,
        force: bool,
    ) -> Result<()> {
        let peer = self.peers.get(id).await;
        let _refresh = peer.refresh.lock().await;
        self.refresh_peer_locked(node, id, &peer, force).await
    }

    async fn refresh_peer_locked(
        &self,
        node: &Node,
        id: &str,
        peer: &Peer,
        force: bool,
    ) -> Result<()> {
        if !force && !peer.refresh_due().await {
            return Ok(());
        }
        let _slot = tokio::select! {
            _ = self.cancellation.cancelled() => return Err(CoreError::new("CORE_STOPPED", "Forwarding stopped")),
            permit = self.directory_slots.acquire() => permit.map_err(|_| CoreError::internal())?,
        };
        let started = Instant::now();
        let result = async {
            match self.request(node, id, Request::ListServices).await? {
                Response::Services(services) => node.set_remote_services(id, services).await,
                _ => Err(CoreError::new(
                    "VERSION_UNSUPPORTED",
                    "Incompatible device protocol",
                )),
            }
        }
        .await;
        peer.refreshed(result.as_ref().err(), started.elapsed())
            .await;
        if result.is_ok() {
            node.clear_peer_connection_errors(id).await?;
            self.peers.wake.notify_one();
        }
        result
    }

    async fn maintain_peers(&self, node: &Node) -> Result<()> {
        let entries = node.listening_entries().await?;
        self.maintain_services(node, &entries);
        let known = node.visible_peer_ids().await?;
        let wanted = entries
            .into_iter()
            .filter(|e| e.enabled && known.contains(&e.peer_id))
            .map(|e| e.peer_id)
            .collect::<HashSet<_>>();
        let mut protected = node.active_peers().await?;
        protected.extend(wanted.iter().cloned());
        protected.extend(
            node.pairings(crate::node::PairingScope::Pending)
                .await?
                .into_iter()
                .map(|p| p.peer_id),
        );
        self.peers.expire_idle(&protected, &known).await;
        for id in wanted {
            let peer = self.peers.get(&id).await;
            if peer.refresh_due().await {
                self.schedule_directory(node, id, peer);
            }
        }
        Ok(())
    }

    fn schedule_directory(&self, node: &Node, id: String, peer: Arc<Peer>) {
        let Ok(refresh) = peer.refresh.clone().try_lock_owned() else {
            return;
        };
        let runtime = self.clone();
        let node = node.clone();
        self.spawn(async move {
            let _refresh = refresh;
            let _ = runtime.refresh_peer_locked(&node, &id, &peer, false).await;
        });
    }
}

fn tcp_link_unavailable() -> CoreError {
    CoreError::new(
        "TCP_LINK_UNAVAILABLE",
        "Cannot establish a direct TCP connection",
    )
}

impl Node {
    pub async fn lan_discovery_active(&self) -> bool {
        self.inner
            .runtime
            .read()
            .await
            .as_ref()
            .is_some_and(|runtime| runtime.discovery.available())
    }

    pub async fn network_status(&self, saved: &Settings) -> NetworkStatus {
        self.inner
            .runtime
            .read()
            .await
            .as_ref()
            .map(|runtime| runtime.network_status(saved))
            .unwrap_or_default()
    }

    pub(crate) async fn service_availability(&self) -> ServiceAvailability {
        let runtime = self.inner.runtime.read().await.clone();
        match runtime {
            Some(runtime) => runtime
                .services
                .availability(runtime.peers.available().await),
            None => ServiceAvailability::default(),
        }
    }

    /// Native network callbacks and foreground recovery feed iroh's own migration logic.
    pub async fn network_changed(&self) {
        let runtime = self.inner.runtime.read().await.clone();
        if let Some(runtime) = runtime {
            let _ = self.refresh_network(&runtime, true).await;
        } else if *self.inner.runtime_state.borrow() == RuntimeState::Failed {
            let _ = self.reconcile_runtime().await;
        }
    }

    pub(crate) async fn transport(&self) -> Result<TransportRuntime> {
        self.inner
            .runtime
            .read()
            .await
            .clone()
            .ok_or_else(|| CoreError::new("CORE_STOPPED", "Start forwarding first"))
    }

    pub async fn start_runtime(&self) -> Result<()> {
        let current = self.inner.runtime.write().await;
        if current.is_some() {
            return Ok(());
        }
        self.activate(current, self.settings().await?).await
    }

    async fn activate(
        &self,
        mut current: tokio::sync::RwLockWriteGuard<'_, Option<TransportRuntime>>,
        settings: Settings,
    ) -> Result<()> {
        self.set_runtime_state(RuntimeState::Starting, None).await?;
        let runtime = match TransportRuntime::bind(self, settings).await {
            Ok(runtime) => runtime,
            Err(error) => {
                self.set_runtime_state(RuntimeState::Failed, Some(error.clone()))
                    .await?;
                return Err(error);
            }
        };
        runtime.start_tcp_listener().await;
        runtime.start_discovery();
        runtime.start_probes();
        runtime.watch_relay_access();
        self.watch_network(&runtime);
        *current = Some(runtime.clone());
        self.publish_runtime(RuntimeState::Running, None, Some(runtime.clone()))
            .await?;
        drop(current);
        let receiver = runtime.clone();
        let node = self.clone();
        runtime.spawn(async move {
            receiver.accept_connections(node).await;
        });
        let background = runtime.clone();
        let node = self.clone();
        runtime.spawn(async move {
            let mut tick = interval(Duration::from_secs(1));
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                background.synchronize(&node).await;
            }
        });
        let background = runtime.clone();
        let node = self.clone();
        runtime.spawn(async move {
            let mut tick = interval(Duration::from_secs(5));
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! { _ = tick.tick() => {}, _ = background.peers.wake.notified() => {} }
                if let Err(error) = background.maintain_peers(&node).await {
                    tracing::warn!(code = %error.code, "peer maintenance failed");
                }
            }
        });
        if crate::node::programs::SUPPORTED {
            let node = self.clone();
            runtime.spawn(async move {
                let mut tick = interval(Duration::from_secs(1));
                tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    if let Err(error) = node.refresh_program_targets().await {
                        tracing::debug!(code = %error.code, "program target refresh failed");
                    }
                }
            });
        }
        self.listening_entries().await?;
        Ok(())
    }

    pub async fn set_keep_running(&self, enabled: bool) -> Result<()> {
        self.update_settings(crate::UpdateSettings {
            keep_running: Some(enabled),
            ..Default::default()
        })
        .await?;
        self.reconcile_runtime().await
    }

    pub async fn reconcile_runtime(&self) -> Result<()> {
        if self.settings().await?.keep_running {
            self.start_runtime().await
        } else {
            self.stop_runtime().await
        }
    }

    pub async fn stop_runtime(&self) -> Result<()> {
        let mut current = self.inner.runtime.write().await;
        let Some(runtime) = current.take() else {
            if *self.inner.runtime_state.borrow() != RuntimeState::Stopped {
                self.set_runtime_state(RuntimeState::Stopped, None).await?;
            }
            return Ok(());
        };
        self.shutdown(runtime).await?;
        self.set_runtime_state(RuntimeState::Stopped, None).await
    }

    async fn shutdown(&self, runtime: TransportRuntime) -> Result<()> {
        self.set_runtime_state(RuntimeState::Stopping, None).await?;
        let stopped = self.stop_listeners_and_flows().await;
        // A control stream can finish before iroh has sent the last close frame.
        let _carriers = runtime.peers.retain_carriers().await;
        runtime.endpoint.close().await;
        runtime.cancellation.cancel();
        runtime.tasks.close();
        runtime.tasks.wait().await;
        stopped
    }

    pub async fn client_script(&self, peer: &str, service: &str) -> Result<(String, String)> {
        crate::adapter::ensure_scripts()?;
        let adapter = self
            .remote_directory(Some(peer), true)
            .await?
            .into_iter()
            .find(|s| s.id == service)
            .and_then(|s| s.adapter)
            .ok_or_else(CoreError::not_found)?;
        let expected = adapter.client_digest.ok_or_else(CoreError::not_found)?;
        let reply = self
            .transport()
            .await?
            .request(
                self,
                peer,
                Request::ClientScript {
                    service_id: service.to_owned(),
                    digest: adapter.digest.clone(),
                },
            )
            .await?;
        match reply {
            Response::ClientScript(source)
                if crate::adapter::digest(source.as_bytes()) == expected =>
            {
                Ok((adapter.digest, source))
            }
            _ => Err(CoreError::new(
                "SERVICE_RULE_CHANGED",
                "Adapter updated. Fetch it again",
            )),
        }
    }

    pub(crate) fn directory_changed(&self, peer: Option<String>) {
        if let Ok(current) = self.inner.runtime.try_read()
            && let Some(runtime) = current.as_ref()
        {
            runtime.announce_change(self.clone(), peer);
        }
    }

    pub(crate) fn entries_changed(&self) {
        if let Ok(current) = self.inner.runtime.try_read()
            && let Some(runtime) = current.as_ref()
        {
            runtime.peers.wake.notify_one();
        }
    }
}

fn sync_request(pairing: &Pairing) -> Request {
    Request::PairSync {
        pairing_id: pairing.id.clone(),
        confirmed: pairing.local_confirmed,
        committed: pairing.local_committed,
    }
}

async fn apply_sync(node: &Node, pairing: &Pairing, response: Result<Response>) {
    let reply = response.and_then(|message| match message {
        Response::Pairing(remote) => Ok(remote),
        _ => Err(CoreError::new(
            "VERSION_UNSUPPORTED",
            "Incompatible device protocol",
        )),
    });
    if let Err(error) = node.apply_pairing_reply(pairing, reply).await {
        tracing::debug!(code = %error.code, "pairing sync failed");
    }
}

fn peer_error(error: impl std::fmt::Display) -> CoreError {
    tracing::debug!(%error, "peer stream ended");
    CoreError::new(
        "PEER_UNAVAILABLE",
        "Device disconnected. Reconnect to the service",
    )
}

fn stream_ended(result: std::io::Result<(u64, u64)>) -> Result<()> {
    if let Err(error) = result {
        tracing::debug!(%error, "forwarding stream ended after admission");
    }
    // A client/target reset ends this flow; it is not evidence of peer failure.
    Ok(())
}

async fn send_control<W: AsyncWrite + Unpin, T: serde::Serialize>(
    node: &Node,
    writer: &mut W,
    message: T,
) -> Result<()> {
    protocol::write_message(
        writer,
        &Envelope {
            node_name: node.settings().await?.node_name,
            message,
        },
    )
    .await
    .map_err(peer_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeConfig, UpdateSettings};

    async fn private_nodes() -> (tempfile::TempDir, Node, Node) {
        let directory = tempfile::tempdir().unwrap();
        let local = Node::open(NodeConfig::new(directory.path().join("local")))
            .await
            .unwrap();
        let remote = Node::open(NodeConfig::new(directory.path().join("remote")))
            .await
            .unwrap();
        for node in [&local, &remote] {
            node.update_settings(UpdateSettings {
                infrastructure_mode: Some("private".into()),
                ..Default::default()
            })
            .await
            .unwrap();
            node.start_runtime().await.unwrap();
        }
        (directory, local, remote)
    }

    #[tokio::test]
    async fn only_unfinished_pairings_sync() {
        let (_dir, local, remote) = private_nodes().await;
        let runtime = local.transport().await.unwrap();
        let invite = remote.create_invitation().await.unwrap();
        let session = local.begin_pairing(&invite.text).await.unwrap();
        let peer = runtime.endpoint.id();
        assert!(remote.peer_history(peer).await.unwrap().addrs.is_empty());
        assert!(remote.pairing_route(&session.id).await.unwrap().is_some());
        remote.cancel_pairing(&session.id).await.unwrap();
        assert!(remote.pairing_route(&session.id).await.unwrap().is_none());
        runtime.synchronize(&local).await;
        assert_eq!(
            local.pairing(&session.id).await.unwrap().state,
            crate::PairingState::Cancelled
        );

        let invite = remote.create_invitation().await.unwrap();
        let session = local.begin_pairing(&invite.text).await.unwrap();
        local.confirm_pairing(&session.id).await.unwrap();
        remote.confirm_pairing(&session.id).await.unwrap();
        runtime.synchronize(&local).await;
        remote.transport().await.unwrap().synchronize(&remote).await;
        assert_eq!(local.devices().await.unwrap().len(), 1);
        let peer = remote.transport().await.unwrap().endpoint.id();
        assert!(
            local
                .peer_history(peer)
                .await
                .unwrap()
                .ip_addrs()
                .next()
                .is_some()
        );
        assert!(local.pairing_route(&session.id).await.unwrap().is_none());
        local.delete_device(&remote.device_id()).await.unwrap();
        assert!(local.peer_history(peer).await.unwrap().addrs.is_empty());
        assert!(
            local
                .pairings(crate::node::PairingScope::Pending)
                .await
                .unwrap()
                .is_empty()
        );
        local.stop_runtime().await.unwrap();
        remote.stop_runtime().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires a multicast-capable LAN interface"]
    async fn nearby_crossed_requests_and_unicast_only_invitation() {
        let (_dir, a, b) = private_nodes().await;
        for node in [&a, &b] {
            node.open_pairing_window().await.unwrap();
        }
        let nearby = |node: Node, other: String| async move {
            loop {
                let window = node.pairing_window().await.unwrap();
                assert_eq!(
                    window.lan.status,
                    crate::LanDiscoveryStatus::Active,
                    "{:?}",
                    window.lan
                );
                if window.nearby.iter().any(|p| p.peer_id == other) {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        };
        let (a_id, b_id) = (a.device_id(), b.device_id());
        timeout(Duration::from_secs(10), async {
            tokio::join!(
                nearby(a.clone(), b_id.clone()),
                nearby(b.clone(), a_id.clone())
            );
        })
        .await
        .expect("both devices announced an open window");
        let (first, second) = tokio::join!(a.pair_nearby(&b_id), b.pair_nearby(&a_id));
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(first.id, second.id);
        assert_eq!(first.code, second.code);
        assert_eq!(
            first.peer_name.as_deref(),
            Some(b.settings().await.unwrap().node_name.as_str())
        );
        assert_eq!(a.pair_nearby(&b_id).await.unwrap().id, first.id);
        for node in [&a, &b] {
            let window = node.pairing_window().await.unwrap();
            assert_eq!(window.pairing_id.as_deref(), Some(first.id.as_str()));
            assert!(window.expires_at.is_none());
            assert!(node.devices().await.unwrap().is_empty());
            node.cancel_pairing(&first.id).await.unwrap();
            node.stop_runtime().await.unwrap();
            node.update_settings(UpdateSettings {
                lan_discovery: Some(false),
                ..Default::default()
            })
            .await
            .unwrap();
            node.start_runtime().await.unwrap();
        }
        let window = a.open_pairing_window().await.unwrap();
        assert!(window.expires_at.is_some());
        assert_eq!(window.lan.status, crate::LanDiscoveryStatus::Disabled);
        assert_eq!(
            b.pair_nearby(&a_id).await.unwrap_err().code,
            "LAN_UNAVAILABLE"
        );
        let invite = a.create_invitation_for(true).await.unwrap();
        let address = crate::node::decode_invitation(&invite.text)
            .unwrap()
            .endpoint;
        assert!(address.relay_urls().next().is_none());
        assert!(address.ip_addrs().next().is_some());
        let pairing = b.begin_pairing(&invite.text).await.unwrap();
        assert_eq!(a.pairing(&pairing.id).await.unwrap().code, pairing.code);
        a.stop_runtime().await.unwrap();
        b.stop_runtime().await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_callers_share_one_peer_connection() {
        let (_dir, local, remote) = private_nodes().await;
        let address = remote
            .transport()
            .await
            .unwrap()
            .invitation_endpoint()
            .await
            .unwrap();
        let id = remote.device_id();
        let runtime = local.transport().await.unwrap();
        runtime.endpoint.address_lookup().unwrap().add(
            iroh::address_lookup::MemoryLookup::from_endpoint_info([address]),
        );
        let results =
            futures_util::future::join_all((0..16).map(|_| runtime.connection(&local, &id))).await;
        let ids = results
            .into_iter()
            .map(|result| result.unwrap().stable_id())
            .collect::<HashSet<_>>();
        assert_eq!(ids.len(), 1, "callers must reuse one completed dial");
        local.stop_runtime().await.unwrap();
        remote.stop_runtime().await.unwrap();
    }
}
