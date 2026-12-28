//! Only associate a public prefix with an advertiser reported on this link.
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv6Addr,
};

use netdev::ipnet::{IpNet, Ipv6Net};

use crate::{Ipv6PrefixInfo, Ipv6RouterInfo};

pub(super) type Advertised = BTreeMap<Ipv6Addr, BTreeSet<Ipv6Net>>;

pub(super) fn global(ip: Ipv6Addr) -> bool {
    // Global unicast space. Never expose a link-local or ULA prefix here.
    ip.segments()[0] & 0xe000 == 0x2000
}

pub(super) fn associate(
    networks: &[IpNet],
    source: Option<Ipv6Addr>,
    hop: Option<Ipv6Addr>,
    routers: Advertised,
) -> (Option<Ipv6PrefixInfo>, Vec<Ipv6RouterInfo>) {
    let prefix = source_network(networks, source, &routers).map(|network| {
        let next_hop_advertises = hop
            .filter(|ip| ip.is_unicast_link_local())
            .filter(|_| routers.values().any(|nets| nets.contains(&network)))
            .map(|ip| routers.get(&ip).is_some_and(|nets| nets.contains(&network)));
        Ipv6PrefixInfo {
            network: network.to_string(),
            from_socket: source.is_some(),
            next_hop_advertises,
        }
    });
    let routers = routers
        .into_iter()
        .map(|(ip, nets)| Ipv6RouterInfo {
            address: ip.to_string(),
            prefixes: nets.iter().map(ToString::to_string).collect(),
        })
        .collect();
    (prefix, routers)
}

fn source_network(
    networks: &[IpNet],
    source: Option<Ipv6Addr>,
    routers: &Advertised,
) -> Option<Ipv6Net> {
    let assigned = networks.iter().filter_map(|net| match net {
        IpNet::V6(n) if global(n.addr()) => Some(*n),
        _ => None,
    });
    // A temporary address may be reported as /128. Use the advertised
    // prefix or a subnet of this NIC that covers it, never the host address.
    let prefix_of = |ip: Ipv6Addr| {
        routers
            .values()
            .flatten()
            .copied()
            .chain(assigned.clone())
            .filter(|n| (3..128).contains(&n.prefix_len()) && n.contains(&ip))
            .max_by_key(Ipv6Net::prefix_len)
            .map(|n| n.trunc())
    };
    let mut addresses = assigned.clone().map(|net| net.addr());
    if let Some(ip) = source {
        return prefix_of(addresses.find(|addr| *addr == ip)?);
    }
    // A failed dial has no winning socket. Show the interface prefix only
    // when every assigned public address maps to the same known subnet.
    let mut prefixes = addresses.map(prefix_of);
    let first = prefixes.next()??;
    prefixes.all(|net| net == Some(first)).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_the_socket_source_without_guessing_between_prefixes() {
        let links = [
            "2001:db8:a::10/64",
            "2001:db8:a::51/128",
            "2001:db8:b::12/64",
        ]
        .map(|s| s.parse().unwrap());
        let a = "fe80::a".parse().unwrap();
        let b = "fe80::b".parse().unwrap();
        let source = "2001:db8:a::51".parse().unwrap();
        let prefix: Ipv6Net = "2001:db8:a::/64".parse().unwrap();
        let mut routers = Advertised::from([(a, [prefix].into()), (b, BTreeSet::new())]);
        let (info, _) = associate(&links, Some(source), Some(b), routers.clone());
        let info = info.unwrap();
        assert_eq!(info.network, "2001:db8:a::/64");
        assert!(info.from_socket);
        assert_eq!(info.next_hop_advertises, Some(false));
        assert!(
            associate(&links, None, Some(b), routers.clone())
                .0
                .is_none()
        );
        routers.get_mut(&b).unwrap().insert(prefix);
        let (info, _) = associate(&links[..2], None, Some(b), routers);
        let info = info.unwrap();
        assert!(!info.from_socket);
        assert_eq!(info.next_hop_advertises, Some(true));
        let (info, _) = associate(&links, Some(source), Some(a), Advertised::new());
        assert_eq!(info.unwrap().next_hop_advertises, None);
    }
}
