//! Live direct paths supply exit and peer IPs, never ports or persisted routes.
use iroh::{EndpointId, TransportAddr, endpoint::Connection};
use std::{collections::BTreeMap, net::IpAddr};

use super::{
    super::links::{Candidate, DirectPath},
    TransportRuntime,
};
use crate::network::Network;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Primary,
    Alternate,
    Control,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DirectHint {
    pub(super) local: IpAddr,
    pub(super) peer: IpAddr,
    pub(super) nearby: bool,
    pub(super) from_socket: bool,
}

impl DirectHint {
    fn from_path(network: &Network, mut path: DirectPath) -> Option<Self> {
        let from_socket = path.local.is_some();
        let local = path
            .local
            .or_else(|| network.route_source(path.peer).ok())?;
        path.local = Some(local);
        let peer = path.peer.ip();
        (local.is_ipv4() == peer.is_ipv4()).then(|| Self {
            local,
            peer,
            from_socket,
            nearby: peer.is_loopback() || path.exit(network).on_lan,
        })
    }

    pub(super) fn current(
        runtime: &TransportRuntime,
        peer: EndpointId,
        control: Option<&Connection>,
    ) -> Vec<Self> {
        let mut hints = Vec::new();
        let mut observe = |path, source| {
            if let Some(hint) = Self::from_path(&runtime.network, path) {
                hints.push((hint, source));
            }
        };
        for (path, primary) in runtime.services.direct_routes(peer) {
            observe(
                path,
                if primary {
                    Source::Primary
                } else {
                    Source::Alternate
                },
            );
        }
        if let Some(conn) = control {
            for path in conn.paths().iter() {
                if (path.is_selected() || matches!(path.remote_addr(), TransportAddr::Ip(_)))
                    && let Some(direct) =
                        Candidate::resolve(&path, |addr| runtime.carrier.socket_addrs(addr))
                            .and_then(|c| c.direct())
                {
                    observe(direct, Source::Control);
                }
            }
        }
        ranked(hints)
    }
}

fn ranked(observations: Vec<(DirectHint, Source)>) -> Vec<DirectHint> {
    // The same exit may be primary for one service and standby for another.
    // IPs break ties independently of service iteration order.
    let mut best = BTreeMap::new();
    for (hint, source) in observations {
        let (path, rank) = best
            .entry((hint.local, hint.peer))
            .or_insert((hint, source));
        *rank = (*rank).min(source);
        path.from_socket |= hint.from_socket;
    }
    let mut hints: Vec<_> = best.into_values().collect();
    hints.sort_by_key(|(hint, source)| (*source, !hint.nearby));
    hints.into_iter().map(|(hint, _)| hint).collect()
}

#[test]
fn another_interfaces_subnet_does_not_make_a_direct_path_local() {
    let network = Network::test_subnets(&["2001:db8:a::1/64", "2001:db8:b::1/64"]);
    let hint = |ip: &str| {
        DirectHint::from_path(
            &network,
            DirectPath {
                local: Some(ip.parse().unwrap()),
                peer: "[2001:db8:b::2]:13132".parse().unwrap(),
            },
        )
        .unwrap()
    };
    assert!(!hint("2001:db8:a::1").nearby);
    assert!(hint("2001:db8:b::1").nearby);
}

#[test]
fn services_rank_before_control_and_locality_breaks_ties() {
    let via = |peer: &str, nearby| DirectHint {
        local: "192.168.0.2".parse().unwrap(),
        peer: peer.parse().unwrap(),
        nearby,
        from_socket: true,
    };
    let lan = via("192.168.0.3", true);
    let public = via("198.51.100.1", false);
    let backup = via("192.168.0.4", true);
    let control = via("192.168.0.5", true);
    let mut paths = vec![
        (control, Source::Control),
        (lan, Source::Alternate),
        (backup, Source::Alternate),
        (public, Source::Primary),
        (
            DirectHint {
                from_socket: false,
                ..lan
            },
            Source::Primary,
        ),
    ];
    assert_eq!(ranked(paths.clone()), [lan, public, backup, control]);
    paths.reverse();
    assert_eq!(ranked(paths), [lan, public, backup, control]);
}
