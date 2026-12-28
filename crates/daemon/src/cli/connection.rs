//! Present observed paths and traffic separately from the requested link mode.
use locall_core::{
    Congestion, ConnectionPath, LivePath, NodeView, PeerConnection, PeerConnectionState,
    SendProfile, ServiceConnection, ServiceConnectionState, ServiceTrafficRate,
};
use locall_manage::EntryView;

pub(super) fn device_summary(node: &NodeView, peer_id: &str) -> (String, String) {
    let peer = node.connections.iter().find(|peer| peer.peer_id == peer_id);
    let mut details = Vec::new();
    if let Some(peer) = peer {
        let mut parts = Vec::new();
        if let Some(path) = &peer.control {
            parts.push(format!(
                "{}  {}",
                tr!("monitor.control"),
                live_path(path, None)
            ));
            if let Some(exit) = &peer.local_egress {
                parts.push(super::network::local(exit));
            }
        }
        if let Some(error) = &peer.last_error {
            parts.push(match control_error(&error.code) {
                Some(label) if peer.state == PeerConnectionState::Degraded => label.to_owned(),
                _ => crate::language::message(&error.message),
            });
        }
        if !parts.is_empty() {
            details.push(format!("  {}", parts.join(" · ")));
        }
    }
    let mut flows = 0;
    for link in node
        .service_connections
        .iter()
        .filter(|link| link.peer_id == peer_id && link.active_flows > 0)
    {
        if link.path.is_some() {
            flows += link.active_flows;
        }
        if peer.is_some_and(|p| p.state == PeerConnectionState::Connected) {
            continue;
        }
        let status = if link.path.is_some() {
            link_quality(Some(link))
        } else {
            connection_status(link)
        };
        let mut text = format!("  {}  {status}", super::unique_label(&link.service_id));
        if let Some(rate) = link.traffic.rate {
            text.push_str(&format!(" · {}", rates(rate)));
        }
        details.push(text);
    }
    (device_status(peer, flows), details.join("\n"))
}

fn device_status(peer: Option<&PeerConnection>, flows: usize) -> String {
    use PeerConnectionState::*;
    let state = peer.map(|peer| &peer.state);
    let control = match state {
        Some(Connected) => tr!("link.connected"),
        Some(Degraded) => tr!("monitor.degraded"),
        Some(Connecting) => tr!("link.connecting"),
        Some(Reconnecting) => tr!("link.reconnecting"),
        Some(Disconnected) if peer.is_some_and(|p| p.idle_released_at.is_some()) => {
            tr!("monitor.onDemand")
        }
        Some(Disconnected) | None => tr!("link.disconnected"),
    };
    if flows == 0 {
        return control.into();
    }
    let busy = tr!("link.busy", count = flows);
    match state {
        Some(Connected) => busy,
        Some(Degraded) => format!("{busy} · {control}"),
        _ => format!("{busy} · {} {control}", tr!("monitor.control")),
    }
}

pub(super) fn control_error(code: &str) -> Option<&'static str> {
    match code {
        "CONNECT_TIMEOUT" => Some(tr!("monitor.requestTimeout")),
        "PEER_UNAVAILABLE" => Some(tr!("monitor.requestFailed")),
        _ => None,
    }
}

fn service_path(path: ConnectionPath) -> &'static str {
    match path {
        ConnectionPath::Direct => tr!("link.udp"),
        ConnectionPath::Relay => tr!("link.relay"),
        ConnectionPath::Tcp => tr!("link.tcp"),
    }
}

pub(super) fn live_path(path: &LivePath, id: Option<&str>) -> String {
    route_label(path.path, id, path.ip_version, path.relay_host.as_deref())
}

pub(super) fn route_label(
    kind: ConnectionPath,
    id: Option<&str>,
    ip: Option<u8>,
    host: Option<&str>,
) -> String {
    let mut name = service_path(kind).to_owned();
    if let Some(id) = id {
        name.push_str(&format!(" #{id}"));
    }
    if let Some(ip) = ip {
        name.push_str(&format!(" · IPv{ip}"));
    }
    if let Some(host) = host {
        name.push_str(&format!(" · {host}"));
    }
    name
}

pub(super) fn congestion_label(mode: Congestion) -> &'static str {
    match mode {
        Congestion::Auto => tr!("common.auto"),
        Congestion::Cubic => "CUBIC",
        Congestion::Bbr3 => "BBRv3",
        Congestion::Brutal => "Brutal",
    }
}

pub(super) fn sender_label(sender: SendProfile) -> String {
    match sender {
        SendProfile::Cubic => "CUBIC".into(),
        SendProfile::Bbr3 => "BBRv3".into(),
        SendProfile::Brutal { target_mbps, .. } => tr!("link.brutal", target_mbps = target_mbps),
    }
}

pub(super) fn active_path(path: ConnectionPath, count: u8) -> String {
    let path = service_path(path);
    if count <= 1 {
        path.into()
    } else {
        tr!("link.activePorts", path = path, count = count)
    }
}

pub(super) fn link_quality(connection: Option<&ServiceConnection>) -> String {
    let Some(link) = connection else {
        return "—".into();
    };
    match (link.path, &link.quality) {
        (Some(path), Some(quality)) => format!(
            "{} · {}",
            active_path(path, quality.active_paths),
            milliseconds(quality.rtt_ms)
        ),
        (Some(path), None) => service_path(path).into(),
        _ => "—".into(),
    }
}

pub(super) fn connection_status(link: &ServiceConnection) -> String {
    match link.state {
        ServiceConnectionState::Connected if link.active_flows > 0 => {
            tr!("link.busy", count = link.active_flows)
        }
        ServiceConnectionState::Connected => tr!("link.connected").into(),
        ServiceConnectionState::Connecting if link.active_flows > 0 => {
            tr!("monitor.noSelection").into()
        }
        ServiceConnectionState::Connecting => tr!("link.connecting").into(),
        ServiceConnectionState::Disconnected if link.idle_released_at.is_some() => {
            tr!("monitor.released").into()
        }
        ServiceConnectionState::Disconnected => tr!("link.disconnected").into(),
    }
}

pub(super) fn scaled_amount(value: u64, units: &[&str]) -> String {
    let mut amount = value as f64;
    let mut unit = 0;
    while amount >= 1000.0 && unit + 1 < units.len() {
        amount /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value} {}", units[unit])
    } else {
        format!("{amount:.1} {}", units[unit])
    }
}

pub(super) fn bytes(value: u64) -> String {
    scaled_amount(value, &["B", "KB", "MB", "GB", "TB"])
}

pub(super) fn elapsed(ms: f64) -> String {
    if ms < 1000.0 {
        milliseconds(ms)
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

pub(super) fn milliseconds(ms: f64) -> String {
    if ms < 0.1 {
        "<0.1 ms".into()
    } else {
        format!("{ms:.1} ms")
    }
}

pub(super) fn rates(rate: ServiceTrafficRate) -> String {
    format!(
        "↑ {}/s  ↓ {}/s",
        bytes(rate.sent_bytes_per_second),
        bytes(rate.received_bytes_per_second)
    )
}

pub(super) fn connection_details(link: &ServiceConnection) -> String {
    let mut text = tr!(
        "link.traffic",
        sent = bytes(link.traffic.sent_bytes),
        received = bytes(link.traffic.received_bytes)
    );
    if let Some(exit) = &link.local_egress {
        text.push_str(&format!(" · {}", super::network::local(exit)));
    }
    if let Some(quality) = &link.quality {
        if let Some(host) = &quality.relay_host {
            text.push_str(&format!(" · {host}"));
        }
        text.push_str(&tr!(
            "link.cwnd",
            algorithm = sender_label(quality.sender),
            window = bytes(quality.congestion_window_bytes)
        ));
        if quality.sent_packets > 0 {
            text.push_str(&tr!(
                "link.loss",
                rate = format_args!(
                    "{:.2}",
                    100.0 * quality.lost_packets as f64 / quality.sent_packets as f64
                )
            ));
        }
        for (label, rate) in [
            (tr!("link.rate"), quality.pacing_bps),
            (tr!("link.estimate"), quality.bandwidth_estimate_bps),
        ] {
            if let Some(bps) = rate {
                text.push_str(&format!(
                    " · {label} {}",
                    scaled_amount(bps, &["bps", "kbps", "Mbps", "Gbps", "Tbps"])
                ));
            }
        }
    }
    if let Some(stats) = &link.datagrams {
        text.push_str(&tr!(
            "link.udpStats",
            sent = stats.sent_packets,
            received = stats.received_packets
        ));
        if let Some(rate) = stats.packets_per_second {
            text.push_str(&tr!("link.packets", rate = rate));
        }
        let packets = stats.sent_packets + stats.received_packets;
        if packets > 0 {
            text.push_str(&tr!(
                "link.fragments",
                rate = format_args!(
                    "{:.1}",
                    100.0 * stats.fragmented_packets as f64 / packets as f64
                )
            ));
        }
        if stats.payload_limit > 0 {
            text.push_str(&tr!("link.maxPayload", limit = stats.payload_limit));
        }
        text.push_str(&tr!(
            "link.drops",
            dropped = stats.local_drops,
            timeouts = stats.reassembly_timeouts
        ));
        if stats.discarded_frames > 0 {
            text.push_str(&tr!("link.discarded", frames = stats.discarded_frames));
        }
    }
    if let Some(error) = link
        .last_attempt
        .as_ref()
        .and_then(|attempt| attempt.error.as_ref())
    {
        text.push_str(&tr!(
            "link.lastError",
            error = crate::language::message(&error.message)
        ));
    }
    text
}

pub(super) fn entry_status(view: &EntryView, connection: Option<&ServiceConnection>) -> String {
    use locall_manage::EntryAccess::*;
    match view.access {
        Ready => return connection.map_or_else(|| tr!("entry.ready").into(), connection_status),
        Paused => tr!("entry.stopped"),
        ServiceDisabled => tr!("entry.serviceDisabled"),
        ProviderDisabled => tr!("entry.providerDisabled"),
        Stopped => tr!("status.stopped"),
        PortInUse => tr!("entry.conflict"),
        ApprovalRequired => tr!("list.approval"),
        AdapterUnsupported => tr!("entry.unsupported"),
        GroupConflict => tr!("entry.groupConflict"),
        Blocked => tr!("entry.failed"),
        PairingRequired => tr!("entry.unpaired"),
        Revoked => tr!("entry.revoked"),
        NeedsMapping => tr!("entry.mapping"),
        WaitingForTarget => tr!("entry.waitService"),
        Reconnecting => tr!("entry.reconnect"),
        Disconnected => tr!("entry.offline"),
        UdpUnavailable => tr!("entry.udp"),
        TcpUnavailable => tr!("entry.tcp"),
        RelayUnavailable => tr!("entry.relay"),
        GrantRequired => tr!("entry.denied"),
        TargetUnavailable => tr!("entry.unreachable"),
    }
    .into()
}

#[test]
fn delayed_control_does_not_hide_live_service_traffic() {
    let node: NodeView = serde_json::from_value(serde_json::json!({
        "device_id": "local", "name": "local", "runtime": "running",
        "version": env!("CARGO_PKG_VERSION"), "active_flows": 1, "program_rules": false, "network_pending": [],
        "connections": [{
            "peer_id": "peer", "state": "degraded", "directory_ready": false,
            "control": {"path": "direct", "ip_version": 6, "rtt_ms": 40},
            "last_error": {"code": "CONNECT_TIMEOUT", "message": "Timeout"}
        }],
        "service_connections": [{
            "peer_id": "peer", "service_id": "ssh", "direction": "outgoing",
            "state": "connected", "active_flows": 1, "path": "relay",
            "traffic": {"sent_bytes": 12, "received_bytes": 42,
                        "rate": {"sent_bytes_per_second": 1, "received_bytes_per_second": 7}}
        }]
    }))
    .unwrap();
    let (status, details) = device_summary(&node, "peer");
    assert!(status.contains(tr!("monitor.degraded")));
    assert!(details.contains("IPv6") && details.contains(tr!("monitor.requestTimeout")));
    assert!(details.contains(tr!("link.relay")) && details.contains("↓ 7 B/s"));
}
