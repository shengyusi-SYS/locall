//! Bounded, passive observations. Only an explicit check performs network I/O.
use std::{
    collections::{BTreeSet, VecDeque},
    net::SocketAddr,
    time::Duration,
};

use futures_util::{Stream, StreamExt, stream};
use iroh::{
    EndpointId, RelayUrl, TransportAddr, Watcher,
    address_lookup::PkarrError,
    endpoint::{
        Connection, ConnectionError, LocalTransportAddr, Path, PathAbandonReason, PathEvent,
        PathEventStream, PathId,
    },
};
use tokio::time::{Instant, timeout};
use url::Url;

use super::{
    TransportRuntime,
    carrier::{self, Carrier},
};
use crate::{
    ConnectionPath, CoreError, DiscoveryCheck, LinkCheck, LinkEnd, LinkHistory, LinkReport,
    LinkSample, LivePath, Node, PathTarget, ProxyCheck, Result, ServiceConnectionKey,
    ServiceDirection, ServiceTrafficRate, model::now_ms,
};

pub(super) const WINDOW_MS: i64 = 15 * 60 * 1000;
const CAPACITY: usize = 240;

pub(super) fn host(url: &Url) -> String {
    let name = url.host_str().unwrap_or_default().trim_end_matches('.');
    match url.port() {
        Some(port) => format!("{name}:{port}"),
        None => name.to_owned(),
    }
}

// On the QUIC client a fresh UDP socket has an opaque address. Its peer sees
// an ordinary IP path. Both must derive the same pin from the socket family.
#[derive(Clone)]
pub(super) enum Candidate {
    Udp(SocketAddr),
    UdpPort(SocketAddr),
    Tcp,
    Relay(RelayUrl),
}

impl Candidate {
    pub(super) fn resolve(addr: &TransportAddr, carrier: Option<&Carrier>) -> Option<Self> {
        match addr {
            TransportAddr::Ip(peer) => Some(Self::Udp(*peer)),
            TransportAddr::Relay(url) => Some(Self::Relay(url.clone())),
            TransportAddr::Custom(remote) => match carrier::kind(remote)? {
                ConnectionPath::Direct => Some(Self::UdpPort(carrier?.path(remote)?.local_addr)),
                ConnectionPath::Tcp => Some(Self::Tcp),
                ConnectionPath::Relay => None,
            },
            _ => None,
        }
    }

    pub(super) fn kind(&self) -> ConnectionPath {
        match self {
            Self::Udp(_) | Self::UdpPort(_) => ConnectionPath::Direct,
            Self::Tcp => ConnectionPath::Tcp,
            Self::Relay(_) => ConnectionPath::Relay,
        }
    }

    pub(super) fn target(&self) -> PathTarget {
        PathTarget {
            path: self.kind(),
            ip_version: match self {
                Self::Udp(addr) | Self::UdpPort(addr) => Some(if addr.is_ipv4() { 4 } else { 6 }),
                _ => None,
            },
            relay_host: match self {
                Self::Relay(url) => Some(host(url)),
                _ => None,
            },
        }
    }
}

pub(super) fn local_egress(
    network: &crate::network::Network,
    lookup: impl FnOnce(
        &iroh::endpoint::transports::CustomAddr,
    ) -> Option<(std::net::IpAddr, std::net::SocketAddr)>,
    path: &Path<'_>,
) -> crate::LocalEgress {
    match (path.local_addr(), path.remote_addr()) {
        (_, TransportAddr::Custom(remote)) => lookup(remote)
            .map(|(local, peer)| network.local_egress(Some(local), &TransportAddr::Ip(peer)))
            .unwrap_or_default(),
        (LocalTransportAddr::Ip(ip), remote) => network.local_egress(*ip, remote),
        (_, remote) => network.local_egress(None, remote),
    }
}

/// A policy may exclude an open path. Keep it visible as an observation but
/// never promote it to the selected service route.
pub(super) fn open_paths(
    connection: &Connection,
    carrier: Option<&Carrier>,
    classify: impl Fn(&Path<'_>, &Candidate) -> Option<(bool, bool, Option<u16>)>,
) -> Vec<crate::OpenPath> {
    connection
        .paths()
        .iter()
        .filter_map(|path| {
            let candidate = Candidate::resolve(path.remote_addr(), carrier)?;
            let (selected, selectable, udp_client_port) = classify(&path, &candidate)?;
            let reading = Reading::new(connection, &path, &candidate);
            Some(crate::OpenPath {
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
        let candidate = Candidate::resolve(path.remote_addr(), None)?;
        let exit = local_egress(&peer.network, |remote| peer.tcp.socket_addrs(remote), &path);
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
        let same_path = counters
            .is_some_and(|(a, b)| a.connection == b.connection && a.path == b.path)
            && previous_egress.and_then(|e| e.identity())
                == local_egress.and_then(|e| e.identity());
        if let Some(last) = previous {
            // Directory replies also wake maintenance. Do not overweight bursts,
            // or keep repeating an idle/failed state every five seconds.
            if last.error_code == error_code
                && (ended.is_none() || (last.route.is_none() && last.ended == ended))
                && last.decision_reason == decision_reason
                && previous_egress.and_then(|e| e.fallback_reason.as_ref())
                    == local_egress.and_then(|e| e.fallback_reason.as_ref())
                && ((reading.is_none() && last.route.is_none())
                    || (same_path && at - last.at < 4000))
            {
                return None;
            }
        } else if reading.is_none() && error_code.is_none() && ended.is_none() {
            return None;
        }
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
        self.baseline = baseline;
        if self.samples.len() >= CAPACITY
            || self.samples.back().is_some_and(|s| s.at < at - WINDOW_MS)
        {
            self.samples.pop_front();
        }
        self.samples.push_back(LinkSample {
            at,
            ended,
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
        let mut snapshot = match service {
            None => runtime.peers.history(peer_id).await,
            Some((service_id, direction)) => runtime.services.history(&ServiceConnectionKey {
                peer_id: peer_id.to_owned(),
                service_id,
                direction,
            }),
        };
        runtime.peers.describe_tcp(peer_id, &mut snapshot).await;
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
        Ok(LinkCheck {
            fixed_addresses,
            proxy,
            at: now_ms(),
            directory_ms,
            directory_error,
            local,
            remote,
            lan_addresses: runtime
                .discovery
                .address(id)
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

    pub async fn reprobe_links(&self) -> Result<()> {
        let runtime = self.transport().await?;
        self.refresh_network(&runtime, true).await?;
        self.transport().await?.retry_rejected_relays().await
    }

    // The watcher may replace the runtime. It cannot be a child task of the
    // runtime it shuts down, which waits for all of its children to exit.
    pub(super) fn watch_network(&self, runtime: &TransportRuntime) {
        let mut epoch = runtime.endpoint.network_epoch();
        let node = self.clone();
        let runtime = runtime.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _=runtime.cancellation.cancelled()=>break,
                    result=epoch.updated()=>if result.is_err(){break},
                }
                if let Err(error) = node.refresh_network(&runtime, false).await {
                    tracing::warn!(code=%error.code, "Could not refresh network");
                }
            }
        });
    }

    pub(super) async fn refresh_network(
        &self,
        runtime: &TransportRuntime,
        notify: bool,
    ) -> Result<()> {
        use crate::network::Change;
        let mut current = self.inner.runtime.write().await;
        if runtime.cancellation.is_cancelled() {
            return Ok(());
        }
        let change = runtime.network.refresh().await;
        match change {
            Change::Rebind => {
                // Rebuild the scoped DNS/HTTP pools together with the sockets,
                // retaining the settings actually in use until the next Apply.
                let Some(previous) = current.take() else {
                    return Ok(());
                };
                self.shutdown(previous).await?;
                return self.activate(current, runtime.settings.clone()).await;
            }
            Change::Unchanged if !notify => return Ok(()),
            Change::Unchanged => {
                // A foreground notification is also an opportunity to retry failed
                // listeners. Keep working ones and the current measurements intact.
                if runtime.tcp_listener_status().1.is_some() {
                    runtime.start_tcp_listener().await;
                }
                if !runtime.discovery.available() && runtime.settings.lan_discovery {
                    runtime.discovery.restart();
                }
            }
            Change::Updated => {
                runtime.start_tcp_listener().await;
                runtime.discovery.restart();
                runtime
                    .services
                    .refresh_routes(&runtime.infrastructure.tracker);
                runtime.observations.reset();
            }
        }
        runtime.peers.reset_delays(change == Change::Updated).await;
        if notify {
            runtime.endpoint.network_change().await;
        }
        Ok(())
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
        let stations = transport.link_report().stations;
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
