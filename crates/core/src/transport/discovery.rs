//! A single DNS-SD browser supplies both iroh and the pairing window.
//! Per-interface registrations use only the bound UDP ports and LAN addresses.

#[cfg(target_vendor = "apple")]
#[path = "discovery/bonjour.rs"]
mod backend;
#[cfg(not(target_vendor = "apple"))]
#[path = "discovery/multicast.rs"]
mod backend;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::{Arc, RwLock},
};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream},
};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, TransportAddr,
    address_lookup::{self, AddressLookup},
};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, timeout_at},
};

use super::{CONNECT_WAIT, TransportRuntime, invitation_not_ready, tracker};
use crate::{CoreError, LanDiscovery, LanDiscoveryStatus as Status, NearbyPeer, Result};

const SERVICE: &str = "_locall._udp.local.";

pub(super) enum Hint<'a> {
    Invitation(&'a EndpointAddr),
    Pairing(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Instance {
    addresses: BTreeSet<SocketAddr>,
    open: bool,
}
type Instances = BTreeMap<String, Instance>;
type Records = BTreeMap<EndpointId, Instances>;

fn pairing_open(instances: &Instances) -> bool {
    instances.values().any(|instance| instance.open)
}

#[derive(Debug)]
pub(super) struct Discovery {
    own: EndpointId,
    status: RwLock<LanDiscovery>,
    records: watch::Sender<Records>,
    refresh: Notify,
}

fn snapshot(records: &Records, id: EndpointId) -> Option<EndpointAddr> {
    let instances = records.get(&id)?;
    let mut address = EndpointAddr::new(id);
    for record in instances.values() {
        address
            .addrs
            .extend(record.addresses.iter().copied().map(TransportAddr::Ip));
    }
    Some(address)
}

impl Discovery {
    fn new(own: EndpointId, enabled: bool) -> Self {
        Self {
            own,
            status: RwLock::new(LanDiscovery {
                status: if enabled {
                    Status::Active
                } else {
                    Status::Disabled
                },
                reason: None,
            }),
            records: watch::Sender::default(),
            refresh: Notify::new(),
        }
    }

    pub(super) fn attach(endpoint: &Endpoint, enabled: bool) -> Arc<Self> {
        let discovery = Arc::new(Self::new(endpoint.id(), enabled));
        if enabled && let Ok(lookup) = endpoint.address_lookup() {
            lookup.add(discovery.clone());
        }
        discovery
    }

    pub(super) fn restart(&self) {
        self.records.send_replace(Records::new());
        self.refresh.notify_one();
    }

    pub(super) fn status(&self) -> LanDiscovery {
        self.status.read().unwrap().clone()
    }

    pub(super) fn available(&self) -> bool {
        self.status.read().unwrap().status == Status::Active
    }

    pub(super) fn require_available(&self) -> Result<()> {
        if self.available() {
            Ok(())
        } else {
            Err(CoreError::new(
                "LAN_UNAVAILABLE",
                "Local network discovery is unavailable",
            ))
        }
    }

    pub(super) fn address(&self, id: EndpointId) -> Option<EndpointAddr> {
        snapshot(&self.records.borrow(), id)
    }

    pub(super) fn nearby(&self) -> Vec<NearbyPeer> {
        self.records
            .borrow()
            .iter()
            .filter(|(_, instances)| pairing_open(instances))
            .map(|(id, _)| NearbyPeer {
                peer_id: id.to_string(),
            })
            .collect()
    }

    pub(super) fn pairable(&self, id: EndpointId) -> bool {
        self.records.borrow().get(&id).is_some_and(pairing_open)
    }

    // One peer can announce on several interfaces. Only a new address
    // warrants retrying a pending dial. Pairing visibility is independent.
    fn update(
        &self,
        name: &str,
        addresses: BTreeSet<SocketAddr>,
        open: bool,
    ) -> Option<EndpointId> {
        let (key, _) = name.split_once('-')?;
        let id = EndpointId::from_z32(key).ok()?;
        if id == self.own {
            return None;
        }
        let mut added = false;
        self.records.send_if_modified(|records| {
            if addresses.is_empty() {
                let Some(instances) = records.get_mut(&id) else {
                    return false;
                };
                let removed = instances.remove(name).is_some();
                if instances.is_empty() {
                    records.remove(&id);
                }
                return removed;
            }
            let instances = records.entry(id).or_default();
            let next = Instance { addresses, open };
            if instances.get(name) == Some(&next) {
                return false;
            }
            added = next
                .addresses
                .iter()
                .any(|a| !instances.values().any(|i| i.addresses.contains(a)));
            instances.insert(name.to_owned(), next);
            true
        });
        added.then_some(id)
    }

    pub(super) fn hide(&self, id: EndpointId) {
        self.records.send_if_modified(|records| {
            let Some(instances) = records
                .get_mut(&id)
                .filter(|instances| pairing_open(instances))
            else {
                return false;
            };
            instances.values_mut().for_each(|i| i.open = false);
            true
        });
    }
}

impl AddressLookup for Discovery {
    fn resolve(
        &self,
        id: EndpointId,
    ) -> Option<BoxStream<'static, std::result::Result<address_lookup::Item, address_lookup::Error>>>
    {
        if id == self.own || tracker::checking() || !self.available() {
            return None;
        }
        let deadline = Instant::now() + CONNECT_WAIT;
        let records = self.records.subscribe();
        Some(
            stream::unfold((records, None), move |(mut rx, last)| async move {
                let next = loop {
                    if let Some(address) = snapshot(&rx.borrow_and_update(), id)
                        && last.as_ref() != Some(&address)
                    {
                        break address;
                    }
                    timeout_at(deadline, rx.changed()).await.ok()?.ok()?;
                };
                let item = address_lookup::Item::new(next.clone().into(), "locall-mdns", None);
                Some((Ok(item), (rx, Some(next))))
            })
            .boxed(),
        )
    }
}

struct Announcement {
    name: String,
    host: String,
    #[cfg(target_vendor = "apple")]
    index: u32,
    address: SocketAddr,
}

impl TransportRuntime {
    fn lan_sockets(&self, multicast: bool) -> Vec<(u32, SocketAddr)> {
        self.network
            .listen_sockets(&self.endpoint.bound_sockets(), multicast)
    }

    pub(crate) fn lan_endpoint(&self) -> Result<EndpointAddr> {
        let mut result = EndpointAddr::new(self.endpoint.id());
        result.addrs.extend(
            self.lan_sockets(false)
                .into_iter()
                .map(|(_, socket)| TransportAddr::Ip(socket)),
        );
        if result.addrs.is_empty() {
            return Err(invitation_not_ready());
        }
        Ok(result)
    }

    pub(super) async fn dial(
        &self,
        node: &crate::Node,
        peer_id: &str,
        alpn: &[u8],
        hint: Option<Hint<'_>>,
    ) -> Result<iroh::endpoint::Connection> {
        let id: EndpointId = peer_id
            .parse()
            .map_err(|_| CoreError::invalid("Invalid device identity"))?;
        let mut address = self.infrastructure.history(node.peer_history(id).await?);
        let mut pairing_address = None;
        let temporary = match hint {
            Some(Hint::Invitation(source)) => Some(self.filter_hint(source.clone(), false)),
            Some(Hint::Pairing(session)) => node.pairing_route(session).await?.map(|route| {
                pairing_address = route.fixed;
                let mut hint = self.filter_hint(route.address, true);
                hint.addrs.extend(route.direct.map(TransportAddr::Ip));
                hint
            }),
            None => None,
        };
        if let Some(hint) = temporary {
            if hint.id != id {
                return Err(CoreError::invalid(
                    "Connection data does not match the device identity",
                ));
            }
            address.addrs.extend(hint.addrs);
        }
        // A link-local zone recorded by an earlier session may have disappeared.
        address.addrs.retain(|candidate| match candidate {
            TransportAddr::Ip(addr) => self.network.peer_socket(*addr).is_some(),
            _ => true,
        });
        if let Some(lan) = self.discovery.address(id) {
            address.addrs.extend(lan.addrs);
        }
        self.dial_with_fixed(node, address, alpn, pairing_address.as_deref())
            .await
    }

    fn filter_hint(&self, address: EndpointAddr, authenticated: bool) -> EndpointAddr {
        let private = self.settings.infrastructure_mode == "private";
        let local = authenticated
            || address
                .addrs
                .iter()
                .all(|a| matches!(a, TransportAddr::Ip(_)));
        if !private && !local {
            return self.infrastructure.filter(address);
        }
        // A peer's IPv6 zone number is meaningful only on its own host.
        let mut result = self.infrastructure.filter(address.clone());
        result
            .addrs
            .retain(|addr| !matches!(addr, TransportAddr::Ip(_)));
        for socket in address.ip_addrs() {
            let address = SocketAddr::new(socket.ip(), socket.port());
            let scoped = matches!(address,SocketAddr::V6(v6) if v6.ip().is_unicast_link_local());
            if private && !scoped {
                result.addrs.insert(TransportAddr::Ip(address));
            } else if let Some(address) = self.network.lan_candidate(address) {
                result.addrs.insert(TransportAddr::Ip(address));
            }
        }
        result
    }

    async fn discovered(
        &self,
        name: &str,
        addresses: impl IntoIterator<Item = SocketAddr>,
        open: bool,
    ) {
        let addresses = addresses
            .into_iter()
            .filter_map(|addr| self.network.lan_candidate(addr))
            .collect();
        if let Some(id) = self.discovery.update(name, addresses, open) {
            self.peers.discovered(&id.to_string()).await;
        }
    }

    fn announcements(&self) -> Vec<Announcement> {
        let key = self.endpoint.id().to_z32();
        self.lan_sockets(true)
            .into_iter()
            .map(|(index, address)| {
                let family = if address.is_ipv4() { 4 } else { 6 };
                let name = format!("{key}-{family}{index:x}");
                Announcement {
                    host: format!("{name}.local."),
                    name,
                    #[cfg(target_vendor = "apple")]
                    index,
                    address,
                }
            })
            .collect()
    }

    pub(super) fn start_discovery(&self) {
        if !self.settings.lan_discovery {
            return;
        }
        let runtime = self.clone();
        self.spawn(async move {
            loop {
                let announcements = runtime.announcements();
                let reason = if announcements.is_empty() {
                    "No multicast interface is available".to_string()
                } else {
                    *runtime.discovery.status.write().unwrap() = LanDiscovery {
                        status: Status::Active,
                        reason: None,
                    };
                    tokio::select! {
                        _ = runtime.discovery.refresh.notified() => continue,
                        result = backend::run(&runtime, &announcements) => {
                            match result {
                                Err(error) => error.to_string(),
                                Ok(()) => "Local network discovery stopped".to_string(),
                            }
                        }
                    }
                };
                tracing::warn!(%reason, "Local network discovery unavailable");
                runtime.discovery.records.send_replace(Records::new());
                *runtime.discovery.status.write().unwrap() = LanDiscovery {
                    status: Status::Unavailable,
                    reason: Some(reason),
                };
                runtime.discovery.refresh.notified().await;
            }
        });
    }
}

#[test]
fn nearby_visibility_and_dial_candidates_follow_individual_interfaces() {
    let discovery = Discovery::new(iroh::SecretKey::from_bytes(&[1; 32]).public(), true);
    let peer = iroh::SecretKey::from_bytes(&[2; 32]).public();
    let wifi = format!("{}-41", peer.to_z32());
    let wired = format!("{}-42", peer.to_z32());
    let a = SocketAddr::from(([192, 168, 1, 2], 4601));
    let b = SocketAddr::from(([192, 168, 2, 2], 4601));
    assert_eq!(discovery.update(&wifi, [a].into(), true), Some(peer));
    assert_eq!(discovery.update(&wired, [b].into(), true), Some(peer));
    assert_eq!(discovery.nearby().len(), 1);
    assert_eq!(discovery.address(peer).unwrap().addrs.len(), 2);
    assert_eq!(discovery.update(&wired, [b].into(), false), None);
    assert!(discovery.pairable(peer));
    discovery.hide(peer);
    assert!(discovery.nearby().is_empty());
    discovery.update(&wifi, BTreeSet::new(), false);
    assert_eq!(
        discovery.address(peer).unwrap().addrs,
        [TransportAddr::Ip(b)].into()
    );
    discovery.update(&wired, BTreeSet::new(), false);
    assert!(discovery.address(peer).is_none());
}
