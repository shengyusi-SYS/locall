use super::*;
use netdev::{interface::types::InterfaceType as Type, ipnet::IpNet};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Egress {
    #[default]
    System,
    PreferPhysical {
        #[serde(default = "default_cellular", skip_serializing_if = "Option::is_none")]
        cellular: Option<CellularPolicy>,
    },
    Interface {
        interface_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CellularPolicy {
    Fallback,
    Auto,
    Never,
}

fn default_cellular() -> Option<CellularPolicy> {
    cfg!(target_os = "android").then_some(CellularPolicy::Fallback)
}

impl Egress {
    /// A system fallback could bypass a pinned interface or use mobile data.
    pub fn requires_binding(&self) -> bool {
        matches!(
            self,
            Self::Interface { .. }
                | Self::PreferPhysical {
                    cellular: Some(CellularPolicy::Fallback | CellularPolicy::Never),
                }
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceKind {
    Ethernet,
    Wifi,
    Cellular,
    Virtual,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LocalEgress {
    pub kind: InterfaceKind,
    /// A direct socket whose local and remote addresses share the exit's subnet.
    pub on_lan: bool,
    pub interface_id: Option<String>,
    pub name: Option<String>,
    pub fallback_reason: Option<String>,
}

impl LocalEgress {
    pub fn identity(&self) -> Option<(&str, InterfaceKind)> {
        self.interface_id.as_deref().map(|id| (id, self.kind))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Interface {
    pub id: String,
    pub name: String,
    pub kind: InterfaceKind,
    #[schema(value_type = Vec<String>)]
    pub addresses: Vec<IpAddr>,
    #[serde(skip)]
    pub(super) device: String,
    #[serde(skip)]
    pub(super) index: u32,
    #[serde(skip)]
    pub(super) network_handle: Option<u64>,
    #[serde(skip)]
    pub(super) networks: Vec<IpNet>,
    #[serde(skip)]
    pub(super) dns: Vec<IpAddr>,
    #[serde(skip)]
    pub(super) multicast: bool,
    #[serde(skip)]
    pub(super) physical: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NetworkInterfaces {
    pub supported_modes: Vec<String>,
    pub supports_cellular_policy: bool,
    pub scope: Vec<String>,
    pub interfaces: Vec<Interface>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LanInterface {
    pub ip: IpAddr,
    pub prefix: u8,
    pub multicast: bool,
    pub index: u32,
}

#[cfg(target_os = "android")]
pub struct AndroidNetwork {
    pub device: String,
    pub handle: u64,
    pub kind: InterfaceKind,
    pub dns: Vec<IpAddr>,
    pub preferred: bool,
}

#[cfg(target_os = "android")]
static ANDROID_NETWORKS: RwLock<Vec<AndroidNetwork>> = RwLock::new(Vec::new());

/// Updated by ConnectivityManager before notifying the node of a route change.
#[cfg(target_os = "android")]
pub fn set_android_networks(networks: Vec<AndroidNetwork>) {
    *ANDROID_NETWORKS.write().unwrap() = networks;
}

#[cfg(target_os = "android")]
fn android_interfaces(mut interfaces: Vec<Interface>) -> Vec<Interface> {
    let networks = ANDROID_NETWORKS.read().unwrap();
    for nic in &mut interfaces {
        let active = networks.iter().find(|n| n.device == nic.device);
        if let Some(n) = active {
            nic.network_handle = Some(n.handle);
            nic.dns.clone_from(&n.dns);
            nic.kind = n.kind;
        }
        nic.physical = active.is_some()
            && matches!(
                nic.kind,
                InterfaceKind::Ethernet | InterfaceKind::Wifi | InterfaceKind::Cellular
            );
    }
    interfaces.sort_by_key(|nic| {
        let preferred = networks
            .iter()
            .any(|n| n.device == nic.device && n.preferred);
        (!preferred, nic.kind == InterfaceKind::Cellular)
    });
    interfaces
}

impl Interface {
    fn binding_key(&self) -> (&str, u32, Option<u64>) {
        (&self.id, self.index, self.network_handle)
    }

    fn has_family(&self, v4: bool) -> bool {
        self.addresses.iter().any(|ip| ip.is_ipv4() == v4)
    }

    #[cfg(windows)]
    pub(super) fn source(&self, v4: bool) -> Option<IpAddr> {
        self.addresses.iter().copied().find(|a| {
            a.is_ipv4() == v4 && !matches!(a,IpAddr::V6(ip) if ip.is_unicast_link_local())
        })
    }
}

impl NetworkInterfaces {
    pub(super) async fn read() -> Self {
        tokio::task::spawn_blocking(|| {
            let mut devices = netdev::get_interfaces();
            devices.retain(|d| {
                d.is_up() && !d.is_loopback() && (!d.ipv4.is_empty() || !d.ipv6.is_empty())
            });
            devices.sort_by_key(|d| (!d.default, d.gateway.is_none(), d.index));
            let interfaces = devices
                .into_iter()
                .map(|nic| {
                    let physical = nic.is_physical();
                    let kind = match nic.if_type {
                        Type::Wireless80211 | Type::PeerToPeerWireless => InterfaceKind::Wifi,
                        Type::Wwan | Type::Wwanpp | Type::Wwanpp2 | Type::Wman => {
                            InterfaceKind::Cellular
                        }
                        Type::Tunnel | Type::ProprietaryVirtual | Type::Bridge => {
                            InterfaceKind::Virtual
                        }
                        _ if nic.is_tun() => InterfaceKind::Virtual,
                        Type::Ethernet
                        | Type::FastEthernetT
                        | Type::FastEthernetFx
                        | Type::GigabitEthernet
                            if physical =>
                        {
                            InterfaceKind::Ethernet
                        }
                        Type::Ethernet if !physical => InterfaceKind::Virtual,
                        _ => InterfaceKind::Unknown,
                    };
                    // Use the OS device identity, never a recycled interface index or a current IP.
                    let key = if cfg!(windows) {
                        nic.name.clone()
                    } else {
                        format!("{}:{:?}:{:?}", nic.name, nic.if_type, nic.mac_addr)
                    };
                    let id = blake3::hash(key.as_bytes()).to_hex()[..16].to_owned();
                    let networks: Vec<_> = nic
                        .ip_addrs_with_prefix()
                        .into_iter()
                        .filter(|n| {
                            let ip = n.addr();
                            !ip.is_unspecified() && !ip.is_multicast() && !ip.is_loopback()
                        })
                        .collect();
                    Interface {
                        id,
                        name: nic
                            .friendly_name
                            .clone()
                            .unwrap_or_else(|| nic.name.clone()),
                        kind,
                        addresses: networks.iter().map(IpNet::addr).collect(),
                        networks,
                        network_handle: None,
                        index: nic.index,
                        multicast: nic.is_multicast(),
                        physical: physical && kind != InterfaceKind::Virtual,
                        device: nic.name,
                        dns: nic.dns_servers,
                    }
                })
                .filter(|i| !i.addresses.is_empty())
                .collect();
            Self::new(interfaces)
        })
        .await
        .unwrap_or_else(|_| Self::new(vec![]))
    }

    fn new(interfaces: Vec<Interface>) -> Self {
        #[cfg(target_os = "android")]
        let interfaces = android_interfaces(interfaces);
        let mut supported_modes = vec!["system".into()];
        let mut scope = vec![];
        if cfg!(any(
            target_os = "linux",
            target_vendor = "apple",
            target_os = "android",
            windows
        )) {
            supported_modes.push("prefer_physical".into());
            scope.extend(["udp".into(), "tcp".into(), "lan".into()]);
            if cfg!(any(target_os = "linux", target_vendor = "apple")) {
                scope.push("infrastructure".into());
                if !cfg!(target_os = "ios") {
                    supported_modes.push("interface".into());
                }
            }
        }
        Self {
            supported_modes,
            supports_cellular_policy: cfg!(target_os = "android"),
            scope,
            interfaces,
        }
    }

    pub(crate) fn validate(&self, policy: &Egress, bind: Option<SocketAddr>) -> crate::Result<()> {
        let mode = match policy {
            Egress::System => return Ok(()),
            Egress::PreferPhysical { cellular } => {
                if cellular.is_some() && !self.supports_cellular_policy {
                    return Err(CoreError::invalid(
                        "Mobile data settings are unavailable on this host",
                    ));
                }
                "prefer_physical"
            }
            Egress::Interface { interface_id } => {
                let nic = self
                    .interfaces
                    .iter()
                    .find(|i| &i.id == interface_id)
                    .ok_or_else(|| {
                        crate::CoreError::invalid("Select an available network interface")
                    })?;
                if bind.is_some_and(|b| !nic.addresses.contains(&b.ip())) {
                    return Err(crate::CoreError::invalid(
                        "The TCP bind address belongs to another interface",
                    ));
                }
                "interface"
            }
        };
        if !self.supported_modes.iter().any(|m| m == mode) {
            return Err(crate::CoreError::invalid(
                "Network selection is unavailable on this host",
            ));
        }
        Ok(())
    }

    pub(super) fn change(&self, next: &Self, policy: &Egress) -> Change {
        if next.waiting(policy) {
            return Change::Unavailable;
        }
        if self == next {
            return Change::Unchanged;
        }
        let mut change = Change::Unchanged;
        for v4 in [true, false] {
            let before = self.binding(policy, v4);
            let after = next.binding(policy, v4);
            if before.map(Interface::binding_key) != after.map(Interface::binding_key) {
                return Change::Rebind;
            }
            // With no binding the system chooses the route. On a bound
            // network, ignore changes to other interfaces or their order.
            if before.is_none() || before != after {
                change = Change::Updated;
            }
        }
        change
    }

    // A mobile network is one Android Network handle for both families.
    // An IPv4-only Wi-Fi network must not silently send IPv6 over cellular.
    fn mobile_network(&self, policy: CellularPolicy) -> Option<&Interface> {
        let mut physical = self.interfaces.iter().filter(|nic| nic.physical);
        match policy {
            CellularPolicy::Auto => physical.next(),
            CellularPolicy::Never => physical.find(|n| n.kind != InterfaceKind::Cellular),
            // Android's preferred physical network is first. Preserve that
            // order within each class, even behind a VPN.
            CellularPolicy::Fallback => physical.min_by_key(|n| n.kind == InterfaceKind::Cellular),
        }
    }

    pub(super) fn binding(&self, policy: &Egress, v4: bool) -> Option<&Interface> {
        match policy {
            Egress::System => None,
            Egress::PreferPhysical {
                cellular: Some(policy),
            } => self.mobile_network(*policy),
            Egress::PreferPhysical { cellular: None } => self
                .interfaces
                .iter()
                .find(|nic| nic.physical && nic.has_family(v4)),
            Egress::Interface { interface_id } => {
                self.interfaces.iter().find(|nic| &nic.id == interface_id)
            }
        }
    }

    pub(super) fn select(&self, policy: &Egress, v4: bool) -> Option<&Interface> {
        self.binding(policy, v4).filter(|nic| nic.has_family(v4))
    }

    pub(super) fn waiting(&self, policy: &Egress) -> bool {
        policy.requires_binding() && self.binding(policy, true).is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(kind: InterfaceKind, id: u32, ip: IpAddr) -> Interface {
        Interface {
            id: id.to_string(),
            name: format!("{kind:?}"),
            kind,
            addresses: vec![ip],
            device: format!("nic{id}"),
            index: id,
            network_handle: Some(u64::from(id)),
            networks: vec![],
            dns: vec![],
            multicast: true,
            physical: true,
        }
    }

    impl Network {
        fn test_links(interfaces: Vec<Interface>) -> Self {
            Self::from_interfaces(
                &Settings::default(),
                NetworkInterfaces {
                    interfaces,
                    supported_modes: vec![],
                    supports_cellular_policy: false,
                    scope: vec![],
                },
            )
            .unwrap()
        }

        pub(crate) fn test_subnets(subnets: &[&str]) -> Self {
            Self::test_links(
                subnets
                    .iter()
                    .enumerate()
                    .map(|(i, subnet)| {
                        let net = subnet.parse::<IpNet>().unwrap();
                        let mut nic = link(InterfaceKind::Wifi, i as u32 + 1, net.addr());
                        nic.networks.push(net);
                        nic
                    })
                    .collect(),
            )
        }
    }

    #[test]
    fn tcp_alternates_stay_on_the_routed_interface_and_match_the_listener() {
        let mut wifi = link(InterfaceKind::Wifi, 1, "2001:db8::1".parse().unwrap());
        let primary = wifi.addresses[0];
        let alternate = "2001:db8::2".parse::<IpAddr>().unwrap();
        wifi.addresses.extend([
            alternate,
            "fd00::1".parse().unwrap(),
            "fe80::1".parse().unwrap(),
        ]);
        wifi.networks = wifi
            .addresses
            .iter()
            .map(|ip| IpNet::new(*ip, 64).unwrap())
            .collect();
        let cell = link(InterfaceKind::Cellular, 2, "2001:db8::3".parse().unwrap());
        let network = Network::test_links(vec![wifi, cell]);

        assert_eq!(network.ipv6_alternates(primary), [alternate]);
        let wildcard = ["[::]:13132".parse().unwrap()];
        let extra = SocketAddr::new(alternate, 13132);
        assert!(network.tcp_addresses(&wildcard).contains(&extra));
        assert_eq!(network.tcp_addresses(&[extra]), [extra]);
        assert_eq!(network.listen_sockets(&wildcard, true).len(), 1);
    }

    #[test]
    fn mobile_policy_uses_one_network_across_address_families_and_rank_changes() {
        let wifi = link(InterfaceKind::Wifi, 1, "192.168.1.7".parse().unwrap());
        let cell = link(InterfaceKind::Cellular, 2, "2001:db8::1".parse().unwrap());
        let mut list = NetworkInterfaces {
            interfaces: vec![wifi, cell],
            supports_cellular_policy: true,
            supported_modes: vec!["prefer_physical".into()],
            scope: vec![],
        };
        let policy = |p| Egress::PreferPhysical { cellular: Some(p) };
        let fallback = policy(CellularPolicy::Fallback);
        let never = policy(CellularPolicy::Never);
        let mut ranked = list.clone();
        ranked.interfaces.swap(0, 1);
        assert_eq!(list.change(&ranked, &fallback), Change::Unchanged);
        assert_eq!(list.change(&ranked, &never), Change::Unchanged);
        assert_eq!(
            list.change(&ranked, &policy(CellularPolicy::Auto)),
            Change::Rebind
        );
        assert_eq!(
            ranked.binding(&fallback, false).unwrap().kind,
            InterfaceKind::Wifi
        );
        assert!(ranked.select(&fallback, false).is_none());

        list.interfaces[0]
            .addresses
            .push("2001:db8::2".parse().unwrap());
        assert_eq!(ranked.change(&list, &fallback), Change::Updated);
        ranked.interfaces[1].network_handle = Some(3);
        assert_eq!(list.change(&ranked, &fallback), Change::Rebind);

        list.interfaces.remove(0);
        assert_eq!(ranked.change(&list, &fallback), Change::Rebind);
        assert_eq!(
            list.select(&fallback, false).unwrap().kind,
            InterfaceKind::Cellular
        );
        assert_eq!(ranked.change(&list, &never), Change::Unavailable);
        assert_eq!(list.change(&ranked, &never), Change::Rebind);
    }
}
