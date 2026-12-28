use std::net::SocketAddr;

use crate::{AdapterBinding, CoreError, Protocol, RemoteAdapter, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

mod links;
mod tuning;
pub use links::*;
pub(crate) use tuning::SenderProfiles;
pub use tuning::{
    Congestion, ReliableCongestion, SendProfile, ServiceTransport, ServiceTuning,
    TransportSettings, UpdateServiceTuning, UpdateTransport,
};

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeState {
    Stopped,
    Starting,
    Running,
    Waiting,
    Stopping,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq, Copy)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionPath {
    Direct,
    Relay,
    Tcp,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PeerConnection {
    pub local_egress: Option<crate::LocalEgress>,
    pub directory_attempt: Option<DirectoryAttempt>,
    pub idle_released_at: Option<i64>,
    /// Selected control path. A service may use a different path.
    pub control: Option<LivePath>,
    pub peer_id: String,
    pub state: PeerConnectionState,
    pub directory_ready: bool,
    pub last_seen_at: Option<i64>,
    pub last_error: Option<CoreError>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PeerConnectionState {
    Disconnected,
    Connecting,
    Connected,
    /// The control connection is still open but a recent request failed.
    Degraded,
    Reconnecting,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ServiceDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Eq, Hash, PartialEq, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ServiceConnectionKey {
    pub peer_id: String,
    pub service_id: String,
    pub direction: ServiceDirection,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceConnectionState {
    Disconnected,
    Connecting,
    Connected,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServiceConnection {
    pub idle_released_at: Option<i64>,
    pub peer_id: String,
    pub service_id: String,
    pub direction: ServiceDirection,
    pub state: ServiceConnectionState,
    pub link_mode: Option<LinkMode>,
    pub active_flows: usize,
    pub path: Option<ConnectionPath>,
    pub local_egress: Option<crate::LocalEgress>,
    pub quality: Option<ServiceLinkQuality>,
    pub traffic: ServiceTraffic,
    pub datagrams: Option<DatagramStats>,
    pub last_attempt: Option<ServiceAttempt>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DatagramStats {
    pub sent_packets: u64,
    pub received_packets: u64,
    pub packets_per_second: Option<u64>,
    pub local_drops: u64,
    pub discarded_frames: u64,
    pub fragmented_packets: u64,
    pub reassembly_timeouts: u64,
    pub payload_limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServiceLinkQuality {
    pub active_paths: u8,
    pub relay_host: Option<String>,
    #[serde(flatten)]
    pub sender: SendProfile,
    pub pacing_bps: Option<u64>,
    pub congestion_window_bytes: u64,
    pub rtt_ms: f64,
    pub bandwidth_estimate_bps: Option<u64>,
    pub sent_packets: u64,
    pub lost_packets: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MeasurementTarget {
    Entry { entry_id: String },
    SharedService { service_id: String, peer_id: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementMode {
    #[default]
    Quick,
    Sustained,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct MeasurementRequest {
    #[serde(flatten)]
    pub target: MeasurementTarget,
    #[serde(default)]
    pub mode: MeasurementMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementPhase {
    Connecting,
    Latency,
    Upload,
    Download,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServiceMeasurement {
    pub mode: MeasurementMode,
    pub local_egress: Option<crate::LocalEgress>,
    pub latency_ms: f64,
    pub upload: MeasuredBandwidth,
    pub download: MeasuredBandwidth,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MeasuredBandwidth {
    pub active_paths: u8,
    pub loaded_latency_ms: Option<f64>,
    pub path: ConnectionPath,
    #[serde(flatten)]
    pub sender: SendProfile,
    pub bytes: u64,
    pub duration_ms: f64,
    pub bits_per_second: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServiceTraffic {
    pub sent_bytes: u64,
    pub received_bytes: u64,
    pub rate: Option<ServiceTrafficRate>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
pub struct ServiceTrafficRate {
    pub sent_bytes_per_second: u64,
    pub received_bytes_per_second: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServiceAttempt {
    pub at: i64,
    pub endpoint_id: String,
    pub error: Option<CoreError>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct NodeView {
    pub device_id: String,
    pub name: String,
    pub version: String,
    pub runtime: RuntimeState,
    pub active_flows: usize,
    pub program_rules: bool,
    #[serde(flatten)]
    pub network: NetworkStatus,
    pub last_error: Option<CoreError>,
    #[serde(default)]
    pub connections: Vec<PeerConnection>,
    pub service_connections: Vec<ServiceConnection>,
}

impl NodeView {
    pub fn service_connection(
        &self,
        direction: ServiceDirection,
        peer_id: &str,
        service_id: &str,
    ) -> Option<&ServiceConnection> {
        self.service_connections.iter().find(|link| {
            link.direction == direction && link.peer_id == peer_id && link.service_id == service_id
        })
    }
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct DeviceLabel {
    pub peer_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Device {
    pub peer_id: String,
    pub guest: bool,
    pub fixed_addresses: Vec<String>,
    /// The local display name: alias when present, otherwise the reported name.
    pub name: String,
    pub reported_name: String,
    pub alias: Option<String>,
    pub pairing_id: String,
    pub paired_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateDevice {
    /// An empty string removes the local alias.
    pub alias: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct Service {
    pub id: String,
    pub name: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub kind: ServiceKind,
    #[sqlx(json(nullable))]
    pub adapter: Option<AdapterBinding>,
    #[sqlx(json(nullable))]
    pub program: Option<ProgramSelector>,
    #[sqlx(skip)]
    pub endpoints: Vec<ServiceEndpoint>,
    /// Revision of the editable rule, independent of grants and live program ports.
    pub rule_revision: i64,
    pub target_generation: i64,
    pub link_mode: LinkMode,
    pub parallel: Parallelism,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProvidedService {
    #[serde(flatten)]
    pub service: Service,
    pub shared_with: Vec<ServiceUser>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServiceUser {
    pub peer_id: String,
    pub name: String,
}

#[derive(
    Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum LinkMode {
    #[default]
    Auto,
    Udp,
    Tcp,
    Relay,
}

impl LinkMode {
    /// The provider's limit applies before session preferences and manual choices.
    pub fn allows(self, path: ConnectionPath) -> bool {
        use ConnectionPath::{Direct, Relay, Tcp};
        matches!(
            (self, path),
            (Self::Auto, _) | (Self::Udp, Direct) | (Self::Tcp, Tcp) | (Self::Relay, Relay)
        )
    }
}

/// Maximum number of direct port pairs for one service connection.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde_repr::Serialize_repr,
    serde_repr::Deserialize_repr,
    sqlx::Type,
    ToSchema,
)]
#[repr(u8)]
pub enum Parallelism {
    #[default]
    Single = 1,
    Dual = 2,
    Quad = 4,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ServiceLink {
    pub mode: LinkMode,
    pub parallel: Parallelism,
}

impl ServiceLink {
    pub(crate) fn extra_ports(self) -> usize {
        match self.mode {
            LinkMode::Relay => 0,
            _ => self.parallel as usize - 1,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum ServiceKind {
    Port,
    Service,
    Program,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, Eq)]
pub struct ProgramSelector {
    pub executable: String,
    pub directory: Option<String>,
    #[serde(default)]
    pub arguments: Vec<String>,
}

impl ProgramSelector {
    pub(crate) fn matches(&self, program: &ListeningProgram) -> bool {
        self.executable == program.executable
            && (self.directory.is_none() || self.directory == program.directory)
            && self.matches_arguments(&program.arguments)
    }

    fn matches_arguments(&self, arguments: &[String]) -> bool {
        self.arguments.iter().all(|arg| arguments.contains(arg))
    }
}

impl PartialEq for ProgramSelector {
    fn eq(&self, other: &Self) -> bool {
        // Argument order is useful for display. Only the required set defines the binding.
        self.executable == other.executable
            && self.directory == other.directory
            && self.matches_arguments(&other.arguments)
            && other.matches_arguments(&self.arguments)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ListeningProgram {
    pub pid: u32,
    pub name: String,
    pub executable: String,
    pub directory: Option<String>,
    pub arguments: Vec<String>,
    pub ports: Vec<u16>,
}

impl ListeningProgram {
    pub fn selector(&self) -> ProgramSelector {
        let executable = self
            .executable
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default();
        let runtime = executable.to_ascii_lowercase();
        let runtime = runtime.strip_suffix(".exe").unwrap_or(&runtime);
        let python = runtime.strip_prefix("python").is_some_and(|version| {
            version
                .bytes()
                .all(|byte| byte == b'.' || byte.is_ascii_digit())
        });
        let script = self.arguments.iter().find(|argument| {
            !argument.starts_with('-')
                && argument.rsplit_once('.').is_some_and(|(_, extension)| {
                    matches!(
                        extension.to_ascii_lowercase().as_str(),
                        "js" | "cjs"
                            | "mjs"
                            | "jsx"
                            | "cjsx"
                            | "mjsx"
                            | "ts"
                            | "cts"
                            | "mts"
                            | "tsx"
                            | "ctsx"
                            | "mtsx"
                            | "py"
                            | "jar"
                            | "rb"
                            | "php"
                            | "sh"
                    )
                })
        });
        let arguments = if let Some(script) = script {
            vec![script.clone()]
        } else if python {
            self.arguments
                .windows(2)
                .find(|pair| pair[0] == "-m" && !pair[1].is_empty())
                .map_or_else(Vec::new, |pair| pair.to_vec())
        } else {
            Vec::new()
        };
        let scoped = !arguments.is_empty()
            || python
            || matches!(
                runtime,
                "bun" | "node" | "nodejs" | "deno" | "java" | "ruby" | "php"
            );
        ProgramSelector {
            executable: self.executable.clone(),
            directory: self.directory.clone().filter(|_| scoped),
            arguments,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum EndpointState {
    Ready,
    Waiting,
    NeedsMapping,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq, sqlx::FromRow)]
pub struct ServiceEndpoint {
    pub protocol: Protocol,
    pub channel: Option<String>,
    pub id: String,
    pub name: Option<String>,
    pub target: String,
    pub web_url: Option<String>,
    pub state: EndpointState,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EndpointInput {
    #[serde(default)]
    pub protocol: Protocol,
    pub id: Option<String>,
    pub name: Option<String>,
    pub target: String,
    pub web_url: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceRule {
    Port {
        endpoint: EndpointInput,
    },
    Service {
        adapter: Option<AdapterBinding>,
        #[serde(default)]
        endpoints: Vec<EndpointInput>,
    },
    Program {
        program: ProgramSelector,
        /// An optional link for one current port. An empty value clears it.
        web_url: Option<String>,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProgramTargetMapping {
    pub endpoint_id: String,
    pub target: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateService {
    pub name: String,
    pub rule: ServiceRule,
    #[serde(default)]
    pub link_mode: LinkMode,
    #[serde(default)]
    pub parallel: Parallelism,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct UpdateService {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<ServiceRule>,
    /// Include the revision read by the editor when replacing the whole rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_rule_revision: Option<i64>,
    /// Peer IDs covered by the editor's confirmation of the preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revocations: Option<std::collections::BTreeSet<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_mode: Option<LinkMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel: Option<Parallelism>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServicePreview {
    pub service: Service,
    pub replaces_target: bool,
    pub removes_endpoints: bool,
    pub affected: Vec<ServiceUser>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct GrantRequest {
    pub pairing_id: String,
    pub target_generation: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct Grant {
    pub peer_id: String,
    pub service_id: String,
    pub pairing_id: String,
    pub target_generation: i64,
    pub grant_generation: i64,
    pub enabled: bool,
    pub share_link_id: Option<String>,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreatedInvitation {
    pub id: String,
    pub text: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct NearbyPeer {
    pub peer_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PairingWindow {
    pub expires_at: Option<i64>,
    pub pairing_id: Option<String>,
    pub nearby: Vec<NearbyPeer>,
    pub lan: LanDiscovery,
}

#[derive(Clone)]
pub struct InvitationPayload {
    pub id: String,
    pub token: String,
    pub endpoint: iroh::EndpointAddr,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PairingState {
    WaitingConfirmation,
    WaitingPeer,
    Completed,
    Cancelled,
    Expired,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Pairing {
    pub id: String,
    pub invitation_id: String,
    pub inviter_id: String,
    pub invitee_id: String,
    pub peer_id: String,
    pub peer_name: Option<String>,
    pub code: String,
    pub expires_at: i64,
    pub local_confirmed: bool,
    pub remote_confirmed: bool,
    pub local_committed: bool,
    pub remote_committed: bool,
    pub state: PairingState,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq, sqlx::FromRow)]
pub struct RemoteService {
    /// The provider can stop access without revoking this grant.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[sqlx(json(nullable))]
    pub adapter: Option<RemoteAdapter>,
    pub link_mode: LinkMode,
    pub parallel: Parallelism,
    pub peer_id: String,
    pub id: String,
    pub name: String,
    #[sqlx(json)]
    pub endpoints: Vec<RemoteEndpoint>,
    pub target_generation: i64,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct RemoteEndpoint {
    #[serde(default)]
    pub protocol: Protocol,
    pub channel: Option<String>,
    pub id: String,
    pub name: Option<String>,
    pub web_url: Option<String>,
    pub port: u16,
    pub state: EndpointState,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    #[default]
    Stopped,
    Listening,
    Blocked,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct Entry {
    pub protocol: Protocol,
    #[sqlx(skip)]
    pub discovered: bool,
    pub id: String,
    pub peer_id: String,
    pub service_id: String,
    pub endpoint_id: String,
    pub listen_addr: String,
    /// Per-port intent survives either side disabling the service.
    pub enabled: bool,
    #[serde(default = "default_enabled")]
    pub service_enabled: bool,
    #[serde(default = "default_enabled")]
    pub provider_enabled: bool,
    #[sqlx(skip)]
    pub status: EntryStatus,
    #[sqlx(skip)]
    pub last_error: Option<CoreError>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UseService {
    pub peer_id: String,
    pub service_id: String,
    pub endpoint_id: Option<String>,
    #[serde(default)]
    pub ports: Vec<EntryPort>,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EntryPort {
    pub endpoint_id: String,
    pub port: u16,
}
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PortConflict {
    #[serde(default)]
    pub protocol: Protocol,
    pub endpoint_id: String,
    pub name: Option<String>,
    pub port: u16,
    pub suggested_port: u16,
}
pub struct UsedService {
    pub peer_id: String,
    pub service_id: String,
    pub entries: Vec<Entry>,
    pub conflicts: Vec<PortConflict>,
}
fn default_enabled() -> bool {
    true
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct UpdateEntry {
    pub port: Option<u16>,
    pub enabled: Option<bool>,
    /// Applies to all saved entries of this service on this device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_enabled: Option<bool>,
}

/// Port used when a device address omits the port.
pub const DEFAULT_DIRECT_PORT: u16 = 13132;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct TcpSettings {
    #[serde(default)]
    pub disable_port_mapping: bool,
    #[schema(value_type = Option<String>)]
    pub bind: Option<SocketAddr>,
    #[schema(value_type = Option<String>)]
    pub candidate: Option<SocketAddr>,
}

// PATCH distinguishes an omitted field from an explicit null (clear or inherit).
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// Omitted fields keep their values. A null address clears it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateTcp {
    pub disable_port_mapping: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>)]
    pub bind: Option<Option<SocketAddr>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>)]
    pub candidate: Option<Option<SocketAddr>>,
}

/// UDP address discovery is independent of the relays allowed to carry data.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AddressProbes {
    #[default]
    Auto,
    Custom {
        urls: Vec<String>,
    },
    Disabled,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct Settings {
    pub node_name: String,
    #[serde(default)]
    pub egress: crate::Egress,
    #[serde(default = "default_enabled")]
    pub lan_discovery: bool,
    /// Shared TCP and UDP port. Zero keeps UDP automatic and the TCP listener off.
    #[serde(default)]
    pub direct_port: u16,
    pub infrastructure_mode: String,
    pub relay_urls: Vec<String>,
    pub discovery_urls: Vec<String>,
    #[serde(default)]
    pub proxy_url: String,
    #[serde(default)]
    pub address_probes: AddressProbes,
    #[serde(default)]
    pub tcp: TcpSettings,
    #[serde(default)]
    pub transport: TransportSettings,
    pub management_listen: String,
    #[serde(default = "default_enabled")]
    pub keep_running: bool,
    #[serde(default)]
    pub start_on_boot: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            node_name: "Locall".into(),
            egress: crate::Egress::System,
            lan_discovery: true,
            direct_port: 0,
            infrastructure_mode: "default".into(),
            relay_urls: vec![],
            discovery_urls: vec![],
            proxy_url: String::new(),
            address_probes: AddressProbes::default(),
            tcp: TcpSettings::default(),
            transport: TransportSettings::default(),
            management_listen: "127.0.0.1:13131".into(),
            keep_running: true,
            start_on_boot: false,
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct UpdateSettings {
    pub egress: Option<crate::Egress>,
    pub lan_discovery: Option<bool>,
    pub direct_port: Option<u16>,
    pub node_name: Option<String>,
    pub infrastructure_mode: Option<String>,
    pub relay_urls: Option<Vec<String>>,
    pub discovery_urls: Option<Vec<String>>,
    pub proxy_url: Option<String>,
    pub address_probes: Option<AddressProbes>,
    pub tcp: Option<UpdateTcp>,
    pub transport: Option<UpdateTransport>,
    pub management_listen: Option<String>,
    pub keep_running: Option<bool>,
    pub start_on_boot: Option<bool>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkSetting {
    Egress,
    Infrastructure,
    DirectPort,
    Tcp,
    Transport,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct NetworkStatus {
    pub active_egress: Option<crate::Egress>,
    pub mobile_network: Option<crate::InterfaceKind>,
    pub active_transport: Option<TransportSettings>,
    pub network_pending: Vec<NetworkSetting>,
}

pub fn loopback_address(value: &str) -> Result<std::net::SocketAddr> {
    let addr: std::net::SocketAddr = value
        .parse()
        .map_err(|_| CoreError::invalid("Enter a loopback IP and a valid port"))?;
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return Err(CoreError::invalid(
            "Use a loopback address and a nonzero port",
        ));
    }
    Ok(addr)
}
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_binding_depends_on_required_arguments() {
        let program = ListeningProgram {
            pid: 1,
            name: "python".into(),
            executable: "/usr/bin/python".into(),
            directory: Some("/srv".into()),
            arguments: vec!["-m".into(), "http.server".into(), "8080".into()],
            ports: vec![8080],
        };
        let saved = program.selector();
        let mut edited = saved.clone();
        edited.arguments = vec!["http.server".into(), "-m".into(), "-m".into()];
        assert!(edited.matches(&program));
        assert_eq!(saved, edited);

        // The current listener still matches both narrower and broader rules.
        edited.arguments.push("8080".into());
        assert!(edited.matches(&program));
        assert_ne!(saved, edited);
        edited.arguments.clear();
        assert!(edited.matches(&program));
        assert_ne!(saved, edited);
    }
}
