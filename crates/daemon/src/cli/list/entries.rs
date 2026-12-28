//! Use the same local address after accepting, editing or listing a service.
use std::{
    io::{self, Write},
    net::SocketAddr,
};

use anyhow::Result;
use locall_core::{NodeView, Protocol, ServiceConnection, ServiceDirection};
use locall_manage::{EntryAccess, EntryView};

use super::{
    connection_details, display_address, link_quality, policy_label, rates, table, unique_label,
};
use crate::cli::connection::entry_status;

pub(in crate::cli) fn address(view: &EntryView) -> String {
    let entry = &view.entry;
    if view.primary
        && view.adapter_id.as_deref() == Some("sunshine")
        && let Ok(addr) = entry.listen_addr.parse::<SocketAddr>()
        && addr.port() == 47989
    {
        return addr.ip().to_string();
    }
    display_address(
        entry.protocol,
        view.web_url.as_ref().unwrap_or(&entry.listen_addr),
    )
}

fn client_hint(view: &EntryView) -> Option<String> {
    if view.entry.protocol != Protocol::Tcp
        || view.adapter_id.is_some()
        || view.web_url.is_some()
        || view.access != EntryAccess::Ready
    {
        return None;
    }
    let address = view.entry.listen_addr.parse::<SocketAddr>().ok()?;
    for name in [&view.endpoint_name, &view.service_name]
        .into_iter()
        .flatten()
    {
        let name = name.trim().to_ascii_lowercase();
        if matches!(name.as_str(), "ssh" | "openssh") {
            return Some(format!("ssh -p {} {}", address.port(), address.ip()));
        }
        if matches!(
            name.rsplit([' ', '.', '_', '-']).next(),
            Some("smb" | "samba")
        ) && address.port() != 445
        {
            return Some(tr!("list.smbPort").into());
        }
    }
    None
}

fn next_step(view: &EntryView) -> Option<String> {
    use EntryAccess::*;
    let entry = &view.entry;
    let id = unique_label(&entry.id);
    let peer = unique_label(&entry.peer_id);
    let service = unique_label(&entry.service_id);
    Some(match view.access {
        Paused | Blocked => format!("locall entry update {id} --enabled true"),
        ServiceDisabled => format!("locall entry update {id} --service-enabled true"),
        ProviderDisabled => return None,
        PortInUse => format!(
            "locall entry use {peer} {service} --endpoint {}",
            entry.endpoint_id
        ),
        GroupConflict => tr!("entry.freeGroup").into(),
        ApprovalRequired => format!("locall entry use {peer} {service} --review-script"),
        PairingRequired => "locall pair".into(),
        GrantRequired => format!("locall service remote {peer} --refresh"),
        Disconnected => format!("locall links --check {peer}"),
        UdpUnavailable | TcpUnavailable | RelayUnavailable => {
            crate::cli::links::history_command(peer, &entry.service_id, ServiceDirection::Outgoing)
        }
        TargetUnavailable => tr!("entry.checkTarget").into(),
        Ready | Stopped | Revoked | NeedsMapping | WaitingForTarget | Reconnecting
        | AdapterUnsupported => return None,
    })
}

fn service_details(
    view: &EntryView,
    connection: Option<&ServiceConnection>,
    details: bool,
    extra: &mut Vec<String>,
) {
    if details {
        let mode = view.link_mode.map_or_else(
            || "—".into(),
            |m| policy_label(m, view.parallel.unwrap_or_default()),
        );
        extra.push(tr!(
            "list.policy",
            mode = mode,
            service = view.entry.service_id
        ));
    }
    let Some(link) = connection else { return };
    if link.path.is_some() {
        extra.push(format!("  {}", link_quality(connection)));
    }
    if let Some(rate) = link.traffic.rate {
        extra.push(tr!("list.traffic", traffic = rates(rate)));
    }
    if details {
        extra.push(connection_details(link));
        if view.access == EntryAccess::Ready
            && let Some(command) = super::interrupted_history(link)
        {
            extra.push(format!("  {command}"));
        }
    }
}

fn row(group: Vec<&EntryView>, node: Option<&NodeView>, details: bool) -> ([String; 4], String) {
    let primary = group.iter().copied().find(|v| v.primary);
    let first = primary.unwrap_or(group[0]);
    let connection = node.and_then(|n| first.connection(n));
    let grouped = first.adapter_id.is_some();
    let multiple = !grouped && group.len() > 1;
    let local = if multiple {
        tr!("list.entries", count = group.len())
    } else {
        primary.map_or_else(|| "—".into(), address)
    };
    let status = if group.iter().all(|v| v.access == first.access) {
        entry_status(first, connection)
    } else {
        let ready = group.iter().filter(|v| v.access.usable()).count();
        tr!("list.entriesReady", ready = ready, total = group.len())
    };
    let mut extra = Vec::new();
    let sunshine = first.adapter_id.as_deref() == Some("sunshine");
    if sunshine && first.primary && first.access == EntryAccess::Ready {
        extra.push(if first.entry.discovered {
            tr!("list.chooseHost").into()
        } else {
            tr!("list.manualHost").into()
        });
    }
    let last_failure = connection
        .and_then(|link| link.last_attempt.as_ref())
        .and_then(|attempt| Some((&attempt.endpoint_id, &attempt.error.as_ref()?.code)));
    for view in group {
        let entry = &view.entry;
        if multiple || (grouped && details) {
            let name = view
                .endpoint_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(if grouped {
                    tr!("list.channel")
                } else {
                    tr!("list.port")
                });
            let label = crate::language::channel(sunshine, name);
            let local = if grouped {
                display_address(entry.protocol, &entry.listen_addr)
            } else {
                address(view)
            };
            let line = format!("  {label} · {local}");
            extra.push(
                if matches!(
                    view.access,
                    EntryAccess::ServiceDisabled | EntryAccess::ProviderDisabled
                ) {
                    line
                } else {
                    format!("{line} · {}", entry_status(view, None))
                },
            );
        }
        if details {
            extra.push(format!("  {} {}", tr!("list.entryId"), entry.id));
            if let Some(hint) = client_hint(view) {
                extra.push(format!("  {hint}"));
            }
        }
        if (view.entry.id == first.entry.id
            || !grouped && view.access != EntryAccess::ServiceDisabled)
            && let Some(hint) = next_step(view)
        {
            let line = format!("  {hint}");
            if !extra.contains(&line) {
                extra.push(line);
            }
        }
        if (details || grouped && view.primary && !view.access.usable())
            && let Some(error) = &entry.last_error
            && last_failure != Some((&entry.endpoint_id, &error.code))
        {
            extra.push(tr!(
                "list.lastError",
                error = crate::language::message(&error.message)
            ));
        }
    }
    service_details(first, connection, details, &mut extra);
    let service = first
        .service_name
        .as_deref()
        .unwrap_or_else(|| unique_label(&first.entry.service_id));
    let peer = first
        .peer_name
        .as_deref()
        .unwrap_or_else(|| unique_label(&first.entry.peer_id));
    (
        [service.into(), peer.into(), local, status],
        extra.join("\n"),
    )
}

pub(super) fn render(
    entries: &[EntryView],
    node: Option<&NodeView>,
    details: bool,
    remote: Option<&str>,
    empty: &str,
) -> String {
    let rows = crate::entries::by_service(entries)
        .into_iter()
        .map(|group| row(group, node, details));
    let mut text = table(
        [
            tr!("common.service"),
            tr!("common.device"),
            tr!("list.local"),
            tr!("common.status"),
        ],
        rows,
        empty,
    );
    if let Some(host) = remote
        && !entries.is_empty()
    {
        let name = node.map_or(host, |node| node.name.as_str());
        text.insert_str(0, &tr!("list.managed", name = name));
    }
    if entries
        .iter()
        .any(|view| view.access == EntryAccess::Stopped)
    {
        text.push_str("\n  locall forwarding start");
    }
    text
}

pub(in crate::cli) fn saved_entries(control: &super::Control, entries: &[EntryView]) -> Result<()> {
    writeln!(
        io::stdout(),
        "{}",
        render(
            entries,
            None,
            false,
            control.remote_host(),
            tr!("list.noPorts")
        )
    )?;
    Ok(())
}

#[test]
fn entry_summary_keeps_urls_and_only_omits_the_default_moonlight_port() {
    let mut view: EntryView = serde_json::from_value(serde_json::json!({
        "id":"local-id", "peer_id":"nas", "service_id":"photos", "endpoint_id":"web",
        "protocol":"tcp", "discovered":false, "primary":true, "enabled":true, "status":"listening",
        "listen_addr":"127.0.0.1:8080", "web_url":"http://127.0.0.1:8080/gallery",
        "access":"ready"
    }))
    .unwrap();
    assert_eq!(address(&view), "http://127.0.0.1:8080/gallery");
    view.web_url = None;
    view.service_name = Some("SSH".into());
    assert_eq!(client_hint(&view).as_deref(), Some("ssh -p 8080 127.0.0.1"));
    view.adapter_id = Some("sunshine".into());
    assert_eq!(address(&view), "127.0.0.1:8080");
    view.entry.listen_addr = "127.0.0.1:47989".into();
    assert_eq!(address(&view), "127.0.0.1");
}
