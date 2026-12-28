use std::io::{self, Write};

use anyhow::{Context, Result};
use locall_core::{
    DiscoveryCheck, FixedAddressState, LanDiscoveryStatus, LinkCheck, LinkDiagnosis, LinkReport,
    PathAction, ProxyCheck, RelayHealth, RelayProbe, ServiceDirection, StationKind, StationResult,
    StationStatus,
};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Control, device_id, show, table::table};

mod choose;
mod history;
mod paths;

pub(super) fn history_command(peer: &str, service: &str, direction: ServiceDirection) -> String {
    let peer = super::unique_label(peer);
    let direction = match direction {
        ServiceDirection::Incoming => "incoming",
        ServiceDirection::Outgoing => "outgoing",
    };
    format!("locall links --history {peer} --service-id {service} --direction {direction}")
}

#[derive(clap::Args)]
pub(crate) struct Links {
    #[arg(long, group = "operation", value_name = "DEVICE", help = tr!("help.linkCheck"))]
    check: Option<String>,
    #[arg(long, group = "operation", value_name = "DEVICE", help = tr!("help.linkHistory"))]
    history: Option<String>,
    #[arg(long, requires_all = ["history", "direction"], help = tr!("help.linkService"))]
    service_id: Option<String>,
    #[arg(long, requires = "service_id", value_parser = ["incoming", "outgoing"], help = tr!("help.linkDirection"))]
    direction: Option<String>,
    #[arg(long, group = "operation", help = tr!("help.reprobe"))]
    reprobe: bool,
    #[arg(long, group = "operation", value_name = "HOST", help = tr!("help.probeRelay"))]
    probe_relay: Option<String>,
    #[arg(long, group = "operation", help = tr!("help.paths"))]
    paths: bool,
    #[arg(long, group = "operation", help = tr!("help.choosePath"))]
    pub(super) choose: bool,
    #[arg(long, group = "operation", num_args = 2, value_names = ["SESSION", "STRATEGY"], help = tr!("help.prefer"))]
    prefer: Option<Vec<String>>,
    #[arg(long, group = "operation", value_name = "SESSION.PATH", help = tr!("help.pathProbe"))]
    probe: Option<String>,
    #[arg(long = "try", group = "operation", num_args = 2, value_names = ["MODE", "SESSION"], help = tr!("help.tryPath"))]
    try_path: Option<Vec<String>>,
    #[arg(long, group = "operation", value_name = "SESSION.PATH", help = tr!("help.pathSelect"))]
    select: Option<String>,
    #[arg(long, group = "operation", value_name = "SESSION.PATH", help = tr!("help.pathPin"))]
    pin: Option<String>,
    #[arg(long, group = "operation", value_name = "SESSION", help = tr!("help.pathOptimize"))]
    optimize: Option<String>,
    #[arg(long, group = "operation", value_name = "SESSION", help = tr!("help.pathAuto"))]
    auto: Option<String>,
}

impl Links {
    fn action(&self) -> Result<Option<(&str, PathAction)>> {
        if let Some([session, value]) = self.prefer.as_deref() {
            let strategy =
                serde_json::from_value(json!(value)).context(tr!("links.invalidStrategy"))?;
            return Ok(Some((session, PathAction::Prefer { strategy })));
        }
        let action = if let Some(path) = self
            .probe
            .as_ref()
            .or(self.select.as_ref())
            .or(self.pin.as_ref())
        {
            let (session, id) = path
                .split_once('.')
                .filter(|(s, p)| !s.is_empty() && p.parse::<u32>().is_ok())
                .context(tr!("links.invalidPath"))?;
            let path_id = id.to_owned();
            let action = if self.probe.is_some() {
                PathAction::Probe { path_id }
            } else if self.pin.is_some() {
                PathAction::Pin { path_id }
            } else {
                PathAction::Select { path_id }
            };
            (session, action)
        } else if let Some([mode, id]) = self.try_path.as_deref() {
            let action = match mode.as_str() {
                "udp-new" => PathAction::TryUdpNew,
                "udp6" => PathAction::TryUdp6,
                "udp4" => PathAction::TryUdp4,
                "tcp" => PathAction::TryTcp,
                "relay" => PathAction::TryRelay,
                "tcp6" => PathAction::TryTcp6,
                "tcp4" => PathAction::TryTcp4,
                _ => anyhow::bail!("{}", tr!("help.tryPath")),
            };
            (id.as_str(), action)
        } else if let Some(id) = &self.optimize {
            (id.as_str(), PathAction::Optimize)
        } else if let Some(id) = &self.auto {
            (id.as_str(), PathAction::Auto)
        } else {
            return Ok(None);
        };
        Ok(Some(action))
    }

    pub(super) async fn execute(self, control: &Control, json_output: bool) -> Result<()> {
        if self.choose {
            return choose::run(control).await;
        }
        if let Some((session, action)) = self.action()? {
            if let Some(id) = paths::apply(control, session, action, json_output).await? {
                writeln!(
                    io::stdout(),
                    "{}  locall links --select {session}.{id}",
                    tr!("links.switch")
                )?;
            }
            return Ok(());
        }
        if self.paths {
            let value = control.get(&["links", "paths"]).await?;
            display(value, json_output, paths::services)
        } else if let Some(host) = &self.probe_relay {
            let value = control
                .send(Method::POST, &["links", "relays", host, "probe"], &())
                .await?;
            display(value, json_output, relay_probe)
        } else if let Some(device) = &self.check {
            let id = device_id(control, device).await?;
            let value = control
                .send(Method::POST, &["links", "check", &id], &())
                .await?;
            display(value, json_output, check)
        } else if let Some(device) = &self.history {
            let id = device_id(control, device).await?;
            let mut query = vec![("peer_id", id.as_str())];
            if let (Some(service), Some(direction)) = (&self.service_id, &self.direction) {
                query.extend([
                    ("service_id", service.as_str()),
                    ("direction", direction.as_str()),
                ]);
            }
            let value = control.query(&["links", "history"], &query).await?;
            display(value, json_output, history::render)
        } else if self.reprobe {
            control
                .send(Method::POST, &["links", "reprobe"], &())
                .await?;
            show(
                json!({ "requested": true }),
                json_output,
                &[],
                tr!("monitor.probeRequested"),
            )
        } else {
            display(control.get(&["links"]).await?, json_output, report)
        }
    }
}

fn display<T: DeserializeOwned>(
    value: Value,
    json_output: bool,
    render: impl FnOnce(T) -> String,
) -> Result<()> {
    if json_output {
        return show(value, true, &[], "");
    }
    let text = render(serde_json::from_value(value)?);
    writeln!(io::stdout(), "{text}")?;
    Ok(())
}

fn relay_probe(relay: RelayProbe) -> String {
    let status = outcome(relay.status, None);
    let rtt = relay
        .rtt_ms
        .map(|ms| format!(" · {ms:.1} ms"))
        .unwrap_or_default();
    format!("{}  {status}{rtt}", relay.host)
}

fn kind(value: StationKind) -> &'static str {
    match value {
        StationKind::Relay => tr!("stations.kind_relay"),
        StationKind::Https => tr!("stations.kind_https"),
        StationKind::QadV4 => tr!("stations.kind_qad_v4"),
        StationKind::QadV6 => tr!("stations.kind_qad_v6"),
        StationKind::StunV4 => tr!("stations.kind_stun_v4"),
        StationKind::StunV6 => tr!("stations.kind_stun_v6"),
        StationKind::PkarrPublish => tr!("stations.kind_pkarr_publish"),
        StationKind::PkarrLookup => tr!("stations.kind_pkarr_lookup"),
        StationKind::DnsLookup => tr!("stations.kind_dns_lookup"),
    }
}

fn outcome(status: StationStatus, result: Option<&StationResult>) -> String {
    use StationStatus::*;
    let label = match status {
        Untested => tr!("stations.status_untested"),
        Standby => tr!("stations.status_standby"),
        Success => tr!("stations.status_success"),
        NoAddress => tr!("stations.status_no_address"),
        Missing => tr!("stations.status_missing"),
        InvalidRecord => tr!("stations.status_invalid_record"),
        ResolveFailed => tr!("stations.status_resolve_failed"),
        Denied => tr!("stations.status_denied"),
        Incompatible => tr!("stations.status_incompatible"),
        Failed => tr!("stations.status_failed"),
        TimedOut => tr!("stations.status_timed_out"),
        Cancelled => tr!("stations.status_cancelled"),
        Closed => tr!("stations.status_closed"),
        Disconnected => tr!("stations.status_disconnected"),
    };
    match result
        .filter(|r| r.status == status)
        .and_then(|r| r.http_status)
    {
        Some(code) => format!("{label} · HTTP {code}"),
        None => label.to_owned(),
    }
}

fn report(report: LinkReport) -> String {
    let homes: Vec<_> = report
        .relays
        .iter()
        .filter(|r| r.health == RelayHealth::Connected)
        .map(|r| r.host.as_str())
        .collect();
    let home = if report.relays.is_empty() {
        tr!("monitor.disabled").to_owned()
    } else if homes.is_empty() {
        tr!("monitor.noHome").to_owned()
    } else {
        homes.join(", ")
    };
    let mapping = match (report.mapped_v4, report.mapped_v6) {
        (true, true) => "IPv4 / IPv6",
        (true, false) => "IPv4",
        (false, true) => "IPv6",
        _ if report.probes_enabled => tr!("monitor.notObserved"),
        _ => tr!("monitor.disabled"),
    };
    let rows = report.stations.iter().map(|s| {
        let result = s.last_result.as_ref();
        let status = if s.in_flight > 0 {
            let mut text = tr!("stations.running").to_owned();
            if let Some(last) = result {
                text.push_str(&format!(
                    " · {} {}",
                    tr!("stations.lastResult"),
                    outcome(last.status, result)
                ));
            }
            text
        } else if s.kind == StationKind::Relay && s.status == StationStatus::Success {
            tr!("stations.handshake").to_owned()
        } else {
            outcome(s.status, result)
        };
        let mut notes = Vec::new();
        if s.control_at.is_some() {
            notes.push(tr!("stations.controlUsed"));
        }
        if s.service_at.is_some() {
            notes.push(tr!("stations.serviceUsed"));
        }
        if let Some(local) = result.and_then(|r| r.local_record) {
            notes.push(if local {
                tr!("monitor.localRecord")
            } else {
                tr!("monitor.remoteRecord")
            });
        }
        let note = if notes.is_empty() {
            String::new()
        } else {
            format!("  {}", notes.join(" · "))
        };
        (
            [
                s.host.clone(),
                kind(s.kind).into(),
                status,
                format!("{} / {}", s.successes, s.attempts),
                result.map_or_else(|| "—".into(), |r| format!("{:.1} ms", r.elapsed_ms)),
            ],
            note,
        )
    });
    let stations = table(
        [
            tr!("links.host"),
            tr!("links.operation"),
            tr!("stations.status"),
            tr!("stations.ratio"),
            tr!("stations.duration"),
        ],
        rows,
        tr!("stations.empty"),
    );
    let lan = match report.lan.status {
        LanDiscoveryStatus::Active => tr!("common.on").to_owned(),
        LanDiscoveryStatus::Disabled => tr!("common.off").to_owned(),
        LanDiscoveryStatus::Unavailable => report
            .lan
            .reason
            .as_deref()
            .map(crate::language::message)
            .unwrap_or_else(|| tr!("settings.unknown").into()),
    };
    let mut lines = vec![
        format!("{}  {lan}", tr!("network.lan")),
        format!("{}  {home}", tr!("monitor.home")),
        format!("{}  {mapping}", tr!("monitor.mapping")),
    ];
    let shared_port = report.udp_listen_addresses == report.tcp_listen_addresses;
    if !report.udp_listen_addresses.is_empty() {
        lines.push(format!(
            "{}  {}",
            if shared_port {
                tr!("network.direct")
            } else {
                tr!("network.udp")
            },
            addresses(&report.udp_listen_addresses)
        ));
    }
    if let Some(error) = report.tcp_listen_error {
        lines.push(format!(
            "{}  {} · {}",
            tr!("network.tcp"),
            crate::language::message(&error.message),
            error.code
        ));
    } else if !shared_port && !report.tcp_listen_addresses.is_empty() {
        lines.push(format!(
            "{}  {}",
            tr!("network.tcp"),
            addresses(&report.tcp_listen_addresses)
        ));
    }
    format!("{}\n\n{stations}", lines.join("\n"))
}

fn addresses(values: &[impl ToString]) -> String {
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("  ")
}

fn discovery(label: &str, d: &DiscoveryCheck) -> String {
    let mut hints = d.relay_hosts.clone();
    if d.has_direct_hints {
        hints.push(tr!("monitor.directHint").into())
    }
    let summary = if !hints.is_empty() {
        hints.join(" · ")
    } else if !d.enabled {
        tr!("monitor.lookup_disabled").into()
    } else if d.records > 0 {
        tr!("monitor.lookup_empty").into()
    } else if d.timed_out {
        tr!("monitor.lookup_timedOut").into()
    } else if d.failures > 0 {
        tr!("monitor.lookup_failed").into()
    } else if d.missing > 0 {
        tr!("monitor.lookup_missing").into()
    } else {
        tr!("monitor.lookup_noResult").into()
    };
    let mut text = format!("{label}  {summary}");
    for source in &d.sources {
        let r = &source.result;
        text.push_str(&format!(
            "\n  {} · {} · {} · {:.1} ms",
            kind(source.kind),
            source.host,
            outcome(r.status, Some(r)),
            r.elapsed_ms
        ));
    }
    text
}

fn check(check: LinkCheck) -> String {
    use LinkDiagnosis::*;
    let mut lines = Vec::new();
    let advice = match check.diagnosis {
        Responded | DirectoryError => None,
        FixedMismatch => Some(tr!("monitor.check_fixed_mismatch")),
        FixedUnreachable => Some(tr!("monitor.check_fixed_unreachable")),
        PeerUnreachable => Some(tr!("monitor.check_peer_unreachable")),
        NoDiscovery => Some(tr!("monitor.check_no_discovery")),
        LanMissing => Some(tr!("monitor.check_lan_missing")),
        ProxyUnreachable => Some(tr!("monitor.check_proxy_unreachable")),
        RelayUnavailable => Some(tr!("monitor.check_relay_unavailable")),
        RecordMissing => Some(tr!("monitor.check_record_missing")),
        LookupFailed => Some(tr!("monitor.check_lookup_failed")),
    };
    if let Some(advice) = advice {
        lines.push(advice.to_owned());
    }
    let response = match &check.directory_error {
        Some(e) => format!("{} · {}", crate::language::message(&e.message), e.code),
        None => tr!("monitor.responded").into(),
    };
    lines.extend([
        format!(
            "{}  {response} · {:.1} ms",
            tr!("monitor.directory"),
            check.directory_ms
        ),
        discovery(tr!("monitor.localRecord"), &check.local),
        discovery(tr!("monitor.remoteRecord"), &check.remote),
    ]);
    for (label, values) in [
        (tr!("network.lan"), check.lan_addresses),
        (tr!("network.history"), check.history_addresses),
    ] {
        if !values.is_empty() {
            lines.push(format!("{label}  {}", values.join("  ")));
        }
    }
    for item in check.fixed_addresses {
        let status = match item.state {
            FixedAddressState::Reachable => tr!("network.reachable"),
            FixedAddressState::Unresolved => tr!("network.unresolved"),
            FixedAddressState::Unreachable => tr!("network.unreachable"),
            FixedAddressState::IdentityMismatch => tr!("network.mismatch"),
            FixedAddressState::Verified => tr!("network.verified"),
        };
        let mut label = item.address;
        let resolved = addresses(&item.resolved);
        if !resolved.is_empty() && !label.ends_with(&resolved) {
            label.push_str(&format!(" → {resolved}"));
        }
        lines.push(format!("{}  {label} · {status}", tr!("network.fixed")));
    }
    let proxy = match check.proxy {
        ProxyCheck::Disabled => None,
        ProxyCheck::Reachable => Some(tr!("monitor.proxy_reachable")),
        ProxyCheck::Refused => Some(tr!("monitor.proxy_refused")),
        ProxyCheck::Unavailable => Some(tr!("monitor.proxy_unavailable")),
        ProxyCheck::TimedOut => Some(tr!("monitor.proxy_timed_out")),
    };
    if let Some(status) = proxy {
        lines.push(format!("{}  {status}", tr!("monitor.proxyPort")));
    }
    lines.join("\n")
}
