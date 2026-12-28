//! The local host owns network selection. Peer and service policy never change it.
mod bind;
mod dns;
mod gateway;
mod interfaces;

#[cfg(any(target_os = "android", target_os = "ios"))]
pub use gateway::set_mobile_gateways;
pub(crate) use gateway::{Ipv6Target, RouteWatch};
pub(crate) use interfaces::LanInterface;
#[cfg(target_os = "android")]
pub use interfaces::{AndroidNetwork, set_android_networks};
pub use interfaces::{
    CellularPolicy, Egress, Interface, InterfaceKind, LocalEgress, NetworkInterfaces,
};

use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
};

use crate::{CoreError, Node, Settings};
use iroh::{RelayUrl, TransportAddr, dns::DnsResolver};

#[derive(Debug, Clone)]
pub(crate) struct Network {
    routes: Arc<Routes>,
    resolver: Option<DnsResolver>,
}

/// Cloned into socket hooks and DNS. Holds no reference to the endpoint or resolver.
#[derive(Debug)]
struct Routes {
    policy: Egress,
    bind_ip: Option<IpAddr>,
    interfaces: RwLock<NetworkInterfaces>,
    relays: RwLock<HashMap<RelayUrl, IpAddr>>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    advertisements: gateway::Advertisements,
}

pub(crate) fn unavailable() -> CoreError {
    CoreError::new(
        "EGRESS_UNAVAILABLE",
        "Selected network unavailable. Reconnect it or choose another network",
    )
}

impl Node {
    pub async fn network_interfaces(&self) -> NetworkInterfaces {
        if let Some(current) = self.inner.runtime.read().await.as_ref() {
            return current.network.inventory();
        }
        NetworkInterfaces::read().await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Unchanged,
    Updated,
    Rebind,
    Unavailable,
}

impl Network {
    pub(crate) async fn new(settings: &Settings) -> Option<Self> {
        Self::from_interfaces(settings, NetworkInterfaces::read().await)
    }

    fn from_interfaces(settings: &Settings, interfaces: NetworkInterfaces) -> Option<Self> {
        if interfaces.waiting(&settings.egress) {
            return None;
        }
        let routes = Arc::new(Routes {
            policy: settings.egress.clone(),
            bind_ip: settings.tcp.bind.map(|a| a.ip()),
            interfaces: RwLock::new(interfaces),
            relays: RwLock::default(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            advertisements: gateway::Advertisements::default(),
        });
        // Install the hooks even if the requested network comes up after startup.
        let resolver = (routes.policy != Egress::System).then(|| dns::resolver(routes.clone()));
        Some(Self { routes, resolver })
    }

    pub(crate) fn constrained(&self) -> bool {
        self.routes.policy != Egress::System
    }

    pub(crate) fn accepts_source(&self, ip: IpAddr) -> bool {
        !self.routes.strict() || self.source_permitted(ip)
    }

    pub(crate) fn allows_gateway_mapping(&self) -> bool {
        !self.routes.strict()
    }

    pub(crate) fn inventory(&self) -> NetworkInterfaces {
        self.routes.interfaces().clone()
    }

    pub(crate) fn mobile_network(&self) -> Option<InterfaceKind> {
        match &self.routes.policy {
            Egress::PreferPhysical { cellular: Some(_) } => self
                .routes
                .interfaces()
                .binding(&self.routes.policy, true)
                .map(|nic| nic.kind),
            _ => None,
        }
    }

    pub(crate) async fn refresh(&self) -> Change {
        let next = NetworkInterfaces::read().await;
        let change = {
            let mut current = self.routes.interfaces.write().unwrap();
            let change = current.change(&next, &self.routes.policy);
            *current = next;
            change
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if change != Change::Unchanged {
            self.routes.advertisements.clear();
        }
        // iroh resets the shared resolver itself on a socket rebind.
        if change == Change::Updated
            && let Some(resolver) = &self.resolver
        {
            resolver.reset();
        }
        change
    }

    pub(crate) async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        if let Ok(ip) = host.parse() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        let Some(resolver) = &self.resolver else {
            return tokio::net::lookup_host((host, port))
                .await
                .map(Iterator::collect);
        };
        let ips = resolver
            .lookup_ipv4_ipv6(host, iroh::dns::DNS_TIMEOUT)
            .await
            .map_err(io::Error::other)?;
        Ok(ips.map(|ip| SocketAddr::new(ip, port)).collect())
    }

    pub(crate) fn ips(&self) -> Vec<IpAddr> {
        self.lan_interfaces()
            .into_iter()
            .map(|nic| nic.ip)
            .filter(|ip| !matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local()))
            .collect()
    }

    pub(crate) fn lan_interfaces(&self) -> Vec<LanInterface> {
        let list = self.routes.interfaces();
        let mut interfaces = Vec::new();
        for nic in &list.interfaces {
            for net in &nic.networks {
                if self.routes.eligible(&list, nic, net.addr().is_ipv4()) {
                    interfaces.push(LanInterface {
                        ip: net.addr(),
                        prefix: net.prefix_len(),
                        index: nic.index,
                        multicast: nic.multicast,
                    });
                }
            }
        }
        interfaces
    }

    // Stable and temporary addresses can share an exit. Restrict fallback
    // sources to the selected interface and the same address scope.
    pub(crate) fn ipv6_alternates(&self, primary: IpAddr) -> Vec<IpAddr> {
        let IpAddr::V6(v6) = primary else {
            return Vec::new();
        };
        if v6.is_unicast_link_local() || v6.is_loopback() {
            return Vec::new();
        }
        let list = self.routes.interfaces();
        let Some(nic) = list.interfaces.iter().find(|nic| {
            nic.addresses.contains(&primary) && self.routes.eligible(&list, nic, false)
        }) else {
            return Vec::new();
        };
        nic.addresses
            .iter()
            .copied()
            .filter(|&ip| {
                let IpAddr::V6(other) = ip else { return false };
                other != v6
                    && !other.is_unicast_link_local()
                    && other.is_unique_local() == v6.is_unique_local()
            })
            .collect()
    }

    // Keep interface indices local. A receiver supplies its own zone for link-local IPv6.
    fn bound_addresses<'a>(
        &self,
        bound: &'a [SocketAddr],
    ) -> impl Iterator<Item = (LanInterface, SocketAddr)> + 'a {
        self.lan_interfaces()
            .into_iter()
            .filter_map(move |interface| {
                let ip = interface.ip;
                let socket = bound.iter().find(|s| {
                    s.is_ipv4() == ip.is_ipv4()
                        && (s.ip().is_unspecified() || s.ip() == ip)
                        && s.port() != 0
                })?;
                Some((interface, SocketAddr::new(ip, socket.port())))
            })
    }

    pub(crate) fn listen_sockets(
        &self,
        bound: &[SocketAddr],
        multicast: bool,
    ) -> Vec<(u32, SocketAddr)> {
        let mut sockets = BTreeMap::new();
        for (interface, socket) in self.bound_addresses(bound) {
            if interface.prefix == 0 || (multicast && !interface.multicast) {
                continue;
            }
            let slot = sockets
                .entry((interface.index, socket.is_ipv4()))
                .or_insert(socket);
            // Prefer a routable address when the interface also has a link-local one.
            if matches!(slot.ip(), IpAddr::V6(v6) if v6.is_unicast_link_local()) {
                *slot = socket;
            }
        }
        sockets
            .into_iter()
            .map(|((index, _), socket)| (index, socket))
            .collect()
    }

    /// Offer one address per interface/family first. Keep other routable
    /// IPv6 addresses for TCP without growing LAN invitations or mDNS.
    pub(crate) fn tcp_addresses(&self, bound: &[SocketAddr]) -> Vec<SocketAddr> {
        let mut addresses = Vec::new();
        for (_, addr) in self.listen_sockets(bound, false) {
            if !addresses.contains(&addr) {
                addresses.push(addr);
            }
        }
        for (_, addr) in self.bound_addresses(bound) {
            if addr.is_ipv6() && crate::node::is_unicast(addr) && !addresses.contains(&addr) {
                addresses.push(addr);
            }
        }
        addresses
    }

    pub(crate) fn listen_addresses(&self, sockets: &[SocketAddr]) -> Vec<String> {
        let mut addresses: Vec<_> = self
            .listen_sockets(sockets, false)
            .into_iter()
            .map(|(_, socket)| socket.to_string())
            .collect();
        addresses.sort_unstable();
        addresses.dedup();
        addresses
    }

    pub(crate) fn lan_candidate(&self, mut addr: SocketAddr) -> Option<SocketAddr> {
        let ip = addr.ip();
        if addr.port() == 0 || ip.is_unspecified() || ip.is_multicast() || ip.is_loopback() {
            return None;
        }
        let list = self.routes.interfaces();
        let mut eligible = list.interfaces.iter().filter(|nic| {
            self.routes.eligible(&list, nic, ip.is_ipv4())
                && nic
                    .networks
                    .iter()
                    .any(|n| n.prefix_len() > 0 && n.contains(&ip))
        });
        if let SocketAddr::V6(v6) = &mut addr
            && v6.ip().is_unicast_link_local()
        {
            let zone = v6.scope_id();
            let mut indices = eligible
                .map(|n| n.index)
                .filter(|i| *i != 0 && (zone == 0 || zone == *i));
            let index = indices.next()?;
            if indices.next().is_some() {
                return None;
            }
            v6.set_scope_id(index);
        } else {
            eligible.next()?;
        }
        Some(addr)
    }

    pub(crate) fn peer_socket(&self, addr: SocketAddr) -> Option<SocketAddr> {
        if matches!(addr.ip(), IpAddr::V6(ip) if ip.is_unicast_link_local()) {
            self.lan_candidate(addr)
        } else {
            crate::node::is_unicast(addr).then_some(addr)
        }
    }

    pub(crate) fn source_permitted(&self, ip: IpAddr) -> bool {
        let list = self.routes.interfaces();
        if ip.is_loopback() {
            return !self.routes.strict();
        }
        list.interfaces.iter().any(|nic| {
            nic.addresses.contains(&ip)
                && (self.routes.eligible(&list, nic, ip.is_ipv4())
                    || (!self.routes.strict() && self.routes.bind_ip == Some(ip)))
        })
    }

    pub(crate) fn local_egress(
        &self,
        local: Option<IpAddr>,
        remote: &TransportAddr,
    ) -> LocalEgress {
        let ip = match remote {
            TransportAddr::Relay(url) => self.routes.relays.read().unwrap().get(url).copied(),
            TransportAddr::Ip(addr) => local
                .filter(|ip| !ip.is_unspecified())
                .or_else(|| self.route_source(*addr).ok()),
            _ => local,
        };
        let list = self.routes.interfaces();
        let nic = ip.and_then(|ip| {
            list.interfaces
                .iter()
                .find(|nic| nic.addresses.contains(&ip))
        });
        let fallback_reason = if matches!(self.routes.policy, Egress::PreferPhysical { .. })
            && !nic.is_some_and(|n| n.physical)
        {
            ip.map(|ip| {
                if list.select(&self.routes.policy, ip.is_ipv4()).is_none() {
                    "no_physical_network".to_string()
                } else {
                    "system_route".to_string()
                }
            })
        } else {
            None
        };
        let on_lan = matches!(remote, TransportAddr::Ip(addr) if nic.is_some_and(|nic| {
            let zone_matches = !matches!(addr, SocketAddr::V6(v6) if v6.scope_id() != 0 && v6.scope_id() != nic.index);
            zone_matches && nic.networks.iter().any(|net| {
                Some(net.addr()) == ip && net.prefix_len() != 0 && net.addr() != addr.ip()
                    && net.contains(&addr.ip())
            })
        }));
        LocalEgress {
            on_lan,
            kind: nic.map(|nic| nic.kind).unwrap_or_default(),
            name: nic.map(|nic| nic.name.clone()),
            interface_id: nic.map(|nic| nic.id.clone()),
            fallback_reason,
        }
    }
}

impl Routes {
    fn interfaces(&self) -> std::sync::RwLockReadGuard<'_, NetworkInterfaces> {
        self.interfaces.read().unwrap()
    }

    fn strict(&self) -> bool {
        self.policy.requires_binding()
    }

    fn eligible(&self, list: &NetworkInterfaces, nic: &Interface, v4: bool) -> bool {
        match list.select(&self.policy, v4) {
            Some(selected) => selected.id == nic.id,
            None => !self.strict(),
        }
    }
}
