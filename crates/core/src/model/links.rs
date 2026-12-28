//! Runtime-only observations exposed to management clients.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{ConnectionPath, LinkMode, ServiceTrafficRate};
use crate::CoreError;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LivePath {
    pub path: ConnectionPath,
    pub ip_version: Option<u8>,
    pub relay_host: Option<String>,
    pub rtt_ms: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelayHealth {
    Candidate,
    Connecting,
    Connected,
    Unreachable,
    Denied,
    Incompatible,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RelayObservation {
    /// Host and optional port only, without credentials, path or query.
    pub host: String,
    pub health: RelayHealth,
    pub latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RelayProbe {
    pub host: String,
    pub status: StationStatus,
    pub rtt_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RelayChange {
    pub at: i64,
    pub connected: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum StationKind {
    Relay,
    Https,
    QadV4,
    QadV6,
    StunV4,
    StunV6,
    PkarrPublish,
    PkarrLookup,
    DnsLookup,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StationOrigin {
    Builtin,
    Custom,
    Fallback,
    Peer,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StationStatus {
    #[default]
    Untested,
    Standby,
    Success,
    NoAddress,
    Missing,
    InvalidRecord,
    ResolveFailed,
    Denied,
    Incompatible,
    Failed,
    TimedOut,
    Cancelled,
    Closed,
    Disconnected,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StationResult {
    /// Set only for explicit local/peer discovery checks.
    pub local_record: Option<bool>,
    pub at: i64,
    pub status: StationStatus,
    pub elapsed_ms: f64,
    pub http_status: Option<u16>,
}

/// Process-local counters. One station represents one operation on one host.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Station {
    pub kind: StationKind,
    pub host: String,
    pub origin: StationOrigin,
    pub attempts: u64,
    pub in_flight: u32,
    pub successes: u64,
    pub failures: u64,
    pub cancelled: u64,
    pub status: StationStatus,
    pub status_at: Option<i64>,
    pub last_attempt_at: Option<i64>,
    pub last_result: Option<StationResult>,
    pub last_failure: Option<StationResult>,
    pub last_success_at: Option<i64>,
    pub next_at: Option<i64>,
    /// Selection by the transport, independent of relay login or probe success.
    pub control_at: Option<i64>,
    pub service_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LanDiscoveryStatus {
    Active,
    Disabled,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LanDiscovery {
    pub status: LanDiscoveryStatus,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LinkReport {
    pub udp_listen_addresses: Vec<String>,
    pub tcp_listen_addresses: Vec<String>,
    pub tcp_listen_error: Option<crate::CoreError>,
    pub now: i64,
    pub stations: Vec<Station>,
    pub relay_changes: Vec<RelayChange>,
    pub started_at: i64,
    pub infrastructure_mode: String,
    pub proxy_host: Option<String>,
    pub relays: Vec<RelayObservation>,
    pub discovery_hosts: Vec<String>,
    pub probes_enabled: bool,
    pub mapped_v4: bool,
    pub mapped_v6: bool,
    pub mapping_varies: Option<bool>,
    pub lan: LanDiscovery,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyCheck {
    Disabled,
    Reachable,
    Refused,
    TimedOut,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum FixedAddressState {
    Unresolved,
    Unreachable,
    Reachable,
    IdentityMismatch,
    Verified,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct FixedAddressCheck {
    pub address: String,
    #[schema(value_type = Vec<String>)]
    pub resolved: Vec<std::net::SocketAddr>,
    pub state: FixedAddressState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LinkDiagnosis {
    Responded,
    DirectoryError,
    FixedMismatch,
    FixedUnreachable,
    PeerUnreachable,
    NoDiscovery,
    LanMissing,
    ProxyUnreachable,
    RelayUnavailable,
    RecordMissing,
    LookupFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LinkCheck {
    pub diagnosis: LinkDiagnosis,
    pub fixed_addresses: Vec<FixedAddressCheck>,
    /// TCP reachability of the configured proxy, independent of HTTP success.
    pub proxy: ProxyCheck,
    pub at: i64,
    pub directory_ms: f64,
    pub directory_error: Option<CoreError>,
    pub local: DiscoveryCheck,
    pub remote: DiscoveryCheck,
    pub lan_addresses: Vec<String>,
    pub history_addresses: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DiscoveryCheck {
    pub sources: Vec<DiscoverySource>,
    pub enabled: bool,
    pub timed_out: bool,
    pub failures: u32,
    pub missing: u32,
    pub records: u32,
    pub relay_hosts: Vec<String>,
    pub has_direct_hints: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DiscoverySource {
    pub kind: StationKind,
    pub host: String,
    pub result: StationResult,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct OpenPath {
    #[serde(skip)]
    pub(crate) ipv6_target: Option<crate::network::Ipv6Target>,
    /// Client socket port as observed here. NAT may translate it at the peer.
    pub udp_client_port: Option<u16>,
    /// QUIC path IDs are shared by the two ends of one connection.
    pub id: String,
    pub route: LivePath,
    /// The service policy can select a different path from the QUIC default.
    pub selected: bool,
    pub selectable: bool,
    pub sent_packets: u64,
    pub lost_packets: u64,
}

/// Stable part of a path. QUIC IDs and NAT ports are scoped to a connection.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct PathTarget {
    pub path: ConnectionPath,
    pub ip_version: Option<u8>,
    pub relay_host: Option<String>,
}

#[derive(
    Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum PathStrategy {
    Direct,
    Tcp,
    Relay,
    #[default]
    Latency,
    Bandwidth,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct PathPreference {
    pub strategy: PathStrategy,
    pub pinned: Option<PathTarget>,
    pub pinned_id: Option<String>,
    pub temporary: Option<String>,
    /// A coordinated automatic choice, valid only for this session.
    pub adaptive: Option<AdaptivePath>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct AdaptivePath {
    pub id: String,
    pub reason: PathDecisionReason,
    /// Receiver rate of the retained path after a completed comparison.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compared_bytes_per_second: Option<u64>,
}

impl AdaptivePath {
    pub(crate) fn new(id: String, reason: PathDecisionReason) -> Self {
        Self {
            id,
            reason,
            compared_bytes_per_second: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PathDecisionReason {
    Required,
    Temporary,
    Pinned,
    Fallback,
    Direct,
    Relay,
    Latency,
    Bandwidth,
    Quality,
    Trial,
    Delivery,
    Restored,
    Inconclusive,
    Realtime,
}

/// Wire counters for one port pair on the current service connection.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServicePort {
    pub id: String,
    pub local_port: u16,
    pub remote_port: u16,
    pub rtt_ms: f64,
    pub sent_bytes: u64,
    pub received_bytes: u64,
    pub sent_packets: u64,
    pub lost_packets: u64,
    pub tcp: Option<TcpCarrierStats>,
}

/// Local counters for the entire TCP socket, including other services sharing it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TcpCarrierStats {
    pub queued_packets: usize,
    pub blocked_ms: u64,
    pub dropped_packets: u64,
    pub socket: Option<TcpSocketStats>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TcpSocketStats {
    pub rtt_ms: f64,
    pub congestion_window_bytes: u64,
    /// Estimated from outstanding segments on Linux.
    pub in_flight_bytes: Option<u64>,
    pub retransmitted_bytes: Option<u64>,
    pub unsent_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServiceRouting {
    pub parallel: super::Parallelism,
    pub ports: Vec<ServicePort>,
    /// Remaining delay on the endpoint that opens additional ports.
    pub port_retry_in_ms: Option<u64>,
    pub session: String,
    pub mode: LinkMode,
    pub preference: PathPreference,
    pub decision_reason: Option<PathDecisionReason>,
    /// The current path is a substitute for an unavailable pin or preferred transport.
    pub fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ServicePaths {
    pub peer_id: String,
    pub peer_name: Option<String>,
    pub service_id: String,
    pub service_name: Option<String>,
    pub direction: super::ServiceDirection,
    pub local_egress: Option<crate::LocalEgress>,
    pub routing: ServiceRouting,
    pub open_paths: Vec<OpenPath>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PathAction {
    Prefer { strategy: PathStrategy },
    Probe { path_id: String },
    TryRelay,
    TryTcp,
    TryUdp6,
    TryUdpNew,
    TryUdp4,
    TryTcp6,
    TryTcp4,
    Select { path_id: String },
    Pin { path_id: String },
    Optimize,
    Auto,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PathProbe {
    pub path_id: String,
    pub target: PathTarget,
    pub rtt_ms: Option<f64>,
    pub error: Option<CoreError>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PathResult {
    pub probes: Vec<PathProbe>,
    pub selected: Option<String>,
    pub waiting_for_traffic: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TcpCarrierState {
    #[default]
    Idle,
    Connecting,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TcpSource {
    Fixed,
    Advertised,
    Negotiated,
    Listener,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TcpStage {
    Resolve,
    Bind,
    Dial,
    Accept,
    Handshake,
    Connected,
    Ready,
    Validate,
    Validated,
    Probe,
    Probed,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TcpAttempt {
    /// Local lookup keys for attempted destinations, replaced by the winning peer.
    #[serde(skip)]
    pub(crate) ipv6_targets: Vec<crate::network::Ipv6Target>,
    pub at: i64,
    pub requested_ip_version: Option<u8>,
    #[serde(default)]
    pub reused: bool,
    #[serde(default)]
    pub retried: bool,
    /// Included a public candidate assuming the NAT preserves the local TCP port.
    #[serde(default)]
    pub inferred_port: bool,
    pub source: TcpSource,
    /// The listener port of the winning socket, or the first one to connect before a failed handshake.
    pub listener_port: Option<u16>,
    pub ip_version: Option<u8>,
    pub local_egress: Option<crate::LocalEgress>,
    pub stage: TcpStage,
    pub error: Option<CoreError>,
    pub timings: TcpTimings,
    pub families: Vec<TcpFamilyResult>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema)]
pub struct TcpTimings {
    pub exchange_ms: Option<f64>,
    pub sync_ms: Option<f64>,
    pub connect_ms: Option<f64>,
    /// From the first connected socket in the selected family to Locall channel readiness.
    pub handshake_ms: Option<f64>,
    /// The requested service's path validation, independent of the shared socket.
    pub validate_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TcpFamilyResult {
    pub ip_version: u8,
    pub stage: TcpStage,
    /// Outbound sockets, excluding failed binds and inbound connections.
    #[serde(default)]
    pub dial_count: usize,
    /// Outbound sockets that returned ConnectionRefused, including mixed outcomes.
    #[serde(default)]
    pub refused_count: usize,
    #[serde(default)]
    pub bind_failures: usize,
    /// Another family won this round. The stage preserves the last observation.
    #[serde(default)]
    pub superseded: bool,
    pub elapsed_ms: f64,
    pub error: Option<CoreError>,
}

/// Current host route for one IPv6 destination. A network may expose its
/// default routers without identifying the next hop for this destination.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Ipv6RouteInfo {
    pub interface: String,
    pub gateway_count: Option<usize>,
    pub next_hop: Option<String>,
    pub prefix: Option<Ipv6PrefixInfo>,
    pub routers: Vec<Ipv6RouterInfo>,
}

/// Only a network prefix is exposed. A dial with no connected socket can
/// still have an unambiguous local prefix on the outgoing interface.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Ipv6PrefixInfo {
    pub network: String,
    pub from_socket: bool,
    /// Unknown when no router has been observed advertising this prefix.
    pub next_hop_advertises: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Ipv6RouterInfo {
    pub address: String,
    pub prefixes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LinkHistory {
    pub routing: Option<ServiceRouting>,
    pub open_paths: Vec<OpenPath>,
    pub tcp_carrier: TcpCarrierState,
    /// Last attempt for this service, or the last device dial for device history.
    /// Selection is reported separately on open_paths.
    pub tcp_attempt: Option<TcpAttempt>,
    pub ipv6_route: Option<Ipv6RouteInfo>,
    /// Server time so a remote dashboard need not share the node's clock.
    pub now: i64,
    pub samples: Vec<LinkSample>,
}

/// End of the previously selected path or of the connection carrying it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LinkEnd {
    Idle,
    PathTimeout,
    NetworkChange,
    PeerRetired,
    PathRetired,
    ConnectionTimeout,
    PeerClosed,
    ConnectionClosed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LinkChange {
    Path,
    Status,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LinkSample {
    pub at: i64,
    /// A change from the preceding observation. Resolving a missing interface is not a switch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<LinkChange>,
    /// A replacement path may already be carrying the same streams.
    pub ended: Option<LinkEnd>,
    /// Interval between service reads across a path loss. May include application idle time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receive_gap_ms: Option<u64>,
    /// Time on consecutive relay paths before leaving the relay transport.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_duration_ms: Option<u64>,
    pub path_id: Option<String>,
    pub route: Option<LivePath>,
    pub local_egress: Option<crate::LocalEgress>,
    pub decision_reason: Option<PathDecisionReason>,
    pub rate: Option<ServiceTrafficRate>,
    /// Deltas are absent at the first observation and across gaps or path changes.
    pub sent_packets: Option<u64>,
    pub lost_packets: Option<u64>,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DirectoryAttempt {
    pub at: i64,
    pub duration_ms: f64,
    pub consecutive_failures: u32,
    /// Set only for devices scheduled to retry. Zero means due or already trying.
    pub retry_in_ms: Option<u64>,
}
