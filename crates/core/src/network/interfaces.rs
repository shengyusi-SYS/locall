use super::*;
use netdev::{interface::types::InterfaceType as Type, ipnet::IpNet};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Egress {
    #[default]
    System,
    PreferPhysical,
    Interface {
        interface_id: String,
    },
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
            scope,
            interfaces,
        }
    }

    pub(crate) fn validate(&self, policy: &Egress, bind: Option<SocketAddr>) -> crate::Result<()> {
        let mode = match policy {
            Egress::System => return Ok(()),
            Egress::PreferPhysical => "prefer_physical",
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

    pub(super) fn select(&self, policy: &Egress, v4: bool) -> Option<&Interface> {
        self.interfaces.iter().find(|nic| match policy {
            Egress::System => false,
            Egress::PreferPhysical => {
                nic.physical && nic.addresses.iter().any(|ip| ip.is_ipv4() == v4)
            }
            Egress::Interface { interface_id } => {
                &nic.id == interface_id && nic.addresses.iter().any(|ip| ip.is_ipv4() == v4)
            }
        })
    }
}
