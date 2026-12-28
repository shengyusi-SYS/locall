//! Only include display labels, identifiers for issue links, and operational state.
use crate::{EntryAccess, EntryViews};
use locall_core::{
    CoreError, DeviceLabel, EndpointState, EntryStatus, LinkMode, Node, PeerConnection,
    RuntimeState, ServiceConnection, ServiceKind,
};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub(crate) struct Diagnostics {
    node: DiagnosticNode,
    devices: Vec<DeviceLabel>,
    services: Vec<DiagnosticService>,
    entries: Vec<DiagnosticEntry>,
}

#[derive(Serialize, ToSchema)]
struct DiagnosticNode {
    name: String,
    runtime: RuntimeState,
    active_flows: usize,
    last_error: Option<CoreError>,
    connections: Vec<PeerConnection>,
    service_connections: Vec<ServiceConnection>,
}

#[derive(Serialize, ToSchema)]
struct DiagnosticService {
    id: String,
    name: String,
    enabled: bool,
    kind: ServiceKind,
    link_mode: LinkMode,
    parallel: locall_core::Parallelism,
    endpoints: Vec<DiagnosticEndpoint>,
}

#[derive(Serialize, ToSchema)]
struct DiagnosticEndpoint {
    id: String,
    state: EndpointState,
}

#[derive(Serialize, ToSchema)]
struct DiagnosticEntry {
    id: String,
    peer_id: String,
    service_id: String,
    service_name: Option<String>,
    adapter_id: Option<String>,
    last_error: Option<CoreError>,
    protocol: locall_core::Protocol,
    endpoint_id: String,
    listen_addr: String,
    enabled: bool,
    service_enabled: bool,
    provider_enabled: bool,
    status: EntryStatus,
    access: EntryAccess,
    link_mode: Option<LinkMode>,
    parallel: Option<locall_core::Parallelism>,
    target_state: Option<EndpointState>,
}

impl Diagnostics {
    pub(crate) async fn collect(node: &Node) -> locall_core::Result<Self> {
        let EntryViews {
            node: mut snapshot,
            entries,
            devices,
        } = EntryViews::all(node, node.entries().await?).await?;
        // The interactive monitor may identify private relays. Downloadable
        // diagnostics expose path kinds and measurements only.
        for connection in &mut snapshot.connections {
            connection.local_egress = None;
            if let Some(control) = connection.control.as_mut() {
                control.relay_host = None;
            }
        }
        for service in &mut snapshot.service_connections {
            service.local_egress = None;
            if let Some(quality) = service.quality.as_mut() {
                quality.relay_host = None;
            }
        }
        let entries = entries
            .into_iter()
            .map(|view| DiagnosticEntry {
                id: view.entry.id,
                peer_id: view.entry.peer_id,
                service_id: view.entry.service_id,
                service_name: view.service_name,
                adapter_id: view.adapter_id,
                last_error: view.entry.last_error,
                protocol: view.entry.protocol,
                endpoint_id: view.entry.endpoint_id,
                listen_addr: view.entry.listen_addr,
                enabled: view.entry.enabled,
                service_enabled: view.entry.service_enabled,
                provider_enabled: view.entry.provider_enabled,
                status: view.entry.status,
                access: view.access,
                link_mode: view.link_mode,
                parallel: view.parallel,
                target_state: view.target_state,
            })
            .collect();
        let services = node
            .services()
            .await?
            .into_iter()
            .map(|service| DiagnosticService {
                id: service.id,
                name: service.name,
                enabled: service.enabled,
                kind: service.kind,
                link_mode: service.link_mode,
                parallel: service.parallel,
                endpoints: service
                    .endpoints
                    .into_iter()
                    .map(|endpoint| DiagnosticEndpoint {
                        id: endpoint.id,
                        state: endpoint.state,
                    })
                    .collect(),
            })
            .collect();
        Ok(Self {
            node: DiagnosticNode {
                name: snapshot.name,
                runtime: snapshot.runtime,
                active_flows: snapshot.active_flows,
                last_error: snapshot.last_error,
                connections: snapshot.connections,
                service_connections: snapshot.service_connections,
            },
            devices,
            services,
            entries,
        })
    }
}
