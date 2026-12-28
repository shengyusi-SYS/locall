//! Runtime observations and per-peer work coalescing. QUIC owns transport liveness.

mod directory;

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use backon::{BackoffBuilder, ExponentialBackoff, ExponentialBuilder};
use iroh::endpoint::{Connection, PathId};
use tokio::{
    sync::{Mutex, Notify, Semaphore},
    time::Instant,
};

use crate::{CoreError, DeviceLabel, LinkEnd, PeerConnection, PeerConnectionState, model::now_ms};

use super::{
    TransportRuntime,
    links::{History, Reading},
    tcp::{TcpPeer, TcpSubscription},
};

pub(super) const DIRECTORY_INTERVAL: Duration = Duration::from_secs(30);
pub(super) const IDLE_LEASE: Duration = Duration::from_secs(120);

pub(super) fn is_network_error(error: &CoreError) -> bool {
    matches!(error.code.as_str(), "CONNECT_TIMEOUT" | "PEER_UNAVAILABLE")
}

pub(super) fn backoff() -> ExponentialBackoff {
    ExponentialBuilder::default()
        .with_min_delay(Duration::from_secs(1))
        .with_max_delay(Duration::from_secs(30))
        .with_jitter()
        .without_max_times()
        .build()
}

pub(super) struct Peers {
    network: crate::network::Network,
    items: Mutex<HashMap<String, Arc<Peer>>>,
    directory_slots: Semaphore,
    pub wake: Notify,
}

pub(super) struct Peer {
    pub network: crate::network::Network,
    pub dial: Mutex<()>,
    pub pairing: Mutex<()>,
    refresh: Arc<Mutex<DirectoryRefresh>>,
    pub tcp: Arc<TcpPeer>,
    state: Mutex<Observation>,
}

/// Only callers already waiting for this refresh can reuse its result.
type DirectoryRefresh = Option<(Instant, crate::Result<()>)>;

struct Observation {
    connections: Vec<Connection>,
    history: History,
    idle_released_at: Option<i64>,
    directory_attempt: Option<crate::DirectoryAttempt>,
    last_seen_at: Option<i64>,
    last_error: Option<CoreError>,
    activity: Instant,
    directory_ready: bool,
    next_refresh: Option<Instant>,
    retry: ExponentialBackoff,
}

impl Peer {
    fn new(network: crate::network::Network) -> Self {
        Self {
            network,
            dial: Mutex::new(()),
            pairing: Mutex::new(()),
            refresh: Arc::default(),
            tcp: Arc::default(),
            state: Mutex::new(Observation {
                connections: vec![],
                history: History::default(),
                idle_released_at: None,
                directory_attempt: None,
                last_seen_at: None,
                last_error: None,
                activity: Instant::now(),
                directory_ready: false,
                next_refresh: Some(Instant::now()),
                retry: backoff(),
            }),
        }
    }
}

impl Observation {
    fn current(&self) -> Option<&Connection> {
        self.connections
            .iter()
            .rev()
            .find(|c| c.close_reason().is_none())
    }

    fn connected(&self) -> bool {
        self.current().is_some() && !self.last_error.as_ref().is_some_and(is_network_error)
    }

    fn observe(&mut self, peer: &Peer, ended: Option<LinkEnd>) {
        let reading = self.current().and_then(|conn| Reading::control(conn, peer));
        self.history.record(
            now_ms(),
            reading,
            self.last_error.as_ref().map(|e| e.code.clone()),
            ended,
        );
    }
}

impl TransportRuntime {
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
}

impl Peers {
    pub(super) fn new(network: crate::network::Network) -> Self {
        Self {
            network,
            items: Mutex::default(),
            directory_slots: Semaphore::new(8),
            wake: Notify::new(),
        }
    }

    pub(super) async fn history(&self, id: &str) -> crate::LinkHistory {
        let peer = self.items.lock().await.get(id).cloned();
        match peer {
            Some(peer) => {
                let state = peer.state.lock().await;
                let mut history = state.history.snapshot();
                if let Some(connection) = state.current() {
                    history.open_paths = super::links::open_paths(
                        connection,
                        |addr| peer.tcp.socket_addrs(addr),
                        |p, _| Some((p.is_selected(), false, None)),
                    );
                }
                peer.tcp.describe(&mut history);
                history
            }
            None => History::default().snapshot(),
        }
    }

    pub(super) async fn tcp_state(&self, id: &str, now: i64) -> crate::TcpCarrierState {
        self.items
            .lock()
            .await
            .get(id)
            .map(|peer| peer.tcp.state(now))
            .unwrap_or_default()
    }

    pub async fn get(&self, id: &str) -> Arc<Peer> {
        self.items
            .lock()
            .await
            .entry(id.to_owned())
            .or_insert_with(|| Arc::new(Peer::new(self.network.clone())))
            .clone()
    }

    pub(super) async fn retain_carriers(&self) -> Vec<TcpSubscription> {
        self.items
            .lock()
            .await
            .values()
            .filter(|peer| peer.tcp.active())
            .map(|peer| peer.tcp.retain())
            .collect()
    }

    pub async fn reset_delays(&self, network_changed: bool) {
        let peers = self
            .items
            .lock()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for peer in peers {
            if network_changed {
                peer.tcp.invalidate();
            }
            let mut state = peer.state.lock().await;
            if state.next_refresh.is_some() {
                state.next_refresh = Some(Instant::now());
            }
            state.retry = backoff();
        }
        self.wake.notify_one();
    }

    pub(super) async fn discovered(&self, id: &str) {
        let peer = self.items.lock().await.get(id).cloned();
        if let Some(peer) = peer {
            let mut state = peer.state.lock().await;
            if state.current().is_none() && state.next_refresh.is_some() {
                state.next_refresh = Some(Instant::now());
                state.retry = backoff();
                self.wake.notify_one();
            }
        }
    }

    // A directory notification must not create peers or dial former recipients.
    async fn connected_peers(&self, peer: Option<&str>) -> Vec<Connection> {
        let candidates: Vec<_> = {
            let items = self.items.lock().await;
            match peer {
                Some(id) => items.get(id).cloned().into_iter().collect(),
                None => items.values().cloned().collect(),
            }
        };
        let mut result = Vec::new();
        for peer in candidates {
            if let Some(connection) = peer.state.lock().await.current().cloned() {
                result.push(connection);
            }
        }
        result
    }

    async fn snapshot(&self) -> Vec<(String, Arc<Peer>)> {
        self.items
            .lock()
            .await
            .iter()
            .map(|(id, peer)| (id.clone(), peer.clone()))
            .collect()
    }

    pub async fn available(&self) -> HashSet<String> {
        let mut result = HashSet::new();
        for (id, peer) in self.snapshot().await {
            let state = peer.state.lock().await;
            if state.directory_ready && state.connected() {
                result.insert(id);
            }
        }
        result
    }

    async fn expire_idle(&self, protected: &HashSet<String>, known: &HashSet<String>) {
        for (id, peer) in self.snapshot().await {
            let mut state = peer.state.lock().await;
            if !protected.contains(&id) && state.activity.elapsed() >= IDLE_LEASE {
                if state.current().is_some() {
                    state.idle_released_at = Some(now_ms());
                }
                for connection in &state.connections {
                    connection.close(0u32.into(), b"idle");
                }
                if !known.contains(&id) {
                    self.items.lock().await.remove(&id);
                }
            }
            if known.contains(&id) {
                let idle = state.idle_released_at.is_some().then_some(LinkEnd::Idle);
                state.observe(&peer, idle);
            }
        }
    }
}

impl Peer {
    pub async fn connection(&self) -> Option<Connection> {
        let mut state = self.state.lock().await;
        let connection = state.current().cloned();
        if connection.is_some() {
            state.activity = Instant::now();
        }
        connection
    }

    pub async fn register(&self, connection: Connection) -> bool {
        let mut state = self.state.lock().await;
        if state
            .connections
            .iter()
            .any(|c| c.stable_id() == connection.stable_id())
        {
            return false;
        }
        state.idle_released_at = None;
        state.connections.push(connection);
        state.activity = Instant::now();
        true
    }

    pub async fn path_changed(&self, connection: &Connection, loss: Option<(PathId, LinkEnd)>) {
        let mut state = self.state.lock().await;
        if state
            .current()
            .is_some_and(|c| c.stable_id() == connection.stable_id())
        {
            let ended = loss
                .filter(|(id, _)| state.history.selected(connection, *id))
                .map(|(_, end)| end);
            state.observe(self, ended);
        }
    }

    pub async fn closed(&self, connection: &Connection) {
        let mut state = self.state.lock().await;
        state
            .connections
            .retain(|c| c.stable_id() != connection.stable_id());
        if state.connections.is_empty() {
            let ended = if state.idle_released_at.is_some() {
                Some(LinkEnd::Idle)
            } else {
                connection.close_reason().map(super::links::connection_end)
            };
            if ended == Some(LinkEnd::Idle) {
                state.idle_released_at = Some(now_ms());
            }
            state.observe(self, ended);
            state.directory_ready = false;
            if state.next_refresh.is_some() {
                state.next_refresh = Some(Instant::now());
            }
        }
    }

    pub async fn responded(&self) {
        let mut state = self.state.lock().await;
        state.last_seen_at = Some(now_ms());
        if state.last_error.as_ref().is_some_and(is_network_error) {
            state.last_error = None;
            state.observe(self, None);
        }
        state.activity = Instant::now();
    }

    pub async fn failed(&self, error: &CoreError) {
        let mut state = self.state.lock().await;
        state.idle_released_at = None;
        state.last_error = Some(error.clone());
        state.observe(self, None);
    }

    pub(super) async fn invalidate_directory(&self) {
        let mut refresh = self.refresh.lock().await;
        *refresh = None;
        self.state.lock().await.next_refresh = Some(Instant::now());
    }

    async fn refresh_due(&self) -> bool {
        self.state
            .lock()
            .await
            .next_refresh
            .is_some_and(|next| next <= Instant::now())
    }

    async fn refreshed(&self, error: Option<&CoreError>, elapsed: Duration) {
        let mut state = self.state.lock().await;
        state.directory_ready = error.is_none();
        state.idle_released_at = None;
        let failures = state
            .directory_attempt
            .as_ref()
            .map_or(0, |a| a.consecutive_failures);
        state.directory_attempt = Some(crate::DirectoryAttempt {
            at: now_ms(),
            duration_ms: elapsed.as_secs_f64() * 1000.0,
            consecutive_failures: if error.is_some() {
                failures.saturating_add(1)
            } else {
                0
            },
            retry_in_ms: None,
        });
        if let Some(error) = error {
            state.last_error = Some(error.clone());
            state.next_refresh = if is_network_error(error) {
                Some(Instant::now() + state.retry.next().expect("unlimited backoff"))
            } else {
                None
            };
        } else {
            state.last_error = None;
            state.retry = backoff();
            state.next_refresh = Some(Instant::now() + DIRECTORY_INTERVAL);
        }
        state.observe(self, None);
    }

    async fn view(&self, id: String, wanted: bool) -> PeerConnection {
        let state = self.state.lock().await;
        let connection = state.current();
        let failed = state.last_error.as_ref().is_some_and(is_network_error);
        let dialing = self.dial.try_lock().is_err();
        let status = if connection.is_some() {
            if failed {
                PeerConnectionState::Degraded
            } else {
                PeerConnectionState::Connected
            }
        } else if dialing && state.last_seen_at.is_none() {
            PeerConnectionState::Connecting
        } else if dialing || (wanted && (state.last_seen_at.is_some() || failed)) {
            PeerConnectionState::Reconnecting
        } else {
            PeerConnectionState::Disconnected
        };
        let mut directory_attempt = state.directory_attempt.clone();
        if wanted
            && let Some(attempt) = &mut directory_attempt
            && attempt.consecutive_failures > 0
        {
            attempt.retry_in_ms = state
                .next_refresh
                .map(|at| at.saturating_duration_since(Instant::now()).as_millis() as u64);
        }
        let reading = connection.and_then(|conn| Reading::control(conn, self));
        PeerConnection {
            local_egress: reading.as_ref().and_then(|r| r.local_egress.clone()),
            directory_attempt,
            idle_released_at: state.idle_released_at,
            control: reading.map(|r| r.route),
            peer_id: id,
            state: status,
            directory_ready: state.directory_ready,
            last_seen_at: state.last_seen_at,
            last_error: state.last_error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn directory_failures_are_counted_once_per_attempt_and_only_wanted_peers_retry() {
        let peer = Peer::new(
            crate::network::Network::new(&crate::Settings::default())
                .await
                .unwrap(),
        );
        let error = CoreError::new("CONNECT_TIMEOUT", "Timeout");
        peer.failed(&error).await;
        peer.refreshed(Some(&error), Duration::from_secs(10)).await;
        peer.refreshed(Some(&error), Duration::from_millis(300))
            .await;
        let wanted = peer
            .view("paired".into(), true)
            .await
            .directory_attempt
            .unwrap();
        assert_eq!(wanted.consecutive_failures, 2);
        assert_eq!(wanted.duration_ms, 300.0);
        assert!(wanted.retry_in_ms.is_some());
        let passive = peer
            .view("paired".into(), false)
            .await
            .directory_attempt
            .unwrap();
        assert_eq!(passive.retry_in_ms, None);
        peer.refreshed(None, Duration::from_millis(12)).await;
        let recovered = peer.view("paired".into(), true).await;
        assert!(recovered.directory_ready);
        let attempt = recovered.directory_attempt.unwrap();
        assert_eq!(attempt.consecutive_failures, 0);
        assert_eq!(attempt.retry_in_ms, None);
    }
}
