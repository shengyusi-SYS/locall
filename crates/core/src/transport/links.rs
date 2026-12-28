//! Bounded, passive observations. Only an explicit check performs network I/O.
use std::{
    collections::{BTreeSet, VecDeque},
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use futures_util::{Stream, StreamExt, stream};
use iroh::{
    EndpointId, RelayUrl, TransportAddr,
    address_lookup::PkarrError,
    endpoint::{
        Connection, ConnectionError, LocalTransportAddr, Path, PathAbandonReason, PathEvent,
        PathEventStream, PathId,
    },
};
use tokio::time::{Instant, timeout};
use url::Url;

use super::{TransportRuntime, carrier};
use crate::{
    ConnectionPath, CoreError, DiscoveryCheck, FixedAddressCheck, FixedAddressState,
    LanDiscoveryStatus, LinkChange, LinkCheck, LinkDiagnosis, LinkEnd, LinkHistory, LinkReport,
    LinkSample, LivePath, Node, PathTarget, ProxyCheck, RelayHealth, Result, ServiceConnectionKey,
    ServiceDirection, ServiceTrafficRate,
    model::now_ms,
    network::{Ipv6Target, Network},
};

pub(super) const WINDOW_MS: i64 = 15 * 60 * 1000;
const CAPACITY: usize = 240;

pub(super) fn ip_version(ipv6: bool) -> u8 {
    if ipv6 { 6 } else { 4 }
}

pub(super) fn host(url: &Url) -> String {
    let name = url.host_str().unwrap_or_default().trim_end_matches('.');
    match url.port() {
        Some(port) => format!("{name}:{port}"),
        None => name.to_owned(),
    }
}

/// A single observation of a direct path. A missing UDP source can be
/// inferred for dialing, but is never reported as an observed socket.
#[derive(Debug, Clone, Copy)]
pub(super) struct DirectPath {
    pub(super) local: Option<IpAddr>,
    pub(super) peer: SocketAddr,
}

impl DirectPath {
    pub(super) fn socket(local: SocketAddr, peer: SocketAddr) -> Self {
        Self {
            local: Some(local.ip()),
            peer,
        }
    }

    pub(super) fn ipv6_target(self) -> Option<Ipv6Target> {
        Ipv6Target::new(self.peer.ip(), self.local)
    }

    pub(super) fn exit(self, network: &Network) -> crate::LocalEgress {
        network.local_egress(self.local, &TransportAddr::Ip(self.peer))
    }
}

// On the QUIC client a fresh UDP socket has an opaque address. Its peer sees
// an ordinary IP path. Both must derive the same pin from the socket family.
#[derive(Clone)]
pub(super) enum Candidate {
    Udp(DirectPath),
    UdpPort(DirectPath, u16),
    Tcp(DirectPath),
    Relay(RelayUrl),
}

impl Candidate {
    pub(super) fn resolve(
        path: &Path<'_>,
        socket: impl FnOnce(&iroh::endpoint::transports::CustomAddr) -> Option<(SocketAddr, SocketAddr)>,
    ) -> Option<Self> {
        match path.remote_addr() {
            TransportAddr::Ip(peer) => {
                let local = match path.local_addr() {
                    LocalTransportAddr::Ip(ip) => ip.filter(|ip| !ip.is_unspecified()),
                    _ => None,
                };
                Some(Self::Udp(DirectPath { local, peer: *peer }))
            }
            TransportAddr::Relay(url) => Some(Self::Relay(url.clone())),
            TransportAddr::Custom(remote) => {
                let (local, peer) = socket(remote)?;
                let direct = DirectPath::socket(local, peer);
                match carrier::kind(remote)? {
                    ConnectionPath::Direct => Some(Self::UdpPort(direct, local.port())),
                    ConnectionPath::Tcp => Some(Self::Tcp(direct)),
                    ConnectionPath::Relay => None,
                }
            }
            _ => None,
        }
    }

    pub(super) fn kind(&self) -> ConnectionPath {
        match self {
            Self::Udp(_) | Self::UdpPort(..) => ConnectionPath::Direct,
            Self::Tcp(_) => ConnectionPath::Tcp,
            Self::Relay(_) => ConnectionPath::Relay,
        }
    }

    pub(super) fn direct(&self) -> Option<DirectPath> {
        match self {
            Self::Udp(path) | Self::UdpPort(path, _) | Self::Tcp(path) => Some(*path),
            Self::Relay(_) => None,
        }
    }

    pub(super) fn exit(&self, network: &Network) -> crate::LocalEgress {
        match self {
            Self::Relay(url) => network.local_egress(None, &TransportAddr::Relay(url.clone())),
            Self::Udp(path) | Self::UdpPort(path, _) | Self::Tcp(path) => path.exit(network),
        }
    }

    pub(super) fn target(&self) -> PathTarget {
        PathTarget {
            path: self.kind(),
            ip_version: self.direct().map(|path| ip_version(path.peer.is_ipv6())),
            relay_host: match self {
                Self::Relay(url) => Some(host(url)),
                _ => None,
            },
        }
    }
}

/// A policy may exclude an open path. Keep it visible as an observation but
/// never promote it to the selected service route.
pub(super) fn open_paths(
    connection: &Connection,
    socket: impl Fn(&iroh::endpoint::transports::CustomAddr) -> Option<(SocketAddr, SocketAddr)>,
    classify: impl Fn(&Path<'_>, &Candidate) -> Option<(bool, bool, Option<u16>)>,
) -> Vec<crate::OpenPath> {
    connection
        .paths()
        .iter()
        .filter_map(|path| {
            let candidate = Candidate::resolve(&path, &socket)?;
            let (selected, selectable, udp_client_port) = classify(&path, &candidate)?;
            let reading = Reading::new(connection, &path, &candidate);
            Some(crate::OpenPath {
                ipv6_target: candidate.direct().and_then(DirectPath::ipv6_target),
                udp_client_port,
                id: path.id().to_string(),
                route: reading.route,
                selected,
                selectable,
                sent_packets: reading.counters.sent,
                lost_packets: reading.counters.lost,
            })
        })
        .collect()
}

pub(super) fn connection_end(reason: ConnectionError) -> LinkEnd {
    match reason {
        ConnectionError::ApplicationClosed(close)
            if close.error_code == 0u32.into() && close.reason.as_ref() == b"idle" =>
        {
            LinkEnd::Idle
        }
        ConnectionError::ApplicationClosed(_)
        | ConnectionError::ConnectionClosed(_)
        | ConnectionError::Reset => LinkEnd::PeerClosed,
        ConnectionError::TimedOut => LinkEnd::ConnectionTimeout,
        _ => LinkEnd::ConnectionClosed,
    }
}

/// Subscribe before taking the initial snapshot. Every wake (including lag)
/// re-reads the live paths. Only single-path retirements carry an end reason.
pub(super) fn path_changes(
    events: &mut PathEventStream,
) -> impl Stream<Item = Option<(PathId, LinkEnd)>> + Unpin {
    let events = events.map(|event| {
        let PathEvent::Closed {
            id,
            reason,
            remote_addr,
            ..
        } = event
        else {
            return None;
        };
        let end = match reason {
            Some(PathAbandonReason::TimedOut) => LinkEnd::PathTimeout,
            Some(PathAbandonReason::UnusableAfterNetworkChange) => LinkEnd::NetworkChange,
            Some(PathAbandonReason::RemoteAbandoned { .. }) => LinkEnd::PeerRetired,
            Some(_) => LinkEnd::PathRetired,
            None if matches!(remote_addr, TransportAddr::Custom(_)) => LinkEnd::PathRetired,
            None => return None,
        };
        Some((id, end))
    });
    stream::iter([None]).chain(events)
}

pub(super) fn relay_host(addr: &TransportAddr) -> Option<String> {
    match addr {
        TransportAddr::Relay(url) => Some(host(url)),
        _ => None,
    }
}

pub(super) struct Reading {
    pub route: LivePath,
    pub(super) local_egress: Option<crate::LocalEgress>,
    decision_reason: Option<crate::PathDecisionReason>,
    counters: Counters,
}

struct Counters {
    connection: usize,
    path: PathId,
    sent: u64,
    lost: u64,
    members: Vec<(PathId, u64, u64)>,
    traffic: Option<(u64, u64)>,
}

impl Counters {
    // A newly joined port has no baseline. A retired port has no final reading.
    // Neither changes the interval for the surviving ports or application bytes.
    fn packet_delta(&self, previous: &Self) -> Option<(u64, u64)> {
        let mut sent = self.sent.checked_sub(previous.sent)?;
        let mut lost = self.lost.checked_sub(previous.lost)?;
        for &(id, tx, drops) in &self.members {
            if let Some(&(_, old_tx, old_drops)) = previous.members.iter().find(|p| p.0 == id)
                && let (Some(s), Some(l)) = (tx.checked_sub(old_tx), drops.checked_sub(old_drops))
            {
                sent += s;
                lost += l;
            }
        }
        Some((sent, lost))
    }
}

impl Reading {
    pub(super) fn with_egress(mut self, exit: crate::LocalEgress) -> Self {
        self.local_egress = Some(exit);
        self
    }

    pub(super) fn with_service(
        mut self,
        totals: (u64, u64),
        reason: crate::PathDecisionReason,
    ) -> Self {
        self.counters.traffic = Some(totals);
        self.decision_reason = Some(reason);
        self
    }

    pub(super) fn include_members(mut self, connection: &Connection, members: &[PathId]) -> Self {
        if !members.is_empty() {
            let paths = connection.paths();
            self.counters.members = members
                .iter()
                .filter_map(|id| {
                    let stats = paths.get(*id)?.stats();
                    Some((*id, stats.sent_packets, stats.lost_packets))
                })
                .collect();
        }
        self
    }

    pub(super) fn control(connection: &Connection, peer: &super::Peer) -> Option<Self> {
        let paths = connection.paths();
        let path = paths.iter().find(|path| path.is_selected())?;
        let candidate = Candidate::resolve(&path, |addr| peer.tcp.socket_addrs(addr))?;
        let exit = candidate.exit(&peer.network);
        Some(Self::new(connection, &path, &candidate).with_egress(exit))
    }

    pub(super) fn new(connection: &Connection, path: &Path<'_>, candidate: &Candidate) -> Self {
        let stats = path.stats();
        let target = candidate.target();
        Self {
            local_egress: None,
            decision_reason: None,
            route: LivePath {
                path: target.path,
                ip_version: target.ip_version,
                relay_host: target.relay_host,
                rtt_ms: stats.rtt.as_secs_f64() * 1000.0,
            },
            counters: Counters {
                connection: connection.stable_id(),
                path: path.id(),
                sent: stats.sent_packets,
                lost: stats.lost_packets,
                members: Vec::new(),
                traffic: None,
            },
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    samples: VecDeque<LinkSample>,
    baseline: Option<Counters>,
    relay_since: Option<i64>,
}

#[derive(Clone, Copy)]
pub(super) struct SampleWindow {
    pub(super) path: PathId,
    pub(super) continuous: bool,
    pub(super) active: bool,
    pub(super) bytes_per_second: u64,
    pub(super) rtt_ms: f64,
    pub(super) sent: u64,
    pub(super) lost: u64,
}

impl History {
    // QUIC and the interface inventory update independently. Compare known
    // exits only within this path, even if a sample in between had no name.
    fn changed_exit(&self, exit: &crate::LocalEgress) -> bool {
        let Some(id) = exit.identity() else {
            return false;
        };
        for sample in self.samples.iter().rev() {
            if let Some(old) = sample.local_egress.as_ref().and_then(|e| e.identity()) {
                return old != id;
            }
            if sample.change == Some(LinkChange::Path) {
                break;
            }
        }
        false
    }

    // One interval belongs to one loss, even if several paths changed before
    // traffic resumed. Never attribute a later connection's data to the old one.
    pub(super) fn received_after_gap(&mut self, previous: i64, now: i64) {
        let Some(change) = self
            .samples
            .iter_mut()
            .rev()
            .take_while(|s| s.at >= previous)
            .find(|s| s.ended.is_some())
        else {
            return;
        };
        if change.at <= now
            && matches!(
                change.ended,
                Some(
                    LinkEnd::PathTimeout
                        | LinkEnd::PeerRetired
                        | LinkEnd::NetworkChange
                        | LinkEnd::PathRetired
                )
            )
        {
            change.receive_gap_ms = Some((now - previous) as u64);
        }
    }

    pub(super) fn is_recent(&self, now: i64) -> bool {
        self.samples.back().is_some_and(|s| s.at >= now - WINDOW_MS)
    }

    pub(super) fn selected(&self, connection: &Connection, id: PathId) -> bool {
        self.baseline
            .as_ref()
            .is_some_and(|c| c.connection == connection.stable_id() && c.path == id)
    }

    pub(super) fn record(
        &mut self,
        at: i64,
        reading: Option<Reading>,
        error_code: Option<String>,
        ended: Option<LinkEnd>,
    ) -> Option<SampleWindow> {
        if self.samples.back().is_some_and(|s| s.at > at) {
            self.samples.clear();
            self.baseline = None;
            self.relay_since = None;
        }
        // Prune even when the current failure or idle state is unchanged.
        // Keep just the final transition for deduplication beyond the display window.
        while self.samples.len() > 1 && self.samples.front().is_some_and(|s| s.at < at - WINDOW_MS)
        {
            self.samples.pop_front();
        }
        let previous = self.samples.back();
        let counters = self
            .baseline
            .as_ref()
            .zip(reading.as_ref().map(|r| &r.counters));
        let decision_reason = reading.as_ref().and_then(|r| r.decision_reason);
        let local_egress = reading.as_ref().and_then(|r| r.local_egress.as_ref());
        let previous_egress = previous.and_then(|s| s.local_egress.as_ref());
        let same_route =
            counters.is_some_and(|(a, b)| a.connection == b.connection && a.path == b.path);
        let exit = local_egress.and_then(|e| e.identity());
        let same_path = same_route && previous_egress.and_then(|e| e.identity()) == exit;
        let status_changed = previous.is_some_and(|last| {
            last.error_code != error_code
                || last.decision_reason != decision_reason
                || previous_egress.and_then(|e| e.fallback_reason.as_ref())
                    != local_egress.and_then(|e| e.fallback_reason.as_ref())
        });
        if let Some(last) = previous {
            // Directory replies also wake maintenance. Do not overweight bursts,
            // or keep repeating an idle/failed state every five seconds.
            if !status_changed
                && (ended.is_none() || (last.route.is_none() && last.ended == ended))
                && ((reading.is_none() && last.route.is_none())
                    || (same_path && at - last.at < 4000))
            {
                return None;
            }
        } else if reading.is_none() && error_code.is_none() && ended.is_none() {
            return None;
        }
        let moved = if same_route {
            !same_path && local_egress.is_some_and(|e| self.changed_exit(e))
        } else {
            previous.is_some_and(|s| s.route.is_some() || reading.is_some())
        };
        let change = if ended.is_some() || moved {
            Some(LinkChange::Path)
        } else {
            status_changed.then_some(LinkChange::Status)
        };
        let interval = counters
            .zip(previous)
            .filter(|(_, s)| same_path && (1..=10_000).contains(&(at - s.at)));
        let delta = interval.and_then(|((a, b), _)| b.packet_delta(a));
        let rate = interval.and_then(|((a, b), s)| {
            let ((sent0, recv0), (sent1, recv1)) = a.traffic.zip(b.traffic)?;
            let elapsed = (at - s.at) as f64 / 1000.0;
            Some(ServiceTrafficRate {
                sent_bytes_per_second: (sent1.checked_sub(sent0)? as f64 / elapsed) as u64,
                received_bytes_per_second: (recv1.checked_sub(recv0)? as f64 / elapsed) as u64,
            })
        });
        // A single byte is still business traffic even if the displayed
        // integer rate rounds down to zero. Probes never count as traffic.
        let continuous = delta.is_some()
            && rate.is_some()
            && interval.is_some_and(|(_, s)| (4000..10_000).contains(&(at - s.at)));
        let window = reading.as_ref().map(|r| SampleWindow {
            path: r.counters.path,
            bytes_per_second: rate.map_or(0, |r| {
                r.sent_bytes_per_second.max(r.received_bytes_per_second)
            }),
            continuous,
            active: continuous && interval.is_some_and(|((a, b), _)| a.traffic != b.traffic),
            rtt_ms: r.route.rtt_ms,
            sent: delta.map_or(0, |d| d.0),
            lost: delta.map_or(0, |d| d.1),
        });
        let local_egress = local_egress.cloned();
        let (route, baseline) = reading.map(|r| (r.route, r.counters)).unzip();
        let relay_duration_ms = if route
            .as_ref()
            .is_some_and(|r| r.path == ConnectionPath::Relay)
        {
            self.relay_since.get_or_insert(at);
            None
        } else {
            self.relay_since.take().map(|start| (at - start) as u64)
        };
        self.baseline = baseline;
        if self.samples.len() >= CAPACITY
            || self.samples.back().is_some_and(|s| s.at < at - WINDOW_MS)
        {
            self.samples.pop_front();
        }
        self.samples.push_back(LinkSample {
            at,
            change,
            ended,
            receive_gap_ms: None,
            relay_duration_ms,
            path_id: self.baseline.as_ref().map(|c| c.path.to_string()),
            decision_reason,
            local_egress,
            route,
            rate,
            sent_packets: delta.map(|d| d.0),
            lost_packets: delta.map(|d| d.1),
            error_code,
        });
        window
    }

    pub(super) fn snapshot(&self) -> LinkHistory {
        let now = now_ms();
        LinkHistory {
            now,
            routing: None,
            open_paths: vec![],
            tcp_carrier: Default::default(),
            tcp_attempt: None,
            ipv6_route: None,
            samples: self
                .samples
                .iter()
                .filter(|s| (now - WINDOW_MS..=now).contains(&s.at))
                .cloned()
                .collect(),
        }
    }
}

impl Node {
    pub async fn link_report(&self) -> Result<LinkReport> {
        Ok(self.transport().await?.link_report())
    }

    pub async fn link_history(
        &self,
        peer_id: &str,
        service: Option<(String, ServiceDirection)>,
    ) -> Result<LinkHistory> {
        self.require_paired_peer(peer_id).await?;
        let runtime = self.transport().await?;
        let mut snapshot = if let Some((service_id, direction)) = service {
            let mut history = runtime.services.history(&ServiceConnectionKey {
                peer_id: peer_id.to_owned(),
                service_id,
                direction,
            });
            history.tcp_carrier = runtime.peers.tcp_state(peer_id, history.now).await;
            history
        } else {
            runtime.peers.history(peer_id).await
        };
        // An unsuccessful TCP check can have a different destination from
        // the working fallback. Inspect that address while the result is visible.
        let mut targets = snapshot
            .tcp_attempt
            .as_ref()
            .map(|a| a.ipv6_targets.clone())
            .unwrap_or_default();
        if targets.is_empty() {
            let paths = &snapshot.open_paths;
            targets.extend(
                paths
                    .iter()
                    .filter(|p| p.selected)
                    .chain(paths.iter().filter(|p| !p.selected))
                    .filter_map(|p| p.ipv6_target),
            );
        }
        snapshot.ipv6_route = runtime.network.ipv6_route_info(targets).await;
        Ok(snapshot)
    }

    pub async fn check_link(&self, peer_id: &str) -> Result<LinkCheck> {
        self.require_paired_peer(peer_id).await?;
        let id = peer_id
            .parse()
            .map_err(|_| CoreError::invalid("Invalid device identity"))?;
        let runtime = self.transport().await?;
        let _permit = runtime.check_slot()?;
        let directory = async {
            let start = Instant::now();
            let result = runtime.refresh_peer_services(self, peer_id, true).await;
            (start.elapsed().as_secs_f64() * 1000.0, result.err())
        };
        let ((directory_ms, directory_error), local, remote, proxy, fixed) = tokio::join!(
            directory,
            runtime.check_discovery(runtime.endpoint.id()),
            runtime.check_discovery(id),
            check_proxy(&runtime.network, runtime.infrastructure.proxy.as_ref()),
            runtime.check_fixed(self, id),
        );
        let mut fixed_addresses = fixed?;
        runtime.verified_fixed(id, &mut fixed_addresses).await;
        let lan = runtime.discovery.address(id);
        let diagnosis = diagnose(
            directory_error.as_ref(),
            &fixed_addresses,
            lan.is_some(),
            &remote,
            proxy,
            &runtime.link_report(),
        );
        Ok(LinkCheck {
            diagnosis,
            fixed_addresses,
            proxy,
            at: now_ms(),
            directory_ms,
            directory_error,
            local,
            remote,
            lan_addresses: lan
                .map(|address| address.ip_addrs().map(ToString::to_string).collect())
                .unwrap_or_default(),
            history_addresses: self
                .peer_history(id)
                .await?
                .ip_addrs()
                .map(ToString::to_string)
                .collect(),
        })
    }
}

impl TransportRuntime {
    async fn check_discovery(&self, id: EndpointId) -> DiscoveryCheck {
        let mut report = DiscoveryCheck::default();
        if !self.infrastructure.has_discovery() {
            return report;
        }
        report.enabled = true;
        let Ok(lookup) = self.endpoint.address_lookup() else {
            report.failures = 1;
            return report;
        };
        let mut hosts = BTreeSet::new();
        // Reuse the running endpoint's resolvers, proxy and private relay filter.
        // Keep partial successes even if a different resolver times out.
        let query = async {
            let results = lookup.resolve(id);
            tokio::pin!(results);
            while let Some(result) = results.next().await {
                match result {
                    Ok(Ok(item)) => {
                        report.records += 1;
                        let addr = item.to_endpoint_addr();
                        report.has_direct_hints |= addr.ip_addrs().next().is_some();
                        hosts.extend(addr.relay_urls().map(|url| host(url)));
                    }
                    Ok(Err(error)) if is_missing(&error) => report.missing += 1,
                    Ok(Err(_)) => report.failures += 1,
                    // NoResults summarizes the inline errors already counted.
                    Err(_) => break,
                }
            }
        };
        (report.timed_out, report.sources) =
            super::tracker::collect(id == self.endpoint.id(), query).await;
        report.relay_hosts = hosts.into_iter().collect();
        report
    }
}

fn diagnose(
    error: Option<&CoreError>,
    fixed: &[FixedAddressCheck],
    on_lan: bool,
    remote: &DiscoveryCheck,
    proxy: ProxyCheck,
    report: &LinkReport,
) -> LinkDiagnosis {
    use LinkDiagnosis::*;
    if fixed
        .iter()
        .any(|a| a.state == FixedAddressState::IdentityMismatch)
    {
        return FixedMismatch;
    }
    let Some(error) = error else { return Responded };
    if !super::is_network_error(error) {
        return DirectoryError;
    }
    // A live address is more useful than an unrelated relay outage. A historical
    // UDP port alone says nothing about where the peer is listening now.
    if on_lan
        || remote.has_direct_hints
        || fixed.iter().any(|a| {
            matches!(
                a.state,
                FixedAddressState::Reachable | FixedAddressState::Verified
            )
        })
    {
        return PeerUnreachable;
    }
    if !remote.enabled {
        return if !fixed.is_empty() {
            FixedUnreachable
        } else if report.lan.status == LanDiscoveryStatus::Disabled {
            NoDiscovery
        } else {
            LanMissing
        };
    }
    if !matches!(proxy, ProxyCheck::Disabled | ProxyCheck::Reachable) {
        return ProxyUnreachable;
    }
    if !report.relays.is_empty()
        && !report
            .relays
            .iter()
            .any(|r| r.health == RelayHealth::Connected)
    {
        return RelayUnavailable;
    }
    if !remote.relay_hosts.is_empty() {
        PeerUnreachable
    } else if remote.records > 0
        || (remote.missing > 0 && !remote.timed_out && remote.failures == 0)
    {
        RecordMissing
    } else {
        LookupFailed
    }
}

async fn check_proxy(network: &crate::network::Network, proxy: Option<&Url>) -> ProxyCheck {
    let Some(proxy) = proxy else {
        return ProxyCheck::Disabled;
    };
    let (Some(name), Some(port)) = (proxy.host_str(), proxy.port_or_known_default()) else {
        return ProxyCheck::Unavailable;
    };
    let name = name.trim_matches(['[', ']']);
    let connect = async {
        let mut last = std::io::ErrorKind::AddrNotAvailable.into();
        for addr in network.resolve(name, port).await? {
            match network.connect_tcp(addr).await {
                Ok(stream) => return Ok(stream),
                Err(err) => last = err,
            }
        }
        Err(last)
    };
    match timeout(Duration::from_secs(3), connect).await {
        Ok(Ok(_)) => ProxyCheck::Reachable,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => ProxyCheck::Refused,
        Ok(Err(_)) => ProxyCheck::Unavailable,
        Err(_) => ProxyCheck::TimedOut,
    }
}

fn is_missing(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut cause = Some(error);
    while let Some(err) = cause {
        if let Some(PkarrError::HttpRequest { status, .. }) = err.downcast_ref::<PkarrError>() {
            return status.as_u16() == 404;
        }
        cause = err.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(connection: usize, path: PathId, sent: u64, lost: u64) -> Option<Reading> {
        Some(Reading {
            local_egress: None,
            decision_reason: None,
            route: LivePath {
                path: ConnectionPath::Direct,
                ip_version: Some(4),
                relay_host: None,
                rtt_ms: 12.0,
            },
            counters: Counters {
                connection,
                path,
                sent,
                lost,
                members: Vec::new(),
                traffic: Some((sent * 100, sent * 10)),
            },
        })
    }

    #[test]
    fn samples_count_packets_only_between_contiguous_observations_of_one_path() {
        let mut history = History::default();
        history.record(0, reading(1, PathId::ZERO, 100, 2), None, None);
        history.record(300, reading(1, PathId::ZERO, 110, 2), None, None);
        let window = history.record(5000, reading(1, PathId::ZERO, 150, 3), None, None);
        assert!(window.unwrap().active);
        assert_eq!(history.samples.len(), 2);
        assert_eq!(history.samples[1].sent_packets, Some(50));
        assert_eq!(history.samples[1].lost_packets, Some(1));
        assert_eq!(history.samples[1].rate.unwrap().sent_bytes_per_second, 1000);
        history.record(
            5100,
            reading(1, PathId::MAX, 200, 5),
            None,
            Some(LinkEnd::PathTimeout),
        );
        let switched = history.samples.back().unwrap();
        assert_eq!(switched.path_id, Some(PathId::MAX.to_string()));
        assert_eq!(switched.ended, Some(LinkEnd::PathTimeout));
        history.record(6000, reading(2, PathId::MAX, 300, 6), None, None);
        history.record(20000, reading(2, PathId::MAX, 310, 7), None, None);
        history.record(25000, reading(2, PathId::MAX, 0, 0), None, None);
        history.record(25100, None, None, Some(LinkEnd::Idle));
        history.record(30100, None, None, Some(LinkEnd::Idle));
        assert_eq!(history.samples.len(), 7);
        assert_eq!(history.samples.back().unwrap().ended, Some(LinkEnd::Idle));
        assert!(
            history
                .samples
                .iter()
                .skip(2)
                .all(|s| s.sent_packets.is_none() && s.lost_packets.is_none())
        );
    }

    #[test]
    fn only_confirmed_egress_changes_are_path_events() {
        let mut history = History::default();
        let mut sample = |at, name: Option<&str>| {
            let mut r = reading(1, PathId::ZERO, at, 0).unwrap();
            r.local_egress = Some(crate::LocalEgress {
                interface_id: name.map(str::to_owned),
                ..Default::default()
            });
            history.record(at as i64, Some(r), None, None);
        };
        sample(0, None);
        sample(50, Some("wifi"));
        sample(5000, None);
        sample(5050, Some("mobile"));
        assert_eq!(
            history.samples.iter().map(|s| s.change).collect::<Vec<_>>(),
            [None, None, None, Some(LinkChange::Path)]
        );
        assert!(history.samples.iter().all(|s| s.sent_packets.is_none()));
    }

    #[test]
    fn a_service_gap_ends_on_data_and_relay_time_ends_on_direct_recovery() {
        let mut history = History::default();
        let direct = || reading(1, PathId::ZERO, 1, 0);
        let relay = |id| {
            let mut r = reading(1, id, 1, 0).unwrap();
            r.route.path = ConnectionPath::Relay;
            Some(r)
        };
        history.record(1000, direct(), None, None);
        history.record(5200, relay(PathId::MAX), None, Some(LinkEnd::PathTimeout));
        history.received_after_gap(1200, 5400);
        history.record(8000, relay(PathId::ZERO), None, None);
        history.record(13200, direct(), None, None);
        assert_eq!(history.samples[1].receive_gap_ms, Some(4200));
        assert_eq!(history.samples[2].relay_duration_ms, None);
        assert_eq!(history.samples[3].relay_duration_ms, Some(8000));
        history.record(14000, None, None, Some(LinkEnd::PeerClosed));
        history.received_after_gap(13500, 17000);
        assert_eq!(history.samples.back().unwrap().receive_gap_ms, None);
    }

    #[test]
    fn member_churn_preserves_the_service_interval() {
        let mut history = History::default();
        let mut sample = |at, sent, extra| {
            let mut r = reading(1, PathId::ZERO, sent, 0).unwrap();
            if let Some((packets, lost)) = extra {
                r.counters.members.push((PathId::MAX, packets, lost));
            }
            history.record(at, Some(r), None, None)
        };
        sample(0, 10, None);
        let joined = sample(5000, 60, Some((1000, 50))).unwrap();
        let both = sample(10000, 110, Some((1200, 52))).unwrap();
        let retired = sample(15000, 160, None).unwrap();
        assert_eq!((joined.sent, joined.lost), (50, 0));
        assert_eq!((both.sent, both.lost), (250, 2));
        assert_eq!((retired.sent, retired.lost), (50, 0));
        assert!(joined.active && both.active && retired.active);
        assert_eq!(history.samples[3].rate.unwrap().sent_bytes_per_second, 1000);
    }

    #[test]
    fn history_retains_transitions_without_replaying_a_stale_failure() {
        let mut history = History::default();
        let failure = Some("CONNECT_TIMEOUT".to_owned());
        for i in 0..500 {
            history.record(
                i * 20,
                None,
                if i % 2 == 0 { None } else { failure.clone() },
                None,
            );
        }
        assert_eq!(history.samples.len(), CAPACITY);
        history.record(WINDOW_MS + 20000, None, failure.clone(), None);
        assert!(!history.is_recent(WINDOW_MS + 20000));
        assert_eq!(history.samples.len(), 1);
        history.record(
            WINDOW_MS + 21000,
            reading(1, PathId::ZERO, 80, 1),
            None,
            None,
        );
        assert_eq!(history.samples.len(), 1);
        history.record(500, None, failure, None);
        assert_eq!(history.samples.len(), 1);
        assert_eq!(history.samples[0].at, 500);
    }

    #[test]
    fn reports_never_include_credentials_paths_or_queries() {
        let url =
            Url::parse("https://admin:password@example.com.:4433/secret?api_key=value#id").unwrap();
        assert_eq!(host(&url), "example.com:4433");
        assert_eq!(
            host(&Url::parse("https://[::1]:8443/a").unwrap()),
            "[::1]:8443"
        );
    }

    #[tokio::test]
    async fn missing_pkarr_record_is_distinct_from_an_unreachable_resolver() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap();
        let url = Url::parse(&format!("http://{host}")).unwrap();
        let network = crate::network::Network::new(&crate::Settings::default())
            .await
            .unwrap();
        assert_eq!(check_proxy(&network, None).await, ProxyCheck::Disabled);
        assert_eq!(
            check_proxy(&network, Some(&url)).await,
            ProxyCheck::Reachable
        );
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0; 4096];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let directory = tempfile::tempdir().unwrap();
        let node = Node::open(crate::NodeConfig::new(directory.path()))
            .await
            .unwrap();
        node.update_settings(crate::UpdateSettings {
            infrastructure_mode: Some("private".to_owned()),
            discovery_urls: Some(vec![format!("http://{host}/pkarr")]),
            ..Default::default()
        })
        .await
        .unwrap();
        node.start_runtime().await.unwrap();
        let transport = node.transport().await.unwrap();
        let (report, peer) = tokio::join!(
            transport.check_discovery(transport.endpoint.id()),
            transport.check_discovery(iroh::SecretKey::from_bytes(&[1; 32]).public())
        );
        for (check, local) in [(&report, true), (&peer, false)] {
            assert_eq!(check.sources.len(), 1, "{check:?}");
            let source = &check.sources[0];
            assert_eq!(source.host, host.to_string());
            assert_eq!(source.result.local_record, Some(local));
            assert_eq!(source.result.http_status, Some(404));
            assert_eq!(source.result.status, crate::StationStatus::Missing);
        }
        let network = transport.link_report();
        let timed_out = CoreError::new("CONNECT_TIMEOUT", "Timeout");
        let diagnosis =
            |error, on_lan| diagnose(error, &[], on_lan, &peer, ProxyCheck::Disabled, &network);
        // A missing public record must not obscure a working LAN connection.
        assert_eq!(diagnosis(None, true), LinkDiagnosis::Responded);
        assert_eq!(
            diagnosis(Some(&timed_out), true),
            LinkDiagnosis::PeerUnreachable
        );
        assert_eq!(
            diagnosis(Some(&timed_out), false),
            LinkDiagnosis::RecordMissing
        );
        let stations = network.stations;
        let lookup = stations
            .iter()
            .find(|s| s.kind == crate::StationKind::PkarrLookup)
            .unwrap();
        assert_eq!(
            (lookup.attempts, lookup.failures, lookup.successes),
            (2, 2, 0)
        );
        assert_eq!(lookup.origin, crate::StationOrigin::Custom);
        assert!(stations.iter().all(|s| s.host == host.to_string()));
        server.abort();
        node.stop_runtime().await.unwrap();
        assert_eq!(report.records, 0);
        assert_eq!(report.missing, 1, "{report:?}");
        assert_eq!(report.failures, 0);
        assert!(!report.timed_out);
    }
}
