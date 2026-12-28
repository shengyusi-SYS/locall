mod ports;
mod relay;

use std::sync::Arc;

use crate::{
    LinkEnd, LocalEgress, PathDecisionReason, PathPreference, PathProbe, PathStrategy, PathTarget,
    SendProfile, ServiceRouting, network::Network,
};
use futures_util::StreamExt;
use iroh::{
    Endpoint, RelayUrl, TransportAddr, Watcher,
    endpoint::{Path, PathId, Side},
};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, timeout},
};

use super::super::{
    carrier::Carrier,
    infrastructure::Infrastructure,
    links::{Candidate, DirectPath, open_paths, path_changes},
    peers::backoff,
    tcp::{PREPARE_WAIT, TcpSubscription},
    tcp_link_unavailable,
    tracker::Tracker,
};
use super::{CONNECT_WAIT, ConnectionPath, CoreError, LinkMode, Result, Session, peer_error};

enum RouteUpdate<'a> {
    Refresh,
    Require(&'a str),
    Retired(PathId, LinkEnd),
}

#[derive(Clone, PartialEq)]
pub(super) struct Route {
    pub(super) id: PathId,
    /// The selected route is first. Additional ports only carry ordered streams.
    pub(super) members: Arc<[PathId]>,
    /// A surviving member can carry traffic, but cannot parent another port.
    pub(super) needs_ports: bool,
    pub(super) path: ConnectionPath,
    pub(super) sender: SendProfile,
    pub(super) reason: PathDecisionReason,
    pub(super) exit: LocalEgress,
}

impl Route {
    pub(super) fn primary(&self) -> noq::StreamAffinity {
        noq::StreamAffinity::Sticky(self.id)
    }

    pub(super) fn affinity(&self) -> noq::StreamAffinity {
        if self.members.len() == 1 {
            self.primary()
        } else {
            noq::StreamAffinity::Paths(self.members.clone())
        }
    }

    pub(super) fn same_primary(&self, other: &Self) -> bool {
        self.id == other.id && self.same_exit(&other.exit)
    }

    fn same_exit(&self, exit: &LocalEgress) -> bool {
        self.exit.identity() == exit.identity()
    }
}

pub(super) struct Routing {
    pub(super) id: String,
    pub(super) tcp_plan: bool,
    pub(super) changes: Mutex<Option<u64>>,
    pub(super) state: watch::Sender<Decision>,
    network: Network,
    carrier: Carrier,
    endpoint: Endpoint,
}

#[derive(Clone, Default)]
pub(super) struct Decision {
    pub(super) trials: Vec<PathId>,
    preference: PathPreference,
    probes: Option<Probes>,
    pub(super) tcp: Vec<PathId>,
    /// Validated (primary, member) IDs belong only to this service connection.
    joined: Vec<(PathId, PathId)>,
    pub(super) port_retry: Option<Instant>,
    disconnected: Vec<RelayUrl>,
    relay_open: bool,
    seek_tcp: bool,
}

// A request has no path ID until validation finishes. Only live IDs remain
// protected afterwards, so a later recovery can still follow the preference.
#[derive(Clone)]
struct Probes {
    base: PathId,
    pending: Vec<(ConnectionPath, Instant)>,
    paths: Vec<PathId>,
}

impl PathPreference {
    // A pin without a live path ID still allows automatic fallback.
    pub(super) fn manual_id(&self) -> Option<&str> {
        self.temporary.as_deref().or(self.pinned_id.as_deref())
    }
}

struct Selection {
    primary: Option<(PathId, ConnectionPath)>,
    direct: Vec<PathId>,
}

impl Decision {
    fn preserve(&mut self, base: PathId, kind: ConnectionPath) {
        let probes = self.probes.get_or_insert_with(|| Probes {
            base,
            pending: Vec::new(),
            paths: Vec::new(),
        });
        probes.pending.retain(|&(path, _)| path != kind);
        let budget = if kind == ConnectionPath::Tcp {
            for &id in &self.tcp {
                if id != base && !probes.paths.contains(&id) {
                    probes.paths.push(id);
                }
            }
            PREPARE_WAIT
        } else {
            CONNECT_WAIT
        };
        probes.pending.push((kind, Instant::now() + budget));
    }

    fn reason(&self, mode: LinkMode, selected: ConnectionPath) -> PathDecisionReason {
        use PathDecisionReason as Reason;
        let pref = &self.preference;
        if pref.temporary.is_some() {
            Reason::Temporary
        } else if pref.pinned_id.is_some() {
            Reason::Pinned
        } else if mode != LinkMode::Auto {
            Reason::Required
        } else if let Some(choice) = &pref.adaptive {
            choice.reason
        } else if self.is_fallback(mode, selected) {
            Reason::Fallback
        } else if selected == ConnectionPath::Relay {
            Reason::Relay
        } else {
            Reason::Direct
        }
    }

    fn is_fallback(&self, mode: LinkMode, selected: ConnectionPath) -> bool {
        let pref = &self.preference;
        if pref.temporary.is_some() {
            return false;
        }
        if pref.pinned.is_some() {
            return pref.pinned_id.is_none();
        }
        mode == LinkMode::Auto && pref.strategy.tier(selected) > 0
    }

    fn available(&self, id: PathId, path: &Candidate) -> bool {
        if self.is_member(id) {
            return false;
        }
        match path {
            Candidate::Udp(_) => true,
            Candidate::UdpPort(..) => self.trials.contains(&id),
            Candidate::Tcp(_) => self.tcp.contains(&id),
            Candidate::Relay(url) => !self.disconnected.contains(url),
        }
    }

    pub(super) fn needs_tcp(&self, mode: LinkMode) -> bool {
        mode.allows(ConnectionPath::Tcp)
            && (self.missing_tcp_pin().is_some()
                || (self.tcp.is_empty() && (mode == LinkMode::Tcp || self.wants_tcp())))
    }

    pub(super) fn missing_tcp_pin(&self) -> Option<bool> {
        let pin = self.preference.pinned.as_ref()?;
        (pin.path == ConnectionPath::Tcp && self.preference.manual_id().is_none())
            .then_some(pin.ip_version?)
            .map(|v| v == 6)
    }

    fn wants_tcp(&self) -> bool {
        self.seek_tcp
            || (self.preference.strategy == PathStrategy::Tcp
                && self.preference.manual_id().is_none())
            || self
                .preference
                .pinned
                .as_ref()
                .is_some_and(|p| p.path == ConnectionPath::Tcp)
    }

    // Rank only paths the provider permits. A short-lived override expires on
    // path loss, while a pin follows its target onto a new QUIC path ID.
    fn select(&mut self, mode: LinkMode, paths: &[(PathId, Candidate)]) -> Selection {
        let pref = &self.preference;
        let mut direct = Vec::new();
        self.relay_open = false;
        let mut udp_open = false;
        let mut base = None;
        let mut probed = Vec::new();
        if let Some(probes) = &mut self.probes {
            let now = Instant::now();
            probes.pending.retain(|&(_, until)| until > now);
        }
        let mut adaptive = None;
        let mut temporary = None;
        let mut pinned = None;
        let mut automatic = None;
        for &(id, ref path) in paths {
            let kind = path.kind();
            if !mode.allows(kind) || !self.available(id, path) {
                continue;
            }
            if kind == ConnectionPath::Relay {
                self.relay_open = true;
            } else {
                direct.push(id);
                udp_open |= kind == ConnectionPath::Direct;
            }
            let candidate = (id, kind);
            if let Some(probes) = &mut self.probes {
                if probes.base == id {
                    base = Some(candidate);
                } else if probes.paths.contains(&id) {
                    probed.push(id);
                } else if let Some(i) = probes.pending.iter().position(|&(path, _)| path == kind) {
                    probes.pending.swap_remove(i);
                    probed.push(id);
                }
            }
            let matches = |v: &String| *v == id.to_string();
            if pref
                .adaptive
                .as_ref()
                .is_some_and(|choice| matches(&choice.id))
            {
                adaptive = Some(candidate);
            }
            if pref.temporary.as_ref().is_some_and(matches) {
                temporary = Some(candidate);
            }
            if let Some(pin) = &pref.pinned {
                let exact = pref.pinned_id.as_ref().is_some_and(matches);
                if exact
                    || path.target() == *pin
                    || (kind == ConnectionPath::Tcp && pin.path == kind && pin.ip_version.is_none())
                {
                    let rank = (!exact, id);
                    if pinned.is_none_or(|(best, _)| rank < best) {
                        pinned = Some((rank, candidate));
                    }
                }
            }
            // Both peers see the same QUIC path IDs. The endpoint's own
            // selected path is local and can change when a trial port opens.
            let rank = (pref.strategy.priority(kind), id);
            if automatic.is_none_or(|(best, _)| rank < best) {
                automatic = Some((rank, candidate));
            }
        }
        if temporary.is_none() {
            self.preference.temporary = None;
        }
        self.preference.pinned_id = pinned.map(|(_, (id, _))| id.to_string());
        let manual = temporary.or_else(|| pinned.map(|(_, route)| route));
        let default = automatic.map(|(_, route)| route);
        if manual.is_some()
            || adaptive.zip(default).is_some_and(|((_, path), (_, best))| {
                !self.preference.strategy.consider(best, path)
            })
        {
            adaptive = None;
        }
        if adaptive.is_none() {
            self.preference.adaptive = None;
        }
        self.seek_tcp = !udp_open
            && manual.is_none()
            && (!self.relay_open || self.preference.strategy != PathStrategy::Relay);
        let choice = manual.or(adaptive).or(default);
        if let Some(probes) = &mut self.probes {
            probes.paths = probed;
            if manual.is_none()
                && base.is_some()
                && choice.is_some_and(|(id, _)| probes.paths.contains(&id))
            {
                return Selection {
                    primary: base,
                    direct,
                };
            }
            if base.is_none()
                || choice != base
                || (probes.paths.is_empty() && probes.pending.is_empty())
            {
                self.probes = None;
            }
        }
        Selection {
            primary: choice,
            direct,
        }
    }
}

impl Routing {
    pub(super) fn new(
        preference: PathPreference,
        tcp_plan: bool,
        runtime: &super::TransportRuntime,
    ) -> Self {
        Self {
            tcp_plan,
            network: runtime.network.clone(),
            carrier: runtime.carrier.clone(),
            endpoint: runtime.endpoint.clone(),
            id: format!("{:012x}", rand::random::<u64>() >> 16),
            changes: Mutex::new(None),
            state: watch::Sender::new(Decision {
                preference,
                ..Default::default()
            }),
        }
    }

    pub(super) fn preference(&self) -> PathPreference {
        self.state.borrow().preference.clone()
    }
}

pub(super) struct SessionPaths {
    pub(super) routing: ServiceRouting,
    pub(super) open_paths: Vec<crate::OpenPath>,
    pub(super) local_egress: Option<LocalEgress>,
}

pub(super) struct SelectablePath {
    pub(super) id: PathId,
    pub(super) target: PathTarget,
    pub(super) selected: bool,
}

impl Session {
    pub(super) fn candidate(&self, path: &Path<'_>) -> Option<Candidate> {
        Candidate::resolve(path, |addr| self.routing.carrier.socket_addrs(addr))
    }

    fn selectable(&self, state: &Decision, path: &Path<'_>) -> Option<Candidate> {
        let candidate = self.candidate(path)?;
        let kind = candidate.kind();
        (self.link.mode.allows(kind) && state.available(path.id(), &candidate)).then_some(candidate)
    }

    pub(super) fn selectable_paths(&self) -> Vec<SelectablePath> {
        let state = self.routing.state.borrow();
        let primary = self.path.borrow().as_ref().map(|r| r.id);
        self.connection
            .paths()
            .iter()
            .filter_map(|path| {
                let candidate = self.selectable(&state, &path)?;
                Some(SelectablePath {
                    id: path.id(),
                    target: candidate.target(),
                    selected: Some(path.id()) == primary,
                })
            })
            .collect()
    }

    pub(super) fn preserve_route(&self, probe: ConnectionPath) {
        self.routing.state.send_modify(|state| {
            if let Some(route) = self.path.borrow().as_ref() {
                state.preserve(route.id, probe);
            }
        });
    }

    // Keep the route stable while reading its delivery counters and revision.
    pub(super) fn with_automatic_route<T>(
        &self,
        read: impl FnOnce(&PathPreference, &Route) -> T,
    ) -> Option<T> {
        let state = self.routing.state.borrow();
        if self.link.mode != LinkMode::Auto || state.preference.manual_id().is_some() {
            return None;
        }
        Some(read(&state.preference, self.path.borrow().as_ref()?))
    }

    pub(super) fn automatic_route(&self) -> Option<(PathPreference, Route)> {
        self.with_automatic_route(|preference, route| (preference.clone(), route.clone()))
    }

    pub(super) fn latency_path(
        &self,
        preference: &PathPreference,
        include_probes: bool,
    ) -> Option<PathId> {
        if self.link.mode != LinkMode::Auto
            || preference.strategy != PathStrategy::Latency
            || preference.manual_id().is_some()
        {
            return None;
        }
        let state = self.routing.state.borrow();
        let paths = self.connection.paths();
        preference.strategy.lowest_latency(
            paths
                .iter()
                .filter(|p| {
                    include_probes
                        || !state
                            .probes
                            .as_ref()
                            .is_some_and(|probes| probes.paths.contains(&p.id()))
                })
                .filter_map(|p| {
                    Some((
                        p.id(),
                        self.selectable(&state, &p)?.kind(),
                        p.rtt().as_secs_f64() * 1000.,
                    ))
                }),
            self.path.borrow().as_ref().map(|r| r.id),
        )
    }

    pub(super) fn best_probe(
        &self,
        strategy: PathStrategy,
        probes: &[PathProbe],
    ) -> Option<PathId> {
        let current = self.path.borrow().as_ref()?.id;
        let samples = probes.iter().filter_map(|probe| {
            let (id, target) = self.eligible(&probe.path_id).ok()?;
            Some((id, target.path, probe.rtt_ms?))
        });
        strategy
            .lowest_latency(samples, Some(current))
            .filter(|id| *id != current)
    }

    pub(super) fn has_path(&self, kind: ConnectionPath) -> bool {
        let state = self.routing.state.borrow();
        self.connection.paths().iter().any(|p| {
            self.selectable(&state, &p)
                .is_some_and(|c| c.kind() == kind)
        })
    }

    pub(super) fn direct_paths(&self, routes: &mut Vec<(DirectPath, bool)>) {
        let state = self.routing.state.borrow();
        let primary = self.path.borrow().as_ref().map(|r| r.id);
        routes.extend(self.connection.paths().iter().filter_map(|path| {
            let direct = self.selectable(&state, &path)?.direct()?;
            Some((direct, Some(path.id()) == primary))
        }));
    }

    pub(super) fn routes(&self) -> SessionPaths {
        let state = self.routing.state.borrow();
        let selected = self.path.borrow();
        let paths = open_paths(
            &self.connection,
            |addr| self.routing.carrier.socket_addrs(addr),
            |path, candidate| {
                let active = selected.as_ref().is_some_and(|r| r.id == path.id());
                let available = state.available(path.id(), candidate);
                if !active && !available {
                    return None;
                }
                let client_port = match candidate {
                    Candidate::Udp(path) if self.connection.side() == Side::Server => {
                        Some(path.peer.port())
                    }
                    Candidate::Udp(path) => self
                        .routing
                        .endpoint
                        .bound_sockets()
                        .into_iter()
                        .find(|a| a.is_ipv4() == path.peer.is_ipv4())
                        .map(|addr| addr.port()),
                    Candidate::UdpPort(_, port) => Some(*port),
                    Candidate::Tcp(_) | Candidate::Relay(_) => None,
                };
                Some((
                    active,
                    available && self.link.mode.allows(candidate.kind()),
                    client_port,
                ))
            },
        );
        SessionPaths {
            routing: ServiceRouting {
                session: self.routing.id.clone(),
                parallel: self.link.parallel,
                port_retry_in_ms: state
                    .port_retry
                    .and_then(|at| at.checked_duration_since(Instant::now()))
                    .map(|d| d.as_millis() as u64),
                ports: selected
                    .as_ref()
                    .map(|route| self.ports(route))
                    .unwrap_or_default(),
                mode: self.link.mode,
                preference: state.preference.clone(),
                fallback: selected
                    .as_ref()
                    .is_some_and(|r| state.is_fallback(self.link.mode, r.path)),
                decision_reason: selected.as_ref().map(|r| r.reason),
            },
            open_paths: paths,
            local_egress: selected.as_ref().map(|route| route.exit.clone()),
        }
    }

    pub(super) fn unavailable(&self) -> CoreError {
        match self.link.mode {
            LinkMode::Udp => CoreError::new(
                "UDP_LINK_UNAVAILABLE",
                "Cannot establish a direct UDP connection",
            ),
            LinkMode::Tcp => tcp_link_unavailable(),
            LinkMode::Relay => relay::unavailable(),
            LinkMode::Auto => peer_error("no service path"),
        }
    }

    pub(super) async fn ready_path(&self) -> Result<Route> {
        let mut paths = self.path.subscribe();
        tokio::select! {
            _ = self.connection.closed() => Err(peer_error("service connection closed")),
            result = timeout(CONNECT_WAIT, paths.wait_for(Option::is_some)) => match result {
                Ok(Ok(route)) => route.clone().ok_or_else(|| self.unavailable()),
                _ => Err(self.unavailable()),
            },
        }
    }

    pub(super) fn eligible(&self, path_id: &str) -> Result<(PathId, PathTarget)> {
        let state = self.routing.state.borrow();
        let paths = self.connection.paths();
        let path = paths
            .iter()
            .find(|p| p.id().to_string() == path_id)
            .ok_or_else(super::routing::unavailable)?;
        let candidate = self
            .candidate(&path)
            .ok_or_else(super::routing::unavailable)?;
        if !self.link.mode.allows(candidate.kind()) {
            return Err(super::routing::excluded());
        }
        if !state.available(path.id(), &candidate) {
            return Err(super::routing::unavailable());
        }
        Ok((path.id(), candidate.target()))
    }

    // A new pin or preferred relay may have become available on this end
    // during a probe. Do not acknowledge an ID that our policy would replace.
    pub(super) fn apply_selected(
        &self,
        preference: PathPreference,
        tracker: &Tracker,
        revision: Option<u64>,
    ) -> Result<()> {
        let required = preference
            .manual_id()
            .or_else(|| {
                preference
                    .adaptive
                    .as_ref()
                    .map(|choice| choice.id.as_str())
            })
            .map(str::to_owned);
        let applied = self.routing.state.send_if_modified(|state| {
            if revision.is_some_and(|r| self.quality.lock().unwrap().revision != r) {
                return false;
            }
            let mut proposal = Decision {
                probes: None,
                preference,
                ..state.clone()
            };
            let update = required
                .as_deref()
                .map_or(RouteUpdate::Refresh, RouteUpdate::Require);
            if !self.reselect(&mut proposal, tracker, update) {
                return false;
            }
            if let Some(choice) = &proposal.preference.adaptive {
                self.quality.lock().unwrap().selected(choice);
            }
            *state = proposal;
            true
        });
        applied
            .then_some(())
            .ok_or_else(super::routing::unavailable)
    }

    pub(super) fn refresh_route(&self, tracker: &Tracker) {
        self.routing.state.send_modify(|state| {
            self.reselect(state, tracker, RouteUpdate::Refresh);
        });
    }

    // The path watcher and both management clients share this one commit point.
    fn reselect(&self, state: &mut Decision, tracker: &Tracker, update: RouteUpdate<'_>) -> bool {
        let paths = self.connection.paths();
        state.trials.retain(|&id| paths.get(id).is_some());
        state.joined.retain(|&(_, id)| paths.get(id).is_some());
        let candidates: Vec<_> = paths
            .iter()
            .filter_map(|path| Some((path.id(), self.candidate(&path)?)))
            .collect();
        let candidate = |id| {
            candidates
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, path)| path)
        };
        let selection = state.select(self.link.mode, &candidates);
        let next = selection.primary.or_else(|| {
            // Keep a working additional socket usable while the primary recovers.
            state
                .joined
                .iter()
                .find_map(|&(_, id)| Some((id, candidate(id)?.kind())))
        });
        if let RouteUpdate::Require(id) = update
            && next.is_none_or(|(path, _)| path.to_string() != id)
        {
            return false;
        }
        let current = self.path.borrow().clone();
        let same_primary = current.as_ref().map(|r| (r.id, r.path)) == next;
        let route = if let Some((id, path)) = next {
            let Some(primary) = candidate(id) else {
                return false;
            };
            let unchanged = current
                .as_ref()
                .filter(|r| same_primary && r.members.iter().copied().eq(state.members(id)));
            let (members, sender) = if let Some(r) = unchanged {
                (r.members.clone(), r.sender)
            } else {
                let members: Arc<[_]> = state.members(id).collect();
                let Some(sender) = self.sender.activate(&self.connection, &members, path) else {
                    return false;
                };
                (members, sender)
            };
            Some(Route {
                id,
                path,
                reason: state.reason(self.link.mode, path),
                exit: primary.exit(&self.routing.network),
                sender,
                needs_ports: path != ConnectionPath::Relay
                    && !state.is_member(id)
                    && members.len() < self.link.parallel as usize,
                members,
            })
        } else {
            None
        };
        let checks = route
            .as_ref()
            .and_then(|r| r.failover_checks(state.relay_open, &selection.direct));
        if !same_primary {
            self.datagrams
                .set_path(&self.connection, route.as_ref().map(|r| r.id));
            if let Some(path) = route.as_ref().and_then(|r| paths.get(r.id)) {
                tracker.selected(path.remote_addr(), true);
            }
        }
        // A port joining or leaving changes stream affinity, not the service route.
        let pair = current.as_ref().zip(route.as_ref());
        let reset = !same_primary || pair.is_some_and(|(old, new)| !old.same_exit(&new.exit));
        let policy = pair.is_some_and(|(old, new)| old.reason != new.reason);
        let ports_changed = pair.is_some_and(|(old, new)| old.members != new.members);
        let changed = route != current;
        if changed {
            self.path.send_replace(route);
        }
        {
            let mut usage = self.usage.lock().unwrap();
            usage.failover_checks = checks;
            self.refresh_liveness(&mut usage);
        }
        if !changed {
            return true;
        }
        if reset {
            state.port_retry = None;
            self.quality
                .lock()
                .unwrap()
                .reset(next.is_some_and(|(_, kind)| kind == ConnectionPath::Tcp));
            self.activity.reset_counters();
        } else if policy {
            self.quality.lock().unwrap().pause();
        } else if ports_changed {
            self.quality.lock().unwrap().invalidate_delivery();
        }
        if reset || policy {
            let ended = match update {
                RouteUpdate::Retired(id, reason) if current.is_some_and(|r| r.id == id) => {
                    Some(reason)
                }
                _ => None,
            };
            self.activity.observe(Some(self), ended);
        }
        true
    }

    pub(super) async fn remember_paths(&self, node: &crate::Node) {
        let mut selected = self.path.subscribe();
        let mut previous = None;
        selected.mark_changed();
        while selected.changed().await.is_ok() {
            let Some(id) = selected.borrow_and_update().as_ref().map(|route| route.id) else {
                continue;
            };
            if previous == Some(id) || self.routing.state.borrow().is_member(id) {
                continue;
            }
            previous = Some(id);
            let remote = self
                .connection
                .paths()
                .get(id)
                .map(|p| p.remote_addr().clone());
            if let Some(TransportAddr::Ip(ip)) = remote
                && let Err(error) = node.remember_direct(self.connection.remote_id(), ip).await
            {
                tracing::debug!(%error, "Failed to save service address");
            }
        }
    }

    // One path decision per session, shared by forwarding, probes and status.
    pub(super) async fn watch_paths(
        &self,
        mut routes: Option<TcpSubscription>,
        infrastructure: &Infrastructure,
    ) {
        let mut events = self.connection.path_events();
        let mut paths = path_changes(&mut events);
        let mut homes = self.routing.endpoint.home_relay_status();
        let monitor = async {
            loop {
                let update = tokio::select! {
                    next = paths.next() => match next {
                        None => return,
                        Some(Some((id, reason))) => RouteUpdate::Retired(id, reason),
                        Some(None) => RouteUpdate::Refresh,
                    },
                    result = async { routes.as_mut().unwrap().changed().await }, if routes.is_some() => {
                        if result.is_err() { return; }
                        RouteUpdate::Refresh
                    }
                    next = homes.updated(), if self.link.mode.allows(ConnectionPath::Relay) => {
                        if next.is_err() { return; }
                        RouteUpdate::Refresh
                    },
                };
                self.routing.state.send_modify(|state| {
                    if let Some(routes) = &mut routes {
                        state.tcp = routes.track(&self.connection);
                    }
                    // A disconnected home is known to be down before QUIC retires its path.
                    state.disconnected = homes
                        .get()
                        .into_iter()
                        .filter(|r| !r.is_connected())
                        .map(|r| r.url().clone())
                        .collect();
                    state
                        .disconnected
                        .extend(self.connection.paths().iter().filter_map(
                            |p| match p.remote_addr() {
                                TransportAddr::Relay(url) if !infrastructure.permits_relay(url) => {
                                    Some(url.clone())
                                }
                                _ => None,
                            },
                        ));
                    self.reselect(state, &infrastructure.tracker, update);
                });
            }
        };
        let client = self.connection.side() == Side::Client;
        tokio::select! {
            _ = monitor => (),
            _ = self.restore_relay(infrastructure), if client && self.link.mode.allows(ConnectionPath::Relay) => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn udp(addr: &str) -> Candidate {
        Candidate::Udp(DirectPath {
            local: None,
            peer: addr.parse().unwrap(),
        })
    }

    #[test]
    fn relay_preference_falls_back_while_relay_only_waits() {
        let direct = (PathId::from(0u32), udp("[::1]:5000"));
        let relay = (
            PathId::from(1u32),
            Candidate::Relay("https://relay.example.com/".parse().unwrap()),
        );
        let mut decision = Decision::default();
        decision.preference.strategy = PathStrategy::Relay;
        let choose = |decision: &mut Decision, mode, paths: Vec<_>| {
            decision.select(mode, &paths).primary.map(|(_, path)| path)
        };
        assert_eq!(
            choose(&mut decision, LinkMode::Auto, vec![direct.clone()]),
            Some(ConnectionPath::Direct)
        );
        assert!(decision.needs_relay(LinkMode::Auto));
        assert!(decision.is_fallback(LinkMode::Auto, ConnectionPath::Direct));
        assert_eq!(
            choose(&mut decision, LinkMode::Auto, vec![direct.clone(), relay]),
            Some(ConnectionPath::Relay)
        );
        assert_eq!(choose(&mut decision, LinkMode::Relay, vec![direct]), None);
        assert!(decision.needs_relay(LinkMode::Relay));
    }

    #[test]
    fn tcp_preference_prepares_both_backups_and_preserves_manual_checks() {
        use ConnectionPath::{Direct, Relay};
        let udp = (PathId::ZERO, udp("[::1]:5000"));
        let relay = (
            PathId::from(1u32),
            Candidate::Relay("https://relay.example.com/".parse().unwrap()),
        );
        let mut decision = Decision::default();
        decision.preference.strategy = PathStrategy::Tcp;
        assert_eq!(
            decision
                .select(LinkMode::Auto, std::slice::from_ref(&udp))
                .primary,
            Some((udp.0, Direct))
        );
        assert!(decision.wants_tcp() && decision.needs_relay(LinkMode::Auto));
        decision.preserve(udp.0, Relay);
        let both = [udp.clone(), relay.clone()];
        assert_eq!(
            decision.select(LinkMode::Auto, &both).primary,
            Some((udp.0, Direct))
        );
        // A subsequent TCP check must not promote the just-probed relay.
        decision.preserve(udp.0, ConnectionPath::Tcp);
        assert_eq!(
            decision.select(LinkMode::Auto, &both).primary,
            Some((udp.0, Direct))
        );
        // A recovered relay gets a new ID and can take over normally.
        let recovered = PathId::from(2u32);
        assert_eq!(
            decision
                .select(LinkMode::Auto, &[udp.clone(), (recovered, relay.1.clone())])
                .primary,
            Some((recovered, Relay))
        );
        assert!(decision.probes.is_none());
        assert!(decision.wants_tcp() && decision.is_fallback(LinkMode::Auto, Relay));
        assert_eq!(decision.select(LinkMode::Tcp, &both).primary, None);
    }

    #[test]
    fn probing_keeps_the_business_path_until_it_is_lost() {
        let v4 = (PathId::from(2u32), udp("127.0.0.1:7000"));
        let v6 = (PathId::from(1u32), udp("[::1]:7000"));
        let mut decision = Decision::default();
        decision.preserve(v4.0, ConnectionPath::Direct);
        assert_eq!(
            decision
                .select(LinkMode::Auto, &[v4.clone(), v6.clone()])
                .primary
                .unwrap()
                .0,
            v4.0
        );
        assert_eq!(
            decision
                .select(LinkMode::Auto, std::slice::from_ref(&v6))
                .primary
                .unwrap()
                .0,
            v6.0
        );
        assert!(decision.probes.is_none());
        // A failed request must not block a later path of the same kind.
        decision.preserve(v4.0, ConnectionPath::Direct);
        decision.probes.as_mut().unwrap().pending[0].1 = Instant::now();
        assert_eq!(
            decision.select(LinkMode::Auto, &[v4, v6]).primary,
            Some((PathId::from(1u32), ConnectionPath::Direct))
        );
    }

    #[test]
    fn a_pin_returns_after_fallback_and_never_overrides_policy() {
        let v4 = udp("127.0.0.1:7000");
        let v6 = udp("[::1]:7001");
        let relay = Candidate::Relay("https://relay.example.com/".parse().unwrap());
        let mut decision = Decision::default();
        decision.preference.pinned = Some(v6.target());
        let direct = (PathId::from(0u32), v4);
        let backup = (PathId::from(1u32), relay);
        let original = (PathId::from(2u32), v6.clone());
        let restored = (PathId::from(3u32), v6);
        for (alternative, expected) in [(original, 2u32), (backup.clone(), 0), (restored, 3)] {
            let route = decision
                .select(LinkMode::Auto, &[direct.clone(), alternative])
                .primary
                .unwrap();
            assert_eq!(route.0, PathId::from(expected));
        }
        // The old pinned ID is gone. A fresh socket appears as a custom UDP
        // port on the client and a native IP on the server, possibly behind NAT.
        let id = PathId::from(4u32);
        let select = |decision: &mut Decision, path| {
            decision
                .select(LinkMode::Auto, &[direct.clone(), (id, path)])
                .primary
        };
        let trial = Candidate::UdpPort(
            DirectPath::socket("[::1]:8100".parse().unwrap(), "[::1]:8200".parse().unwrap()),
            8100,
        );
        assert_eq!(select(&mut decision, trial.clone()).unwrap().0, direct.0);
        let mut peer = decision.clone();
        decision.trials.push(id);
        let seen_by_peer = udp("[::1]:8200");
        assert_eq!(select(&mut peer, seen_by_peer.clone()).unwrap().0, id);
        assert_eq!(select(&mut decision, trial).unwrap().0, id);
        // The server must exclude a port once identified as an aggregate member.
        peer.joined.push((PathId::from(3u32), id));
        assert_eq!(select(&mut peer, seen_by_peer).unwrap().0, direct.0);
        assert!(decision.select(LinkMode::Udp, &[backup]).primary.is_none());
    }
}
