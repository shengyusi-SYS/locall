//! Describe the configured policy and the actual local exit separately.
use std::io::{self, Write};

use anyhow::Result;
use locall_core::{CellularPolicy, Egress, InterfaceKind, LocalEgress, NetworkInterfaces};

use super::{Control, show, table::table};

pub(super) fn policy(egress: &Egress) -> String {
    match egress {
        Egress::System => tr!("network.system").to_owned(),
        Egress::PreferPhysical { cellular: None } => tr!("network.physical").to_owned(),
        Egress::PreferPhysical {
            cellular: Some(mode),
        } => {
            let usage = match mode {
                CellularPolicy::Fallback => tr!("network.fallback"),
                CellularPolicy::Never => tr!("network.never"),
                CellularPolicy::Auto => tr!("network.auto"),
            };
            format!("{} · {usage}", tr!("network.physical"))
        }
        Egress::Interface { interface_id } => interface_id.clone(),
    }
}

pub(super) fn kind(value: InterfaceKind) -> &'static str {
    match value {
        InterfaceKind::Ethernet => tr!("network.ethernet"),
        InterfaceKind::Wifi => "Wi-Fi",
        InterfaceKind::Cellular => tr!("network.cellular"),
        InterfaceKind::Virtual => tr!("network.virtual"),
        InterfaceKind::Unknown => tr!("settings.unknown"),
    }
}

pub(super) fn local(exit: &LocalEgress) -> String {
    let label = kind(exit.kind);
    let mut text = match exit.name.as_ref().or(exit.interface_id.as_ref()) {
        Some(name) if exit.kind == InterfaceKind::Unknown || name == label => name.clone(),
        Some(name) => format!("{label} · {name}"),
        None => label.to_owned(),
    };
    if exit.on_lan {
        text = format!("{} · {text}", tr!("network.onLan"));
    }
    if let Some(reason) = &exit.fallback_reason {
        let fallback = match reason.as_str() {
            "no_physical_network" => tr!("network.noPhysical"),
            _ => tr!("network.system"),
        };
        text.push_str(&format!(" · {fallback}"));
    }
    text
}

fn scope(network: &NetworkInterfaces) -> String {
    let scope = network
        .scope
        .iter()
        .map(|name| match name.as_str() {
            "udp" => "UDP",
            "tcp" => "TCP",
            "lan" => tr!("network.lan"),
            "infrastructure" => tr!("network.infrastructure"),
            other => other,
        })
        .collect::<Vec<_>>();
    if scope.is_empty() {
        tr!("settings.unsupported").into()
    } else {
        tr!("network.scope", scope = scope.join(tr!("common.separator")))
    }
}

pub(super) async fn interfaces(control: &Control, json: bool) -> Result<()> {
    let network: NetworkInterfaces = control.get(&["settings", "interfaces"]).await?;
    if json {
        return show(serde_json::json!(network), true, &[], "");
    }
    let mut output = io::stdout().lock();
    let modes = network
        .supported_modes
        .iter()
        .map(|mode| match mode.as_str() {
            "system" => tr!("network.system"),
            "prefer_physical" => tr!("network.physical"),
            "interface" => tr!("network.interface"),
            other => other,
        })
        .collect::<Vec<_>>();
    writeln!(output, "{}  {}", tr!("network.egress"), modes.join(" · "))?;
    if network.supports_cellular_policy {
        writeln!(output, "{}", tr!("network.cellularControl"))?;
    }
    writeln!(output, "{}", scope(&network))?;
    let rows = network.interfaces.into_iter().map(|interface| {
        let addresses = interface
            .addresses
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("  ");
        (
            [interface.name, kind(interface.kind).into(), interface.id],
            format!("  {addresses}"),
        )
    });
    writeln!(
        output,
        "{}",
        table(
            [
                tr!("network.interface"),
                tr!("network.type"),
                tr!("common.id")
            ],
            rows,
            tr!("network.none")
        )
    )?;
    Ok(())
}
