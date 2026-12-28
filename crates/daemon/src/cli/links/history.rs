//! Keep the end of a path together with the route that replaced it.
use locall_core::{
    ConnectionPath, Ipv6RouteInfo, LinkChange, LinkEnd, LinkHistory, LinkSample, TcpAttempt,
    TcpCarrierState, TcpFamilyResult, TcpSource, TcpStage,
};

use super::paths::{decision, hint, path_lines};
use crate::cli::{
    connection::{control_error, elapsed, live_path, milliseconds, rates},
    network,
};

fn tcp_stage(stage: TcpStage) -> &'static str {
    match stage {
        TcpStage::Resolve => tr!("links.resolve"),
        TcpStage::Bind => tr!("links.bind"),
        TcpStage::Dial => tr!("links.dial"),
        TcpStage::Accept => tr!("links.accept"),
        TcpStage::Connected => tr!("links.connected"),
        TcpStage::Handshake => tr!("links.handshake"),
        TcpStage::Ready => tr!("links.ready"),
        TcpStage::Validate => tr!("monitor.tcpValidate"),
        TcpStage::Validated => tr!("links.validated"),
        TcpStage::Probe => tr!("monitor.tcpProbing"),
        TcpStage::Probed => tr!("monitor.tcpProbed"),
    }
}

fn socket_counts(family: &TcpFamilyResult) -> String {
    [
        (tr!("monitor.tcpDials"), family.dial_count),
        (tr!("monitor.tcpRefused"), family.refused_count),
        (tr!("monitor.tcpBindFailures"), family.bind_failures),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(label, n)| format!(" · {label} {n}"))
    .collect()
}

fn tcp_attempt(attempt: &TcpAttempt, now: i64) -> String {
    let source = match attempt.source {
        TcpSource::Fixed => tr!("network.fixed"),
        TcpSource::Advertised => tr!("monitor.tcpAdvertised"),
        TcpSource::Negotiated => tr!("links.negotiated"),
        TcpSource::Listener => tr!("links.inbound"),
    };
    let age = tr!("links.ago", seconds = (now - attempt.at) / 1000);
    let mut text = if attempt.error.is_some() {
        format!("TCP · {source}")
    } else {
        format!("TCP · {} · {source}", tcp_stage(attempt.stage))
    };
    if let Some(port) = attempt.listener_port {
        text.push_str(&format!(" {port}"));
    }
    if attempt.retried {
        text.push_str(&format!(" · {}", tr!("monitor.tcpReplaced")));
    } else if attempt.reused {
        text.push_str(&format!(" · {}", tr!("monitor.tcpReused")));
    }
    if let [family] = attempt.families.as_slice() {
        text.push_str(&format!(
            " · IPv{}{}",
            family.ip_version,
            socket_counts(family)
        ));
    } else if let Some(ip) = attempt.ip_version.or(attempt.requested_ip_version) {
        text.push_str(&format!(" · IPv{ip}"));
    }
    if attempt.inferred_port {
        text.push_str(&format!(" · {}", tr!("monitor.tcpInferred")));
    }
    if let Some(exit) = &attempt.local_egress {
        text.push_str(&format!(" · {}", network::local(exit)));
    }
    text.push_str(&format!(" · {age}"));
    if let Some(err) = &attempt.error {
        text.push_str(&format!(
            "\n  {} · {}",
            crate::language::message(&err.message),
            err.code
        ));
        if let Some(hint) = hint(&err.code) {
            text.push_str(&format!("\n  {hint}"));
        }
    }
    let times = attempt.timings;
    let phases = [
        (tr!("monitor.tcpExchange"), times.exchange_ms),
        (tr!("monitor.tcpSync"), times.sync_ms),
        (tr!("monitor.tcpConnect"), times.connect_ms),
        (tr!("monitor.tcpHandshake"), times.handshake_ms),
        (tr!("monitor.tcpValidate"), times.validate_ms),
    ]
    .into_iter()
    .filter_map(|(label, ms)| ms.map(|ms| format!("{label} {}", milliseconds(ms))))
    .collect::<Vec<_>>();
    if !phases.is_empty() {
        text.push_str(&format!("\n  {}", phases.join(" · ")));
    }
    if attempt.families.len() < 2 {
        return text;
    }
    for family in &attempt.families {
        let counts = socket_counts(family);
        let status = if let Some(error) = &family.error {
            crate::language::message(&error.message)
        } else if family.superseded {
            tr!("monitor.tcpSuperseded").to_owned()
        } else {
            tcp_stage(family.stage).to_owned()
        };
        text.push_str(&format!(
            "\n  IPv{}  {status}{counts} · {}",
            family.ip_version,
            milliseconds(family.elapsed_ms)
        ));
    }
    text
}

fn ipv6_route(route: Ipv6RouteInfo) -> String {
    let mut parts = vec![tr!("monitor.ipv6Route").to_owned(), route.interface];
    if let Some(count) = route.gateway_count {
        parts.push(format!("{} {count}", tr!("monitor.gateways")));
    }
    if !route.routers.is_empty() {
        parts.push(format!(
            "{} {}",
            tr!("monitor.routers"),
            route.routers.len()
        ));
    }
    let mut lines = vec![parts.join(" · ")];
    if let Some(prefix) = route.prefix {
        let label = if prefix.from_socket {
            tr!("monitor.sourcePrefix")
        } else {
            tr!("monitor.interfacePrefix")
        };
        let mut line = format!("  {label}  {}", prefix.network);
        if let Some(matches) = prefix.next_hop_advertises {
            let status = if matches {
                tr!("monitor.prefixMatch")
            } else {
                tr!("monitor.prefixMismatch")
            };
            line.push_str(&format!(" · {status}"));
        }
        lines.push(line);
    }
    if let Some(hop) = &route.next_hop
        && !route.routers.iter().any(|r| r.address == *hop)
    {
        lines.push(format!("  {}  {hop}", tr!("monitor.nextHop")));
    }
    for router in route.routers {
        let label = if route.next_hop.as_ref() == Some(&router.address) {
            tr!("monitor.nextHop")
        } else {
            tr!("monitor.router")
        };
        let prefixes = if router.prefixes.is_empty() {
            tr!("monitor.noPublicPrefix").to_owned()
        } else {
            format!(
                "{} {}",
                tr!("monitor.advertisedPrefixes"),
                router.prefixes.join(", ")
            )
        };
        lines.push(format!("  {label}  {} · {prefixes}", router.address));
    }
    lines.join("\n")
}

pub(super) fn render(history: LinkHistory) -> String {
    let mut lines = if history.open_paths.is_empty() && history.routing.is_none() {
        let status = match history.samples.last() {
            Some(sample) if sample.route.is_none() => {
                sample.ended.map_or(tr!("monitor.noSelection"), end_label)
            }
            _ => tr!("monitor.notOpen"),
        };
        vec![status.to_owned()]
    } else {
        path_lines(&history.open_paths, history.routing.as_ref())
    };
    let channel_only = history.tcp_carrier == TcpCarrierState::Ready
        && history
            .routing
            .as_ref()
            .is_some_and(|r| r.mode.allows(ConnectionPath::Tcp))
        && !history
            .open_paths
            .iter()
            .any(|p| p.route.path == ConnectionPath::Tcp && (p.selected || p.selectable));
    let current = match history.tcp_carrier {
        TcpCarrierState::Ready if channel_only => tr!("monitor.carrier_only"),
        TcpCarrierState::Ready => tr!("monitor.carrier_ready"),
        TcpCarrierState::Connecting => tr!("monitor.carrier_connecting"),
        TcpCarrierState::Failed => tr!("monitor.carrier_failed"),
        TcpCarrierState::Idle => tr!("monitor.carrier_idle"),
    };
    if let Some(attempt) = &history.tcp_attempt {
        if attempt.stage != TcpStage::Ready
            || history.tcp_carrier != TcpCarrierState::Ready
            || channel_only
            || attempt.error.is_some()
        {
            lines.push(current.to_owned());
        }
        lines.push(tcp_attempt(attempt, history.now));
    } else if history.tcp_carrier == TcpCarrierState::Idle
        && let Some(r) = &history.routing
    {
        if r.mode.allows(ConnectionPath::Tcp) {
            lines.push(format!("{current}  locall links --try tcp {}", r.session));
        }
    } else {
        lines.push(current.to_owned());
    }
    if let Some(route) = history.ipv6_route {
        lines.push(ipv6_route(route));
    }
    if let Some(last) = history.samples.last()
        && let Some(rate) = last.rate
    {
        lines.push(format!(
            "{} · {}",
            tr!("list.traffic", traffic = rates(rate)),
            tr!("links.ago", seconds = (history.now - last.at) / 1000)
        ));
    }
    let samples = &history.samples;
    let total = samples.iter().filter(|s| s.route.is_some()).count();
    lines.push(tr!("links.samples", total = total));
    let events = samples
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(index, sample)| {
            let previous = samples[..index]
                .last()
                .filter(|p| sample.at - p.at <= 10_000);
            let text = event(previous, sample)?;
            let age = tr!("links.ago", seconds = (history.now - sample.at) / 1000);
            Some(format!("  {age}  {text}"))
        });
    lines.extend(events.take(6));
    lines.join("\n")
}

fn end_label(ended: LinkEnd) -> &'static str {
    match ended {
        LinkEnd::Idle => tr!("monitor.released"),
        LinkEnd::PathTimeout => tr!("monitor.path_timeout"),
        LinkEnd::NetworkChange => tr!("monitor.network_change"),
        LinkEnd::PeerRetired => tr!("monitor.peer_retired"),
        LinkEnd::PathRetired => tr!("monitor.path_retired"),
        LinkEnd::ConnectionTimeout => tr!("monitor.connection_timeout"),
        LinkEnd::PeerClosed => tr!("monitor.peer_closed"),
        LinkEnd::ConnectionClosed => tr!("monitor.connection_closed"),
    }
}

fn route(sample: &LinkSample) -> Option<String> {
    let mut name = live_path(sample.route.as_ref()?, sample.path_id.as_deref());
    if let Some(exit) = &sample.local_egress
        && exit.interface_id.is_some()
    {
        name.push_str(&format!(" · {}", network::local(exit)));
    }
    Some(name)
}

fn event(previous: Option<&LinkSample>, sample: &LinkSample) -> Option<String> {
    if previous.is_some() && sample.change.is_none() {
        return None;
    }
    let from = previous.and_then(route);
    let to = route(sample);
    let mut before = Vec::new();
    if sample.change == Some(LinkChange::Path)
        && from != to
        && let Some(from) = from
    {
        before.push(from);
    }
    if let Some(end) = sample.ended {
        before.push(end_label(end).into());
    }
    let mut text = before.join(" · ");
    if let Some(to) = to
        .as_deref()
        .or_else(|| sample.ended.is_none().then(|| tr!("monitor.noSelection")))
    {
        if !text.is_empty() {
            text.push_str(" → ");
        }
        text.push_str(to);
    }
    if let Some(label) = sample.decision_reason.and_then(decision) {
        text.push_str(&format!(" · {label}"));
    }
    if let Some(code) = sample.error_code.as_deref() {
        text.push_str(&format!(" · {}", control_error(code).unwrap_or(code)));
    } else if to.is_some() && previous.is_some_and(|p| p.error_code.is_some()) {
        text.push_str(&format!(" · {}", tr!("monitor.recovered")));
    }
    for (label, duration) in [
        (tr!("monitor.receiveGap"), sample.receive_gap_ms),
        (tr!("monitor.relayDuration"), sample.relay_duration_ms),
    ] {
        if let Some(ms) = duration {
            text.push_str(&format!(" · {label} {}", elapsed(ms as f64)));
        }
    }
    Some(text)
}

#[test]
fn fallback_keeps_the_exit_reason_on_the_old_path_and_survives_later_ticks() {
    let samples: Vec<LinkSample> = serde_json::from_value(serde_json::json!([
        {"at": 0, "path_id": "0", "route": {"path": "direct", "ip_version": 6, "rtt_ms": 28}},
        {"at": 5000, "path_id": "1", "route": {"path": "relay", "rtt_ms": 1100},
         "change": "path", "ended": "path_timeout", "decision_reason": "fallback", "receive_gap_ms": 4200},
        {"at": 10000, "path_id": "1", "route": {"path": "relay", "rtt_ms": 950},
         "decision_reason": "fallback"}
    ]))
    .unwrap();
    let change = event(Some(&samples[0]), &samples[1]).unwrap();
    let (old, new) = change.split_once(" → ").unwrap();
    assert!(old.contains("#0") && old.contains(tr!("monitor.path_timeout")));
    assert!(new.contains("#1") && new.contains(tr!("monitor.fallback")));
    assert!(new.contains("4.2 s"));
    assert!(event(Some(&samples[1]), &samples[2]).is_none());
}

#[test]
fn history_separates_the_device_state_from_a_previous_tcp_win() {
    let mut attempt: TcpAttempt = serde_json::from_value(serde_json::json!({
        "at": 0, "ip_version": 4, "source": "negotiated", "stage": "connected",
        "timings": {"exchange_ms": 31, "connect_ms": 23, "handshake_ms": 11},
        "families": [
            {"ip_version": 6, "stage": "dial", "elapsed_ms": 20, "dial_count": 4, "refused_count": 2},
            {"ip_version": 4, "stage": "connected", "elapsed_ms": 23}
        ]
    }))
    .unwrap();
    let pending = tcp_attempt(&attempt, 0);
    assert!(!pending.contains(tr!("monitor.tcpSuperseded")));
    assert!(pending.contains(&format!("{} 2", tr!("monitor.tcpRefused"))));
    attempt.stage = TcpStage::Ready;
    attempt.families[0].superseded = true;
    attempt.families[1].stage = TcpStage::Ready;
    let ready = render(LinkHistory {
        routing: None,
        open_paths: Vec::new(),
        tcp_carrier: TcpCarrierState::Idle,
        tcp_attempt: Some(attempt),
        ipv6_route: Some(Ipv6RouteInfo {
            interface: "en0".into(),
            gateway_count: Some(1),
            next_hop: Some("fe80::1".into()),
            prefix: Some(locall_core::Ipv6PrefixInfo {
                network: "2001:db8:1::/64".into(),
                from_socket: true,
                next_hop_advertises: Some(false),
            }),
            routers: vec![locall_core::Ipv6RouterInfo {
                address: "fe80::2".into(),
                prefixes: vec!["2001:db8:1::/64".into()],
            }],
        }),
        now: 2000,
        samples: Vec::new(),
    });
    assert!(ready.contains(tr!("monitor.carrier_idle")) && ready.contains(tr!("links.ready")));
    assert!(ready.contains("en0") && ready.contains("fe80::1"));
    assert!(ready.contains("fe80::2") && ready.contains(tr!("monitor.prefixMismatch")));
    assert!(
        ready
            .lines()
            .any(|line| line.contains("IPv6") && line.contains(tr!("monitor.tcpSuperseded")))
    );
    assert!(ready.contains(tr!("monitor.tcpHandshake")) && ready.contains(tr!("monitor.tcpDials")));
    assert!(ready.contains("31.0 ms") && !ready.contains(tr!("monitor.tcpValidate")));
}

#[test]
fn a_surviving_tcp_port_is_in_use_even_when_not_selectable() {
    let mut history: LinkHistory = serde_json::from_value(serde_json::json!({
        "now": 0, "samples": [], "tcp_carrier": "ready",
        "routing": {"session": "s", "mode": "auto", "parallel": 4, "ports": [],
                    "preference": {"strategy": "latency"}, "fallback": false},
        "open_paths": [{"id": "2", "selected": true, "selectable": false,
            "route": {"path": "tcp", "rtt_ms": 4}, "sent_packets": 1, "lost_packets": 0}]
    }))
    .unwrap();
    assert!(render(history.clone()).contains(tr!("monitor.carrier_ready")));
    history.open_paths.clear();
    assert!(render(history).contains(tr!("monitor.carrier_only")));
}
