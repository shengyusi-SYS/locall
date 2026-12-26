//! Keep the end of a path together with the route that replaced it.
use locall_core::{
    ConnectionPath, LinkEnd, LinkHistory, LinkSample, PathDecisionReason, TcpAttempt,
    TcpCarrierState, TcpSource, TcpStage,
};

use super::paths::{decision, hint, path_lines};
use crate::cli::{
    connection::{control_error, live_path, milliseconds, rates},
    network,
};

fn tcp_stage(stage: TcpStage) -> &'static str {
    match stage {
        TcpStage::Skipped => tr!("links.skipped"),
        TcpStage::Resolve => tr!("links.resolve"),
        TcpStage::Bind => tr!("links.bind"),
        TcpStage::Dial => tr!("links.dial"),
        TcpStage::Accept => tr!("links.accept"),
        TcpStage::Connected => tr!("links.connected"),
        TcpStage::Handshake => tr!("links.handshake"),
        TcpStage::Ready => tr!("links.ready"),
        TcpStage::Validate => tr!("monitor.tcpValidate"),
        TcpStage::Validated => tr!("links.validated"),
    }
}

fn tcp_attempt(attempt: &TcpAttempt, carrier: TcpCarrierState, now: i64) -> String {
    let source = match attempt.source {
        TcpSource::Fixed => tr!("network.fixed"),
        TcpSource::Negotiated => tr!("links.negotiated"),
        TcpSource::Listener => tr!("links.inbound"),
    };
    let stage = tcp_stage(attempt.stage);
    let age = tr!("links.ago", seconds = (now - attempt.at) / 1000);
    let mut text = format!("TCP · {stage} · {source}");
    if let Some(ip) = attempt.ip_version {
        text.push_str(&format!(" · IPv{ip}"));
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
        if carrier == TcpCarrierState::Ready {
            text.push_str(&format!("\n  {}", tr!("monitor.carrier_ready")));
        } else if let Some(hint) = hint(&err.code) {
            text.push_str(&format!("\n  {hint}"));
        }
    }
    let times = attempt.timings;
    let phases = [
        (tr!("monitor.tcpExchange"), times.exchange_ms),
        (tr!("monitor.tcpSync"), times.sync_ms),
        (tr!("monitor.tcpConnect"), times.connect_ms),
        (tr!("monitor.tcpValidate"), times.validate_ms),
    ]
    .into_iter()
    .filter_map(|(label, ms)| ms.map(|ms| format!("{label} {}", milliseconds(ms))))
    .collect::<Vec<_>>();
    if !phases.is_empty() {
        text.push_str(&format!("\n  {}", phases.join(" · ")));
    }
    // A connected socket can still lose the race during the handshake.
    let selected = attempt
        .ip_version
        .filter(|_| carrier == TcpCarrierState::Ready && attempt.stage != TcpStage::Skipped);
    for family in &attempt.families {
        let status = if let Some(error) = &family.error {
            crate::language::message(&error.message)
        } else if selected.is_some_and(|ip| ip != family.ip_version) {
            tr!("monitor.tcpSuperseded").to_owned()
        } else {
            tcp_stage(family.stage).to_owned()
        };
        text.push_str(&format!(
            "\n  IPv{}  {status} · {}",
            family.ip_version,
            milliseconds(family.elapsed_ms)
        ));
    }
    text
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
    if let Some(attempt) = &history.tcp_attempt {
        lines.push(tcp_attempt(attempt, history.tcp_carrier, history.now));
    } else {
        match history.tcp_carrier {
            TcpCarrierState::Ready => lines.push(tr!("monitor.carrier_ready").into()),
            TcpCarrierState::Connecting => lines.push(tr!("monitor.carrier_connecting").into()),
            TcpCarrierState::Failed => lines.push(tr!("monitor.carrier_failed").into()),
            TcpCarrierState::Idle => {
                if let Some(r) = &history.routing {
                    if r.mode.allows(ConnectionPath::Tcp) {
                        lines.push(format!(
                            "{}  locall links --try tcp {}",
                            tr!("links.noTcpAttempt"),
                            r.session
                        ));
                    }
                } else {
                    lines.push(tr!("links.noTcpAttempt").into());
                }
            }
        }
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
    if let Some(exit) = &sample.local_egress {
        name.push_str(&format!(" · {}", network::local(exit)));
    }
    Some(name)
}

fn event(previous: Option<&LinkSample>, sample: &LinkSample) -> Option<String> {
    let from = previous.and_then(route);
    let to = route(sample);
    // An end reason is a one-time event. Its absence on the next tick isn't another move.
    if sample.ended.is_none()
        && previous.is_some_and(|p| {
            from == to
                && p.local_egress == sample.local_egress
                && p.error_code == sample.error_code
                && p.decision_reason == sample.decision_reason
        })
    {
        return None;
    }
    let mut before = Vec::new();
    if from != to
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
    if let Some(reason) = sample.decision_reason
        && !matches!(
            reason,
            PathDecisionReason::Direct | PathDecisionReason::Relay
        )
    {
        text.push_str(&format!(" · {}", decision(reason)));
    }
    if let Some(code) = sample.error_code.as_deref() {
        text.push_str(&format!(" · {}", control_error(code).unwrap_or(code)));
    } else if to.is_some() && previous.is_some_and(|p| p.error_code.is_some()) {
        text.push_str(&format!(" · {}", tr!("monitor.recovered")));
    }
    Some(text)
}

#[test]
fn fallback_keeps_the_exit_reason_on_the_old_path_and_survives_later_ticks() {
    let samples: Vec<LinkSample> = serde_json::from_value(serde_json::json!([
        {"at": 0, "path_id": "0", "route": {"path": "direct", "ip_version": 6, "rtt_ms": 28}},
        {"at": 5000, "path_id": "1", "route": {"path": "relay", "rtt_ms": 1100},
         "ended": "path_timeout", "decision_reason": "fallback"},
        {"at": 10000, "path_id": "1", "route": {"path": "relay", "rtt_ms": 950},
         "decision_reason": "fallback"}
    ]))
    .unwrap();
    let change = event(Some(&samples[0]), &samples[1]).unwrap();
    let (old, new) = change.split_once(" → ").unwrap();
    assert!(old.contains("#0") && old.contains(tr!("monitor.path_timeout")));
    assert!(new.contains("#1") && new.contains(tr!("monitor.fallback")));
    assert!(event(Some(&samples[1]), &samples[2]).is_none());
}

#[test]
fn a_connected_socket_does_not_decide_the_tcp_race_until_the_carrier_is_ready() {
    let mut attempt: TcpAttempt = serde_json::from_value(serde_json::json!({
        "at": 0, "ip_version": 4, "source": "negotiated", "stage": "connected",
        "timings": {"exchange_ms": 31, "connect_ms": 23},
        "families": [
            {"ip_version": 6, "stage": "dial", "elapsed_ms": 20},
            {"ip_version": 4, "stage": "connected", "elapsed_ms": 23}
        ]
    }))
    .unwrap();
    let pending = tcp_attempt(&attempt, TcpCarrierState::Connecting, 0);
    assert!(!pending.contains(tr!("monitor.tcpSuperseded")));
    attempt.stage = TcpStage::Ready;
    let ready = tcp_attempt(&attempt, TcpCarrierState::Ready, 0);
    assert!(
        ready
            .lines()
            .any(|line| line.contains("IPv6") && line.contains(tr!("monitor.tcpSuperseded")))
    );
    assert!(ready.contains("31.0 ms") && !ready.contains(tr!("monitor.tcpValidate")));
}
