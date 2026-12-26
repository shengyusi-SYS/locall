//! Membership and counters for one validated service route. A port has one
//! primary path, and cannot become an independent pin or latency candidate.
use super::{ConnectionPath, Decision, PathId, Result, Route, Session, Tracker, TransportAddr};
use crate::transport::carrier::Origin;
use std::time::Duration;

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

impl Session {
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
                let (local_port, remote_port) = match path.remote_addr() {
                    TransportAddr::Ip(peer) => {
                        let local = self
                            .routing
                            .endpoint
                            .bound_sockets()
                            .into_iter()
                            .find(|addr| addr.is_ipv4() == peer.is_ipv4())?;
                        (local.port(), peer.port())
                    }
                    TransportAddr::Custom(remote) => {
                        let socket = self.routing.carrier.path(remote)?;
                        (socket.local_addr.port(), socket.peer_addr.port())
                    }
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
            // Joining a sibling must not extend an existing path's idle deadline.
            let first = !state.joined.iter().any(|&(id, _)| id == base.id());
            for port in std::iter::once(&extra).chain(first.then_some(&base)) {
                if port
                    .set_liveness(Duration::from_secs(1), Duration::from_secs(4))
                    .is_err()
                {
                    return false;
                }
            }
            state.joined.push((base.id(), extra.id()));
            state.joined.sort_unstable();
            self.reselect(state, tracker, super::RouteUpdate::Refresh);
            true
        });
        joined.then_some(()).ok_or_else(unavailable)
    }
}
