//! Live service paths, probe results and issue history share the same labels.
use std::io::{self, Write};

use anyhow::Result;
use locall_core::{
    CoreError, LinkMode, OpenPath, Parallelism, PathAction, PathDecisionReason, PathResult,
    PathStrategy, ServiceDirection, ServicePaths, ServiceRouting,
};
use reqwest::Method;

use crate::cli::{
    Control,
    connection::{bytes, live_path, milliseconds, route_label},
    interactive, link_label, network, show, unique_label,
};

pub(super) fn strategy_label(strategy: PathStrategy) -> &'static str {
    match strategy {
        PathStrategy::Direct => tr!("monitor.preferDirect"),
        PathStrategy::Tcp => tr!("monitor.preferTcp"),
        PathStrategy::Relay => tr!("monitor.preferRelay"),
        PathStrategy::Latency => tr!("monitor.preferLatency"),
        PathStrategy::Bandwidth => tr!("monitor.preferBandwidth"),
    }
}

pub(super) fn decision(reason: PathDecisionReason) -> &'static str {
    match reason {
        PathDecisionReason::Required => tr!("monitor.required"),
        PathDecisionReason::Temporary => tr!("monitor.temporary"),
        PathDecisionReason::Pinned => tr!("monitor.pinned"),
        PathDecisionReason::Fallback => tr!("monitor.fallback"),
        PathDecisionReason::Direct => tr!("monitor.direct"),
        PathDecisionReason::Relay => tr!("monitor.relay"),
        PathDecisionReason::Latency => tr!("monitor.latency"),
        PathDecisionReason::Bandwidth => tr!("monitor.bandwidth"),
        PathDecisionReason::Quality => tr!("monitor.quality"),
        PathDecisionReason::Trial => tr!("monitor.trial"),
        PathDecisionReason::Delivery => tr!("monitor.delivery"),
        PathDecisionReason::Restored => tr!("monitor.restored"),
    }
}

pub(super) fn service_label(s: &ServicePaths) -> String {
    let peer = s
        .peer_name
        .as_deref()
        .unwrap_or_else(|| unique_label(&s.peer_id));
    let name = s
        .service_name
        .as_deref()
        .unwrap_or_else(|| unique_label(&s.service_id));
    let direction = match s.direction {
        ServiceDirection::Incoming => tr!("links.providing"),
        ServiceDirection::Outgoing => tr!("links.using"),
    };
    format!("{name} · {direction} {peer}")
}

pub(super) fn route(p: &OpenPath) -> String {
    let mut name = live_path(&p.route, None);
    if let Some(port) = p.udp_client_port {
        name.push_str(&format!(" :{port}"));
    }
    format!("{name} · {}", milliseconds(p.route.rtt_ms))
}

pub(super) fn path_lines(paths: &[OpenPath], routing: Option<&ServiceRouting>) -> Vec<String> {
    let current = paths.iter().find(|p| p.selected);
    let mut lines = vec![match current {
        Some(p) => format!("{}  {}", tr!("monitor.selected"), route(p)),
        None => tr!("monitor.noSelection").into(),
    }];
    if let Some(r) = routing {
        let pref = &r.preference;
        let policy = if r.mode == LinkMode::Auto {
            strategy_label(pref.strategy)
        } else {
            link_label(&r.mode)
        };
        let id = current.map_or_else(|| r.session.clone(), |p| format!("{}.{}", r.session, p.id));
        let mut summary = if r.mode == LinkMode::Auto {
            format!("  {policy}")
        } else {
            format!("  {} · {policy}", tr!("monitor.required"))
        };
        if let Some(pin) = &pref.pinned {
            let name = route_label(pin.path, None, pin.ip_version, pin.relay_host.as_deref());
            summary.push_str(&format!(" · {} {name}", tr!("monitor.pinned")));
        }
        if let Some(reason) = r.decision_reason
            && !matches!(
                reason,
                PathDecisionReason::Direct
                    | PathDecisionReason::Relay
                    | PathDecisionReason::Required
                    | PathDecisionReason::Pinned
                    | PathDecisionReason::Fallback
            )
        {
            lines[0].push_str(&format!(" · {}", decision(reason)));
        }
        if r.fallback {
            summary.push_str(&format!(" · {}", tr!("monitor.fallback")));
        }
        if r.parallel != Parallelism::Single && !r.ports.is_empty() {
            summary.push_str(&tr!(
                "links.parallel",
                active = r.ports.len(),
                limit = r.parallel as u8
            ));
        }
        lines.push(format!("{summary} · {id}"));
        if r.parallel != Parallelism::Single {
            for port in &r.ports {
                lines.push(format!(
                    "    {} ⇄ {}  ·  {}  ·  ↑ {}  ↓ {}",
                    port.local_port,
                    port.remote_port,
                    milliseconds(port.rtt_ms),
                    bytes(port.sent_bytes),
                    bytes(port.received_bytes)
                ));
            }
            if let Some(ms) = r.port_retry_in_ms {
                let retry = if ms == 0 {
                    tr!("monitor.portRetryDue").to_owned()
                } else {
                    format!(
                        "{} · {}",
                        tr!("monitor.portRetry"),
                        tr!("links.inSeconds", seconds = ms.div_ceil(1000))
                    )
                };
                lines.push(format!("    {retry}"));
            }
        }
    }
    for p in paths.iter().filter(|p| !p.selected) {
        let label = match routing {
            Some(r) if p.selectable => format!("{}.{}", r.session, p.id),
            Some(_) => tr!("links.excluded").into(),
            None => tr!("links.open").into(),
        };
        lines.push(format!("  {label}  {}", route(p)));
    }
    lines
}

pub(super) fn service(s: &ServicePaths) -> String {
    let mut lines = path_lines(&s.open_paths, Some(&s.routing));
    if let Some(exit) = &s.local_egress {
        lines.push(format!(
            "  {}  {}",
            tr!("network.egress"),
            network::local(exit)
        ));
    }
    format!("{}\n{}", service_label(s), lines.join("\n"))
}

pub(super) fn services(items: Vec<ServicePaths>) -> String {
    if items.is_empty() {
        return tr!("links.noPaths").into();
    }
    let mut text = items
        .iter()
        .map(|item| {
            let mut text = service(item);
            let r = &item.routing;
            if r.preference.pinned.is_some() || r.preference.temporary.is_some() {
                text.push_str(&format!("\n  locall links --auto {}", r.session));
            } else if r.fallback || !item.open_paths.iter().any(|p| p.selected) {
                let command =
                    super::history_command(&item.peer_id, &item.service_id, item.direction);
                text.push_str(&format!("\n  {command}"));
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if interactive::available(false) {
        text.push_str(&format!(
            "\n\n{}  locall links --choose",
            tr!("links.choose")
        ));
    }
    text
}

pub(super) async fn apply(
    control: &Control,
    session: &str,
    action: PathAction,
    json: bool,
) -> Result<Option<String>> {
    let value = control
        .send(Method::POST, &["links", "paths", session], &action)
        .await
        .inspect_err(|err| {
            if !json
                && let Some(error) = err.downcast_ref::<CoreError>()
                && let Some(hint) = hint(&error.code)
            {
                eprintln!("{hint}");
            }
        })?;
    if json {
        show(value, true, &[], "")?;
        return Ok(None);
    }
    let (text, alternative) = result(session, action, serde_json::from_value(value)?);
    writeln!(io::stdout(), "{text}")?;
    Ok(alternative)
}

fn result(session: &str, action: PathAction, result: PathResult) -> (String, Option<String>) {
    let mut lines = Vec::new();
    let mut alternative = None;
    let mut selected = result
        .selected
        .as_ref()
        .map(|id| format!("{session}.{id}"))
        .unwrap_or_else(|| tr!("monitor.noSelection").into());
    for probe in result.probes {
        let current = result.selected.as_ref() == Some(&probe.path_id);
        let latency = match (probe.rtt_ms, probe.error) {
            (_, Some(error)) => crate::language::message(&error.message),
            (Some(ms), _) => {
                if !current {
                    alternative = Some(probe.path_id.clone());
                }
                milliseconds(ms)
            }
            _ => "—".into(),
        };
        if current {
            selected.push_str(&format!(" · {latency}"));
        } else {
            lines.push(format!("{session}.{}  {latency}", probe.path_id));
        }
    }
    let label = match action {
        PathAction::Prefer { strategy } => {
            lines.push(tr!("links.saved", strategy = strategy_label(strategy)));
            tr!("monitor.selected")
        }
        PathAction::Pin { path_id } if result.selected.as_ref() == Some(&path_id) => {
            tr!("monitor.pinned")
        }
        PathAction::Select { path_id } if result.selected.as_ref() == Some(&path_id) => {
            tr!("monitor.temporary")
        }
        PathAction::Auto => tr!("links.autoRestored"),
        PathAction::Optimize | PathAction::Select { .. } | PathAction::Pin { .. } => {
            alternative = None;
            tr!("monitor.selected")
        }
        _ => tr!("monitor.selected"),
    };
    let summary = if result.selected.is_some() {
        format!("{label}  {selected}")
    } else {
        selected
    };
    lines.insert(0, summary);
    if result.waiting_for_traffic {
        lines.push(tr!("monitor.waitForTraffic").to_owned());
    }
    (lines.join("\n"), alternative)
}

pub(super) fn hint(code: &str) -> Option<&'static str> {
    Some(match code {
        "TCP_NO_ADDRESS" => tr!("monitor.checkAddress"),
        "TCP_BIND_FAILED" => tr!("monitor.checkBind"),
        "TCP_DIAL_FAILED" | "TCP_ACCEPT_FAILED" => tr!("monitor.checkFirewall"),
        "TCP_HANDSHAKE_FAILED" | "TCP_SIGNAL_TIMEOUT" | "TCP_VALIDATION_FAILED" => {
            tr!("monitor.checkPeer")
        }
        "PATH_SESSION_GONE" | "PATH_RETIRED" | "PATH_EXCLUDED" => "locall links --paths",
        _ => return None,
    })
}

#[test]
fn successful_relay_check_keeps_the_current_route_and_offers_the_alternative() {
    let (text, alternative) = result(
        "abc",
        PathAction::TryRelay,
        PathResult {
            probes: vec![locall_core::PathProbe {
                path_id: "2".into(),
                rtt_ms: Some(31.5),
                error: None,
            }],
            selected: Some("1".into()),
            waiting_for_traffic: false,
        },
    );
    assert!(text.lines().next().unwrap().contains("abc.1"));
    assert!(text.contains("abc.2  31.5 ms"));
    assert_eq!(alternative.as_deref(), Some("2"));
}
