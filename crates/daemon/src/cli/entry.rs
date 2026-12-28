//! Entry setup continues locally after a claim, including partial port conflicts.
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use locall_core::{CoreError, EntryPort, UpdateEntry, UseService};
use locall_manage::{EntryView, UsedServiceView};
use reqwest::Method;
use serde_json::{Value, json};

use super::{
    Control, ListOptions, adapters, device_id, interactive, key_value, list, measurement,
    remote_services, resolve, show, unique_label,
};

#[derive(Subcommand)]
pub(crate) enum Command {
    #[command(about = tr!("help.entries"))]
    List {
        #[command(flatten)]
        options: ListOptions,
        #[arg(help = tr!("help.watchEntry"))]
        #[arg(long)]
        watch: bool,
    },
    #[command(about = tr!("help.measure"))]
    Measure {
        #[arg(help = tr!("help.enabledEntry"))]
        entry: Option<String>,
        #[arg(help = tr!("help.sustained"))]
        #[arg(long)]
        sustained: bool,
    },
    #[command(about = tr!("help.use"))]
    #[command(
        after_help = tr!("help.useExample")
    )]
    Use {
        #[arg(help = tr!("help.deviceId"))]
        device: Option<String>,
        #[arg(help = tr!("help.remoteId"))]
        service: Option<String>,
        #[arg(help = tr!("help.single"))]
        #[arg(long)]
        endpoint: Option<String>,
        #[arg(help = tr!("help.localPort"))]
        #[arg(long, value_name = "ENDPOINT=PORT", value_parser = port_choice)]
        port: Vec<EntryPort>,
        #[command(flatten)]
        script: adapters::ScriptApproval,
    },
    #[command(about = tr!("help.editEntry"))]
    Update {
        #[arg(help = tr!("help.entryId"))]
        entry: String,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long, help = tr!("help.portEnabled"))]
        enabled: Option<bool>,
        #[arg(long, conflicts_with_all = ["port", "enabled"], help = tr!("help.entryServiceEnabled"))]
        service_enabled: Option<bool>,
    },
    #[command(about = tr!("help.removeEntry"))]
    Remove { entry: String },
}

pub(super) async fn execute(control: &Control, command: Command, json_output: bool) -> Result<()> {
    let (value, message) = match command {
        Command::List { options, watch } => {
            return list::entries(control, &options, watch, json_output).await;
        }
        Command::Measure { entry, sustained } => {
            return measurement::entry(control, entry.as_deref(), sustained, json_output).await;
        }
        Command::Use {
            device,
            service,
            endpoint,
            port,
            script,
        } => {
            let peer = match device {
                Some(device) => device_id(control, &device).await?,
                None => {
                    let Some(interactive::DeviceChoice::Paired(device)) =
                        interactive::choose_device(control, interactive::DevicePurpose::Receive)
                            .await?
                    else {
                        return Ok(());
                    };
                    device.peer_id
                }
            };
            let services = remote_services(control, Some(&peer), true).await?;
            let selected = match service {
                Some(value) => super::selector::remote_service(&services, &value)?,
                None => {
                    let Some(selected) = interactive::choose_service(&services)? else {
                        return Ok(());
                    };
                    selected
                }
            };
            if !selected.enabled {
                bail!(tr!("entry.providerDisabled"));
            }
            if selected.adapter.is_some() && (endpoint.is_some() || !port.is_empty()) {
                bail!(tr!("entry.appGroup"));
            }
            if !script.prepare(control, selected, json_output).await? {
                return Ok(());
            }
            let request = UseService {
                peer_id: peer,
                service_id: selected.id.clone(),
                endpoint_id: endpoint,
                ports: port,
            };
            let value = control.send(Method::POST, &["entries"], &request).await?;
            return finish(control, value, json_output).await;
        }
        Command::Update {
            entry,
            port,
            enabled,
            service_enabled,
        } => {
            if port.is_none() && enabled.is_none() && service_enabled.is_none() {
                bail!(tr!("entry.arguments"));
            }
            let view = find(control, &entry).await?;
            let value = control
                .send(
                    Method::PATCH,
                    &["entries", &view.entry.id],
                    &UpdateEntry {
                        port,
                        enabled,
                        service_enabled,
                    },
                )
                .await?;
            if service_enabled.is_some() && !json_output {
                let mut entries: Vec<EntryView> = control.get(&["entries"]).await?;
                entries.retain(|e| {
                    e.entry.peer_id == view.entry.peer_id
                        && e.entry.service_id == view.entry.service_id
                });
                return list::saved_entries(control, &entries);
            }
            let message = match (&view.adapter_id, enabled) {
                (Some(_), Some(true)) => tr!("entry.enabled"),
                (Some(_), Some(false)) => tr!("entry.paused"),
                _ => "",
            };
            (value, message)
        }
        Command::Remove { entry } => {
            let view = find(control, &entry).await?;
            (
                control
                    .send(Method::DELETE, &["entries", &view.entry.id], &())
                    .await?,
                if view.adapter_id.is_some() {
                    tr!("entry.removedGroup")
                } else {
                    tr!("entry.removed")
                },
            )
        }
    };
    if json_output || !message.is_empty() {
        show(value, json_output, &[], message)
    } else {
        list::saved_entries(control, &[serde_json::from_value(value)?])
    }
}

pub(super) fn use_command(request: &UseService) -> String {
    let mut command = format!(
        "locall entry use {} {}",
        unique_label(&request.peer_id),
        unique_label(&request.service_id)
    );
    for port in &request.ports {
        command.push_str(&format!(" --port {}={}", port.endpoint_id, port.port));
    }
    command
}

fn retry_request(result: UsedServiceView) -> UseService {
    UseService {
        peer_id: result.peer_id,
        service_id: result.service_id,
        endpoint_id: None,
        ports: result
            .conflicts
            .into_iter()
            .map(|conflict| EntryPort {
                endpoint_id: conflict.endpoint_id,
                port: conflict.suggested_port,
            })
            .collect(),
    }
}

pub(super) async fn finish(control: &Control, mut value: Value, json_output: bool) -> Result<()> {
    loop {
        let result: UsedServiceView = serde_json::from_value(value)?;
        if json_output {
            show(json!(result), true, &[], "")?;
        } else if result.conflicts.is_empty() || !result.entries.is_empty() {
            list::saved_entries(control, &result.entries)?;
        }
        if result.conflicts.is_empty() {
            return Ok(());
        }
        if !json_output {
            for conflict in &result.conflicts {
                let name = conflict.name.as_deref().unwrap_or(tr!("common.entry"));
                eprintln!(
                    "{}",
                    tr!(
                        "entry.portBusy",
                        name = name,
                        port = conflict.port,
                        suggested = conflict.suggested_port
                    )
                );
            }
        }
        let request = retry_request(result);
        if !interactive::available(json_output) {
            if !json_output {
                eprintln!("{}", use_command(&request));
            }
            bail!(CoreError::new("PORT_IN_USE", tr!("entry.partial")));
        }
        if !interactive::confirm_ports()? {
            bail!(CoreError::new("PORT_IN_USE", tr!("entry.cancelled")));
        }
        value = control.send(Method::POST, &["entries"], &request).await?;
    }
}

pub(super) async fn find(control: &Control, id: &str) -> Result<EntryView> {
    let entries: Vec<EntryView> = control.get(&["entries"]).await?;
    resolve(&entries, id, |view| &view.entry.id, |view| &view.entry.id).cloned()
}

pub(super) fn port_choice(value: &str) -> Result<EntryPort> {
    let (endpoint_id, port) = key_value(value)?;
    let port: u16 = port.parse().context(tr!("error.port"))?;
    if port == 0 {
        bail!(tr!("error.port"));
    }
    Ok(EntryPort {
        endpoint_id: endpoint_id.into(),
        port,
    })
}

#[test]
fn port_hint_replays_the_local_retry() {
    use clap::Parser;
    let result = serde_json::from_value(json!({
        "peer_id": "0123456789", "service_id": "9876543210",
        "entries": [],
        "conflicts": [
            {"endpoint_id": "web", "port": 80, "suggested_port": 8080},
            {"endpoint_id": "ssh", "port": 22, "suggested_port": 2222}
        ]
    }))
    .unwrap();
    let retry = retry_request(result);
    let hint = use_command(&retry);
    let cli = crate::Cli::try_parse_from(hint.split_whitespace()).unwrap();
    let Some(crate::Command::Manage(super::ManageCommand::Entry(Command::Use {
        device,
        service,
        endpoint,
        port,
        ..
    }))) = cli.command
    else {
        panic!("expected entry use")
    };
    assert_eq!(device.as_deref(), Some("01234567"));
    assert_eq!(service.as_deref(), Some("98765432"));
    assert_eq!(endpoint, retry.endpoint_id);
    assert_eq!(json!(port), json!(retry.ports));
    assert_eq!(port.len(), 2);
}
