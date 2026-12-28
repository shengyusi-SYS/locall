//! Membership and counters for one validated service route. A port has one
//! primary path, and cannot become an independent pin or latency candidate.
use super::super::Usage;
use super::{ConnectionPath, Decision, PathId, Result, Route, Session, Tracker, TransportAddr};
use crate::transport::carrier::Origin;
use std::{sync::Arc, time::Duration};

impl Decision {
    pub(super) fn is_member(&self, id: PathId) -> bool {
        self.joined.iter().any(|&(_, other)| other == id)
    }

    pub(super) fn members(&self, id: PathId) -> impl Iterator<Item = PathId> + '_ {
        let parent = self
            .joined
            .iter()
            .find(|&&(_, other)| other == id)
            .map_or(id, |&(base, _)| base);
        std::iter::once(id).chain(
            self.joined
                .iter()
                .filter_map(move |&(base, other)| (base == parent && other != id).then_some(other)),
        )
    }
}

impl Route {
    pub(super) fn failover_checks(
        &self,
        relay_open: bool,
        direct: &[PathId],
    ) -> Option<Arc<[PathId]>> {
        if self.path == ConnectionPath::Relay {
            return None;
        }
        // Only a working relay lets us expire every direct path together.
        // Otherwise leave the direct fallback on its normal idle timeout.
        match (relay_open, direct.len() > 1) {
            (false, false) => None,
            (true, true) => Some(
                self.members
                    .iter()
                    .copied()
                    .chain(direct.iter().copied().filter(|&id| id != self.id))
                    .collect(),
            ),
            _ => Some(self.members.clone()),
        }
    }
}

impl Session {
    // Only tighten direct paths that can fail over. Leave the last usable
    // path and relay reconnect timers alone. Joining a sibling must not
    // reset an existing path's idle deadline.
    pub(in crate::transport::services) fn refresh_liveness(&self, usage: &mut Usage) {
        let route = self.path.borrow();
        let fast_paths = route.as_ref().and_then(|route| {
            if usage.business_flows > 0
                && let Some(checks) = &usage.failover_checks
            {
                return Some(checks);
            }
            (route.members.len() > 1).then_some(&route.members)
        });
        if usage.fast_paths.as_ref() == fast_paths {
            return;
        }
        let old = usage.fast_paths.as_deref().unwrap_or_default();
        let new = fast_paths.map(|p| p.as_ref()).unwrap_or_default();
        let paths = self.connection.paths();
        for (ids, others, ping, idle) in [(old, new, 5, 15), (new, old, 1, 4)] {
            for id in ids.iter().filter(|id| !others.contains(id)) {
                if let Some(path) = paths.get(*id) {
                    let _ = path.set_liveness(Duration::from_secs(ping), Duration::from_secs(idle));
                }
            }
        }
        usage.fast_paths = fast_paths.cloned();
    }

    pub(super) fn ports(&self, route: &Route) -> Vec<crate::ServicePort> {
        if route.path == ConnectionPath::Relay {
            return Vec::new();
        }
        let paths = self.connection.paths();
        route
            .members
            .iter()
            .filter_map(|id| {
                let path = paths.get(*id)?;
                let (local_port, remote_port, tcp) = match path.remote_addr() {
                    TransportAddr::Ip(peer) => {
                        let local = self
                            .routing
                            .endpoint
                            .bound_sockets()
                            .into_iter()
                            .find(|addr| addr.is_ipv4() == peer.is_ipv4())?;
                        (local.port(), peer.port(), None)
                    }
                    TransportAddr::Custom(remote) => self.routing.carrier.port_stats(remote)?,
                    _ => return None,
                };
                let stats = path.stats();
                Some(crate::ServicePort {
                    id: id.to_string(),
                    local_port,
                    remote_port,
                    rtt_ms: stats.rtt.as_secs_f64() * 1000.,
                    sent_bytes: stats.udp_tx.bytes,
                    received_bytes: stats.udp_rx.bytes,
                    sent_packets: stats.sent_packets,
                    lost_packets: stats.lost_packets,
                    tcp,
                })
            })
            .collect()
    }

    /// The client announces a pair of shared QUIC path IDs after validation.
    /// Both ends attach the port to the same primary, even when NAT rewrites it.
    pub(in crate::transport::services) fn join_port(
        &self,
        primary: &str,
        member: &str,
        tracker: &Tracker,
    ) -> Result<()> {
        use super::super::routing::unavailable;
        let paths = self.connection.paths();
        let find = |name: &str| {
            paths
                .iter()
                .find(|p| p.id().to_string() == name)
                .ok_or_else(unavailable)
        };
        let base = find(primary)?;
        let extra = find(member)?;
        let candidate = self.candidate(&base).ok_or_else(unavailable)?;
        let kind = candidate.kind();
        if base.id() == extra.id()
            || kind == ConnectionPath::Relay
            || !self.link.mode.allows(kind)
            || self
                .candidate(&extra)
                .is_none_or(|extra| extra.kind() != kind)
        {
            return Err(super::super::routing::excluded());
        }
        match (base.remote_addr(), extra.remote_addr()) {
            (TransportAddr::Ip(a), TransportAddr::Ip(b)) if a.ip() == b.ip() => {}
            (_, TransportAddr::Custom(addr))
                if self
                    .routing
                    .carrier
                    .path(addr)
                    .is_some_and(|p| p.origin == Origin::Parallel) => {}
            _ => return Err(unavailable()),
        }
        let joined = self.routing.state.send_if_modified(|state| {
            if !state.available(base.id(), &candidate)
                || state.joined.len() >= self.link.extra_ports()
                || state.is_member(extra.id())
            {
                return false;
            }
            state.joined.push((base.id(), extra.id()));
            state.joined.sort_unstable();
            self.reselect(state, tracker, super::RouteUpdate::Refresh);
            true
        });
        joined.then_some(()).ok_or_else(unavailable)
    }
}
