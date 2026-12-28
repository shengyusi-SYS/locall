//! Order TCP addresses before a bounded race, keeping fixed listeners and
//! simultaneous opens on the same address and source selection policy.
use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
};

use super::hints::DirectHint;
use crate::network::Network;

pub(super) const MAX_ADDRESSES: usize = 8;

/// Keep the preferred address first, then cover both families and distinct
/// IPv6 /64s before extra privacy addresses. The /64 is only a scheduling
/// bucket, never evidence of reachability or a shared gateway.
pub(super) fn diverse<T: Copy + Ord>(
    addresses: impl IntoIterator<Item = T>,
    ip: impl Fn(T) -> IpAddr,
) -> Vec<T> {
    let mut seen = BTreeSet::new();
    let mut prefixes = BTreeSet::new();
    let mut first = Vec::new();
    let mut others = Vec::new();
    let mut extra = Vec::new();
    for address in addresses {
        if !seen.insert(address) {
            continue;
        }
        let host = ip(address);
        let distinct = match host {
            IpAddr::V4(_) => true,
            IpAddr::V6(v6) => prefixes.insert(v6.to_bits() >> 64),
        };
        if first.iter().all(|&a| ip(a).is_ipv6() != host.is_ipv6()) {
            first.push(address);
        } else if distinct {
            others.push(address);
        } else {
            extra.push(address);
        }
    }
    first.extend(others);
    first.extend(extra);
    first
}

pub(super) fn fixed_candidates(
    network: &Network,
    answers: impl IntoIterator<Item = SocketAddr>,
) -> Vec<SocketAddr> {
    let sockets = answers.into_iter().filter_map(|a| network.peer_socket(a));
    diverse(sockets, |a| a.ip())
}

pub(super) fn lan(ip: IpAddr) -> bool {
    ip.is_loopback()
        || match ip {
            // Include carrier-grade NAT and overlay addresses (100.64.0.0/10).
            IpAddr::V4(v) => {
                v.is_private() || v.is_link_local() || matches!(v.octets(), [100, 64..=127, _, _])
            }
            IpAddr::V6(v) => v.is_unique_local() || v.is_unicast_link_local(),
        }
}

pub(super) fn in_scope(network: &Network, hints: &[DirectHint], addr: SocketAddr) -> bool {
    !lan(addr.ip())
        || addr.ip().is_loopback()
        || hints.iter().any(|h| h.peer == addr.ip())
        || network.lan_candidate(addr).is_some()
}

/// Listen and punch from the same ordered sources. Only a simultaneous
/// open needs the system address as an explicitly bound socket.
fn sources(
    network: &Network,
    hints: &[DirectHint],
    addr: SocketAddr,
    system: Option<IpAddr>,
) -> Vec<IpAddr> {
    let observed = hints
        .iter()
        .filter(|h| h.peer == addr.ip() && (addr.is_ipv6() || h.from_socket))
        .map(|h| h.local)
        .filter(|ip| network.source_permitted(*ip));
    let others = system
        .into_iter()
        .flat_map(|ip| network.ipv6_alternates(ip));
    diverse(observed.chain(system).chain(others), |ip| ip)
}

pub(super) fn punch_sources(
    network: &Network,
    hints: &[DirectHint],
    addr: SocketAddr,
) -> Vec<IpAddr> {
    sources(network, hints, addr, network.route_source(addr).ok())
}

pub(super) fn listener_sources(
    network: &Network,
    hints: &[DirectHint],
    addr: SocketAddr,
) -> impl Iterator<Item = Option<IpAddr>> + use<> {
    // The default dial needs no route lookup in the common IPv4 case.
    let system = if addr.is_ipv6() || hints.iter().any(|h| h.peer == addr.ip() && h.from_socket) {
        network.route_source(addr).ok()
    } else {
        None
    };
    let extra = sources(network, hints, addr, system);
    std::iter::once(None)
        .chain(
            extra
                .into_iter()
                .filter(move |ip| Some(*ip) != system)
                .map(Some),
        )
        .take(MAX_ADDRESSES)
}

#[test]
fn fixed_address_race_leaves_room_for_other_prefixes_and_ipv4() {
    let preferred: SocketAddr = "[2001:db8:1::4]:13132".parse().unwrap();
    let other = "[2001:db8:2::1]:13132".parse().unwrap();
    let v4 = "192.0.2.1:13132".parse().unwrap();
    let addresses = std::iter::once(preferred)
        .chain((1..=10).map(|n| format!("[2001:db8:1::{n}]:13132").parse().unwrap()))
        .chain([other, v4]);
    let ordered = fixed_candidates(&Network::test_subnets(&[]), addresses);
    assert_eq!(ordered[..3], [preferred, v4, other]);
    assert_eq!(ordered.len(), 12);
}

#[test]
fn ipv4_listener_only_adds_observed_sources_for_this_destination() {
    let network = Network::test_subnets(&["192.0.2.1/24", "192.0.2.2/24", "192.0.2.3/24"]);
    let addr: SocketAddr = "198.51.100.1:13132".parse().unwrap();
    let mapped = DirectHint {
        peer: addr.ip(),
        local: "192.0.2.2".parse().unwrap(),
        from_socket: true,
        nearby: false,
    };
    let hints = [
        mapped,
        mapped,
        DirectHint {
            local: "192.0.2.8".parse().unwrap(),
            ..mapped
        },
        DirectHint {
            peer: "198.51.100.2".parse().unwrap(),
            local: "192.0.2.1".parse().unwrap(),
            ..mapped
        },
        DirectHint {
            from_socket: false,
            local: "192.0.2.3".parse().unwrap(),
            ..mapped
        },
    ];
    assert_eq!(
        listener_sources(&network, &hints, addr).collect::<Vec<_>>(),
        [None, Some(mapped.local)]
    );
    assert_eq!(
        sources(&network, &hints, addr, Some(mapped.local)),
        [mapped.local]
    );
}
