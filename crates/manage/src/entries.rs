//! Join saved entries with the local directory and live service paths. No peer requests.
use locall_core::{
    DeviceLabel, EndpointState, Entry, EntryStatus, LinkMode, Node, NodeView, PeerConnectionState,
    RemoteEndpoint, RemoteService, RuntimeState, ServiceConnection, ServiceConnectionState,
    ServiceDirection,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use url::Url;
use utoipa::ToSchema;

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct EntryView {
    #[serde(flatten)]
    pub entry: Entry,
    pub access: EntryAccess,
    pub adapter_id: Option<String>,
    pub primary: bool,
    pub service_name: Option<String>,
    pub link_mode: Option<LinkMode>,
    pub parallel: Option<locall_core::Parallelism>,
    pub endpoint_name: Option<String>,
    pub target_state: Option<EndpointState>,
    pub peer_name: Option<String>,
    pub web_url: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum EntryAccess {
    Ready,
    Paused,
    ServiceDisabled,
    ProviderDisabled,
    Stopped,
    PortInUse,
    GroupConflict,
    ApprovalRequired,
    AdapterUnsupported,
    Blocked,
    PairingRequired,
    Revoked,
    NeedsMapping,
    WaitingForTarget,
    Reconnecting,
    Disconnected,
    UdpUnavailable,
    TcpUnavailable,
    RelayUnavailable,
    GrantRequired,
    TargetUnavailable,
}

impl EntryAccess {
    pub fn usable(self) -> bool {
        matches!(self, Self::Ready | Self::TargetUnavailable)
    }
}

fn web_url(listen: &str, web_url: &str) -> Option<String> {
    let address: SocketAddr = listen.parse().ok()?;
    let mut url = Url::parse(web_url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_ip_host(address.ip()).ok()?;
    url.set_port(Some(address.port())).ok()?;
    Some(url.into())
}

fn outgoing<'a>(entry: &Entry, node: &'a NodeView) -> Option<&'a ServiceConnection> {
    node.service_connection(
        ServiceDirection::Outgoing,
        &entry.peer_id,
        &entry.service_id,
    )
}

impl EntryView {
    pub(crate) fn new(
        entry: Entry,
        snapshot: &NodeView,
        service: Option<&RemoteService>,
        peer_name: Option<&str>,
    ) -> Self {
        let adapter = service.and_then(|s| s.adapter.as_ref());
        let matched = service.and_then(|s| matching_endpoint(&entry, s));
        let primary = adapter.is_none() || matches!(matched, Some((0, _)));
        let endpoint = matched.map(|(_, ep)| ep);
        let target_state = endpoint.map(|ep| ep.state.clone());
        Self {
            adapter_id: adapter.map(|a| a.id.clone()),
            primary,
            access: access(&entry, snapshot, service, target_state.as_ref()),
            endpoint_name: endpoint.and_then(|endpoint| endpoint.name.clone()),
            target_state,
            service_name: service.map(|service| service.name.clone()),
            link_mode: service.map(|s| s.link_mode),
            parallel: service.map(|s| s.parallel),
            peer_name: peer_name.map(str::to_owned),
            web_url: endpoint.and_then(|ep| web_url(&entry.listen_addr, ep.web_url.as_deref()?)),
            entry,
        }
    }

    pub fn connection<'a>(&self, node: &'a NodeView) -> Option<&'a ServiceConnection> {
        outgoing(&self.entry, node)
    }
}

// An application group may still hold the previous plan while paused or blocked.
// Independent entries, in contrast, allow a different local port.
fn matching_endpoint<'a>(
    entry: &Entry,
    service: &'a RemoteService,
) -> Option<(usize, &'a RemoteEndpoint)> {
    let (index, endpoint) = service
        .endpoints
        .iter()
        .enumerate()
        .find(|(_, ep)| ep.id == entry.endpoint_id)?;
    if service.adapter.is_some()
        && (entry.protocol != endpoint.protocol
            || entry.listen_addr.parse::<SocketAddr>().ok()?.port() != endpoint.port)
    {
        return None;
    }
    Some((index, endpoint))
}

fn access(
    entry: &Entry,
    node: &NodeView,
    service: Option<&RemoteService>,
    target: Option<&EndpointState>,
) -> EntryAccess {
    use EntryAccess::*;
    if !entry.service_enabled {
        return ServiceDisabled;
    }
    if !entry.provider_enabled {
        return ProviderDisabled;
    }
    if !entry.enabled {
        return Paused;
    }
    if node.runtime != RuntimeState::Running {
        return Stopped;
    }
    let error = entry.last_error.as_ref().map(|e| e.code.as_str());
    let peer = node
        .connections
        .iter()
        .find(|peer| peer.peer_id == entry.peer_id);
    match entry.status {
        EntryStatus::Stopped => return Stopped,
        EntryStatus::Blocked => {
            return match error {
                Some("PEER_UNAVAILABLE") => match peer.map(|p| &p.state) {
                    Some(
                        PeerConnectionState::Connecting
                        | PeerConnectionState::Degraded
                        | PeerConnectionState::Reconnecting,
                    ) => Reconnecting,
                    _ => Disconnected,
                },
                Some("TARGET_UNAVAILABLE") => WaitingForTarget,
                Some("ADAPTER_APPROVAL_REQUIRED") => ApprovalRequired,
                Some("ADAPTER_UNSUPPORTED") => AdapterUnsupported,
                Some("GROUP_CONFLICT") => GroupConflict,
                Some("PORT_IN_USE") if service.is_some_and(|s| s.adapter.is_some()) => {
                    GroupConflict
                }
                Some("PORT_IN_USE") => PortInUse,
                _ => Blocked,
            };
        }
        EntryStatus::Listening => {}
    }
    let mode = service.map(|s| s.link_mode);
    let link = outgoing(entry, node);
    if matches!(error, Some("PAIR_REQUIRED" | "PAIRING_ENDED")) {
        return PairingRequired;
    }
    if peer.is_some_and(|peer| peer.directory_ready)
        && mode.is_none()
        && link.is_none_or(|link| link.active_flows == 0)
    {
        return Revoked;
    }
    match (target, error) {
        (Some(EndpointState::NeedsMapping), _) | (None, Some("TARGET_MAPPING_REQUIRED")) => {
            return NeedsMapping;
        }
        (Some(EndpointState::Waiting), _) => return WaitingForTarget,
        _ => {}
    }

    // The live path takes precedence over a failed attempt with a previous configuration.
    if link.is_none_or(|link| link.state != ServiceConnectionState::Connected) {
        let mode = link.and_then(|link| link.link_mode).or(mode);
        if let Some(peer) = peer {
            match peer.state {
                PeerConnectionState::Reconnecting => return Reconnecting,
                PeerConnectionState::Disconnected if peer.last_error.is_some() => {
                    return Disconnected;
                }
                _ => {}
            }
        }
        match (error, mode) {
            (Some("TCP_LINK_UNAVAILABLE"), Some(LinkMode::Tcp)) => return TcpUnavailable,
            (Some("UDP_LINK_UNAVAILABLE"), Some(LinkMode::Udp)) => return UdpUnavailable,
            (Some("RELAY_LINK_UNAVAILABLE"), Some(LinkMode::Relay)) => return RelayUnavailable,
            (Some("GRANT_REQUIRED" | "GRANT_STALE"), _) => return GrantRequired,
            _ => {}
        }
    }
    if error == Some("TARGET_UNAVAILABLE") {
        TargetUnavailable
    } else {
        Ready
    }
}

pub struct EntryViews {
    pub node: NodeView,
    pub entries: Vec<EntryView>,
    pub(crate) devices: Vec<DeviceLabel>,
}

impl EntryViews {
    pub async fn list(node: &Node) -> locall_core::Result<Option<Self>> {
        let entries = node.entries().await?;
        if entries.is_empty() {
            return Ok(None);
        }
        Self::all(node, entries).await.map(Some)
    }

    pub(crate) async fn all(node: &Node, entries: Vec<Entry>) -> locall_core::Result<Self> {
        let devices = node.device_labels().await?;
        let snapshot = node.snapshot_with_devices(&devices, Some(&entries)).await?;
        let entries = join_entries(node, entries, &snapshot, &devices).await?;
        Ok(Self {
            node: snapshot,
            entries,
            devices,
        })
    }

    pub(crate) async fn changed(
        node: &Node,
        entries: Vec<Entry>,
    ) -> locall_core::Result<Vec<EntryView>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let devices = node.device_labels().await?;
        let snapshot = node.snapshot_with_devices(&devices, None).await?;
        join_entries(node, entries, &snapshot, &devices).await
    }
}

async fn join_entries(
    node: &Node,
    entries: Vec<Entry>,
    snapshot: &NodeView,
    devices: &[DeviceLabel],
) -> locall_core::Result<Vec<EntryView>> {
    let cached_services = node.remote_services().await?;
    let services = cached_services
        .iter()
        .map(|service| ((service.peer_id.as_str(), service.id.as_str()), service))
        .collect::<std::collections::HashMap<_, _>>();
    let peers = devices
        .iter()
        .map(|device| (device.peer_id.as_str(), device.name.as_str()))
        .collect::<std::collections::HashMap<_, _>>();
    Ok(entries
        .into_iter()
        .map(|entry| {
            let service = services
                .get(&(entry.peer_id.as_str(), entry.service_id.as_str()))
                .copied();
            let peer = peers.get(entry.peer_id.as_str()).copied();
            EntryView::new(entry, snapshot, service, peer)
        })
        .collect())
}
