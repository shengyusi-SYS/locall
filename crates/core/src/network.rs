//! The local host owns network selection. Peer and service policy never change it.
mod bind;
mod dns;
mod interfaces;

pub(crate) use interfaces::LanInterface;
#[cfg(target_os = "android")]
pub use interfaces::{AndroidNetwork, set_android_networks};
pub use interfaces::{Egress, Interface, InterfaceKind, LocalEgress, NetworkInterfaces};

use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
};

use crate::{CoreError, Node, Settings};
use iroh::{RelayUrl, TransportAddr, dns::DnsResolver};
use tokio::sync::watch;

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
    interfaces: watch::Sender<NetworkInterfaces>,
    relays: RwLock<HashMap<RelayUrl, IpAddr>>,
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

#[derive(PartialEq, Eq)]
pub(crate) enum Change {
    Unchanged,
    Updated,
    Rebind,
}

impl Network {
    pub(crate) async fn new(settings: &Settings) -> crate::Result<Self> {
        let interfaces = NetworkInterfaces::read().await;
        if matches!(&settings.egress, Egress::Interface { .. }) {
            interfaces
                .validate(&settings.egress, settings.tcp.bind)
                .map_err(|_| unavailable())?;
        }
        let routes = Arc::new(Routes {
            policy: settings.egress.clone(),
            bind_ip: settings.tcp.bind.map(|a| a.ip()),
            interfaces: watch::channel(interfaces).0,
            relays: RwLock::default(),
        });
        let scoped = routes.strict()
            || [true, false].into_iter().any(|v4| {
                routes
                    .interfaces
                    .borrow()
                    .select(&routes.policy, v4)
                    .is_some()
            });
        let resolver = scoped.then(|| dns::resolver(routes.clone()));
        Ok(Self { routes, resolver })
    }

    pub(crate) fn constrained(&self) -> bool {
        self.routes.policy != Egress::System
    }

    pub(crate) fn allows_gateway_mapping(&self) -> bool {
        !self.routes.strict()
    }

    pub(crate) fn inventory(&self) -> NetworkInterfaces {
        self.routes.interfaces.borrow().clone()
    }

    pub(crate) async fn refresh(&self) -> Change {
        let next = NetworkInterfaces::read().await;
        let current = self.inventory();
        if next == current {
            return Change::Unchanged;
        }
        // HTTP pools and UDP sockets belong to a particular interface. Replace
        // them only if their actual binding has changed, not for unrelated NICs.
        let rebind = self.constrained()
            && [true, false].iter().any(|&v4| {
                let selected = |list: &NetworkInterfaces| {
                    list.select(&self.routes.policy, v4).map(|nic| {
                        (
                            nic.id.clone(),
                            nic.index,
                            nic.dns.clone(),
                            nic.network_handle,
                        )
                    })
                };
                selected(&current) != selected(&next)
            });
        if rebind {
            return Change::Rebind;
        }
        self.routes.interfaces.send_replace(next);
        if let Some(resolver) = &self.resolver {
            resolver.reset();
        }
        Change::Updated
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
        let list = self.routes.interfaces.borrow();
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

    // Keep interface indices local. A receiver supplies its own zone for link-local IPv6.
    pub(crate) fn listen_sockets(
        &self,
        bound: &[SocketAddr],
        multicast: bool,
    ) -> Vec<(u32, SocketAddr)> {
        let mut sockets = BTreeMap::new();
        for interface in self.lan_interfaces() {
            if interface.prefix == 0 || (multicast && !interface.multicast) {
                continue;
            }
            let ip = interface.ip;
            let Some(socket) = bound.iter().find(|s| {
                s.is_ipv4() == ip.is_ipv4()
                    && (s.ip().is_unspecified() || s.ip() == ip)
                    && s.port() != 0
            }) else {
                continue;
            };
            let slot = sockets
                .entry((interface.index, ip.is_ipv4()))
                .or_insert(SocketAddr::new(ip, socket.port()));
            // Prefer a routable address when the interface also has a link-local one.
            if matches!(slot.ip(), IpAddr::V6(v6) if v6.is_unicast_link_local()) {
                *slot = SocketAddr::new(ip, socket.port());
            }
        }
        sockets
            .into_iter()
            .map(|((index, _), socket)| (index, socket))
            .collect()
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
        let list = self.routes.interfaces.borrow();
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
        let list = self.routes.interfaces.borrow();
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
        let list = self.routes.interfaces.borrow();
        let nic = ip.and_then(|ip| {
            list.interfaces
                .iter()
                .find(|nic| nic.addresses.contains(&ip))
        });
        let fallback_reason =
            if self.routes.policy == Egress::PreferPhysical && !nic.is_some_and(|n| n.physical) {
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
    fn strict(&self) -> bool {
        matches!(self.policy, Egress::Interface { .. })
    }

    fn eligible(&self, list: &NetworkInterfaces, nic: &Interface, v4: bool) -> bool {
        match list.select(&self.policy, v4) {
            Some(selected) => selected.id == nic.id,
            None => !self.strict(),
        }
    }
}
