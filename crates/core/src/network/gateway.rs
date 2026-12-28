//! Read the OS decision for a destination. No route installation or packet probes.
//! A phone can report its network's routers without identifying the selected one.

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod advertisements;
mod prefix;
use super::Network;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use advertisements::Advertisements;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv6Addr},
};

/// These addresses stay in memory. Only the public network portion of the
/// observed source can be returned to a management client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ipv6Target {
    pub peer: Ipv6Addr,
    local: Option<Ipv6Addr>,
}

impl Ipv6Target {
    pub(crate) fn new(peer: IpAddr, local: Option<IpAddr>) -> Option<Self> {
        let IpAddr::V6(peer) = peer else { return None };
        if peer.is_loopback() || peer.is_unicast_link_local() {
            return None;
        }
        let local = match local {
            Some(IpAddr::V6(ip)) if !ip.is_unspecified() => Some(ip),
            _ => None,
        };
        Some(Self { peer, local })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ipv6Route {
    index: u32,
    next_hop: Option<Ipv6Addr>,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    gateways: Vec<Ipv6Addr>,
}

/// Only a change between two successful lookups can shorten retry backoff.
/// A missing result (e.g. during a handover) keeps the last known route.
#[derive(Default)]
pub(crate) struct RouteWatch(BTreeMap<Ipv6Addr, Ipv6Route>);

impl RouteWatch {
    pub(crate) async fn changes(
        &mut self,
        network: &Network,
        targets: BTreeSet<Ipv6Addr>,
    ) -> BTreeSet<Ipv6Addr> {
        self.0.retain(|ip, _| targets.contains(ip));
        self.observe(network.ipv6_routes(targets).await)
    }

    fn observe(&mut self, routes: BTreeMap<Ipv6Addr, Ipv6Route>) -> BTreeSet<Ipv6Addr> {
        let mut changed = BTreeSet::new();
        for (ip, route) in routes {
            if self.0.get(&ip).is_some_and(|old| old != &route) {
                changed.insert(ip);
            }
            self.0.insert(ip, route);
        }
        changed
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
static MOBILE_GATEWAYS: std::sync::RwLock<BTreeMap<String, Vec<Ipv6Addr>>> =
    std::sync::RwLock::new(BTreeMap::new());

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn set_mobile_gateways(mut gateways: BTreeMap<String, Vec<Ipv6Addr>>) {
    for addresses in gateways.values_mut() {
        addresses.sort_unstable();
        addresses.dedup();
    }
    *MOBILE_GATEWAYS.write().unwrap() = gateways;
}

impl Network {
    /// Enrich only the open detail view. A route lookup does not enumerate
    /// default routers, which may also change without an interface event.
    pub(crate) async fn ipv6_route_info(
        &self,
        targets: Vec<Ipv6Target>,
    ) -> Option<crate::Ipv6RouteInfo> {
        if targets.is_empty() {
            return None;
        }
        let network = self.clone();
        let (target, route, interface, count) = tokio::task::spawn_blocking(move || {
            let routes = network.lookup_routes(targets.iter().map(|t| t.peer).collect());
            let (target, route) = targets
                .into_iter()
                .find_map(|target| routes.get(&target.peer).map(|route| (target, route)))?;
            let interface = network
                .routes
                .interfaces()
                .interfaces
                .iter()
                .find(|nic| nic.index == route.index)?
                .clone();
            #[cfg(any(target_os = "android", target_os = "ios"))]
            let count = route.gateways.len();
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let count = netdev::get_interfaces()
                .into_iter()
                .find(|nic| nic.index == route.index)
                .and_then(|nic| nic.gateway)
                .map_or(0, |gateway| gateway.ipv6.len());
            Some((target, route.clone(), interface, count))
        })
        .await
        .ok()??;

        let mut info = crate::Ipv6RouteInfo {
            interface: interface.name.clone(),
            gateway_count: (count > 0).then_some(count),
            next_hop: route.next_hop.map(|ip| ip.to_string()),
            prefix: None,
            routers: Vec::new(),
        };
        if prefix::global(target.peer) {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let routers = self.routes.advertisements.read(&interface).await;
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let routers = BTreeMap::new();
            (info.prefix, info.routers) =
                prefix::associate(&interface.networks, target.local, route.next_hop, routers);
        }
        Some(info)
    }

    async fn ipv6_routes(&self, targets: BTreeSet<Ipv6Addr>) -> BTreeMap<Ipv6Addr, Ipv6Route> {
        if targets.is_empty() {
            return BTreeMap::new();
        }
        let network = self.clone();
        tokio::task::spawn_blocking(move || network.lookup_routes(targets))
            .await
            .unwrap_or_default()
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn lookup_routes(&self, targets: BTreeSet<Ipv6Addr>) -> BTreeMap<Ipv6Addr, Ipv6Route> {
        let Ok(mut os) = routex::Handle::new() else {
            return BTreeMap::new();
        };
        let scope = self
            .routes
            .interfaces()
            .select(&self.routes.policy, false)
            .map(|nic| nic.index);
        targets
            .into_iter()
            .filter_map(|ip| {
                let mut query = routex::Route::new(IpAddr::V6(ip), 128);
                #[cfg(target_os = "macos")]
                {
                    query.scope_ifindex = scope;
                }
                #[cfg(not(target_os = "macos"))]
                {
                    query.ifindex = scope;
                }
                let route = os.get_route(&query).ok()?;
                let index = route.ifindex?;
                if scope.is_some_and(|bound| bound != index) {
                    return None;
                }
                let next_hop = match route.gateway {
                    // Darwin can embed the scope index in a link-local sockaddr.
                    #[cfg(target_os = "macos")]
                    Some(IpAddr::V6(hop)) if hop.is_unicast_link_local() => {
                        let mut octets = hop.octets();
                        octets[2..4].fill(0);
                        Some(Ipv6Addr::from(octets))
                    }
                    Some(IpAddr::V6(hop)) if !hop.is_unspecified() => Some(hop),
                    _ => None,
                };
                Some((ip, Ipv6Route { index, next_hop }))
            })
            .collect()
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn lookup_routes(&self, targets: BTreeSet<Ipv6Addr>) -> BTreeMap<Ipv6Addr, Ipv6Route> {
        let interfaces = self.inventory();
        let routers = MOBILE_GATEWAYS.read().unwrap();
        targets
            .into_iter()
            .filter_map(|ip| {
                let local = self.route_source((ip, 1).into()).ok()?;
                let nic = interfaces
                    .interfaces
                    .iter()
                    .find(|nic| nic.addresses.contains(&local))?;
                let gateways = routers.get(&nic.device)?.clone();
                Some((
                    ip,
                    Ipv6Route {
                        index: nic.index,
                        next_hop: None,
                        gateways,
                    },
                ))
            })
            .collect()
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        windows
    )))]
    fn lookup_routes(&self, _: BTreeSet<Ipv6Addr>) -> BTreeMap<Ipv6Addr, Ipv6Route> {
        BTreeMap::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_interface_router_change_only_wakes_the_affected_destination_once() {
        let a = "2001:db8::1".parse().unwrap();
        let b = "2001:db8::2".parse().unwrap();
        let via = |gateway: &str| Ipv6Route {
            index: 4,
            next_hop: Some(gateway.parse().unwrap()),
            #[cfg(any(target_os = "android", target_os = "ios"))]
            gateways: vec![],
        };
        let mut watch = RouteWatch::default();
        let initial = [(a, via("fe80::1")), (b, via("fe80::1"))].into();
        assert!(watch.observe(initial).is_empty());
        assert!(watch.observe(BTreeMap::new()).is_empty());
        let next = BTreeMap::from([(a, via("fe80::2")), (b, via("fe80::1"))]);
        assert_eq!(watch.observe(next.clone()), [a].into());
        assert!(watch.observe(next).is_empty());
    }
}
