//! Human-readable lists share the same columns in one-shot and watch mode.
use std::io::{self, Write};

use anyhow::{Context, Result};
use locall_core::{
    Device, EndpointState, NodeView, Protocol, ProvidedService, RemoteEndpoint, RemoteService,
    Service, ServiceConnection, ServiceConnectionState, ServiceDirection, ServiceKind,
};
use locall_manage::EntryView;
use serde_json::{Value, json};

mod entries;
pub(super) use entries::{address as entry_address, saved_entries};

use super::{
    Control, ListOptions,
    connection::{connection_details, connection_status, device_summary, link_quality, rates},
    policy_label,
    selector::matches,
    show,
    table::{refresh, table},
    unique_label,
};

pub(super) async fn devices(control: &Control) -> Result<()> {
    let (devices, node) = tokio::try_join!(
        control.get::<Vec<Device>>(&["devices"]),
        control.get::<NodeView>(&["node"]),
    )?;
    let rows = devices.into_iter().map(|device| {
        let id = &device.peer_id;
        let (status, extra) = device_summary(&node, id);
        (
            [
                if device.guest {
                    tr!("device.guest", name = device.name)
                } else {
                    device.name
                },
                status,
                unique_label(id).into(),
            ],
            extra,
        )
    });
    writeln!(
        io::stdout(),
        "{}",
        table(
            [
                tr!("common.device"),
                tr!("common.status"),
                tr!("common.deviceId")
            ],
            rows,
            tr!("list.noDevices")
        )
    )?;
    Ok(())
}

fn endpoint_status(state: &EndpointState) -> &'static str {
    match state {
        EndpointState::Ready => tr!("list.ready"),
        EndpointState::NeedsMapping => tr!("list.confirmPorts"),
        EndpointState::Waiting => tr!("list.waitProgram"),
    }
}

fn endpoint_summary<'a>(endpoints: impl ExactSizeIterator<Item = &'a EndpointState>) -> String {
    let total = endpoints.len();
    let mut ready = 0;
    for state in endpoints {
        match state {
            EndpointState::NeedsMapping => return tr!("list.confirmPorts").into(),
            EndpointState::Ready => ready += 1,
            EndpointState::Waiting => (),
        }
    }
    match ready {
        0 => tr!("list.waitProgram").into(),
        1 if total == 1 => tr!("list.ready").into(),
        _ => tr!("list.portsReady", ready = ready, total = total),
    }
}

pub(super) fn display_address(protocol: Protocol, target: &str) -> String {
    match protocol {
        Protocol::Tcp => target.to_owned(),
        Protocol::Udp => format!("udp://{target}"),
    }
}

fn service_target(service: &Service) -> String {
    if let [ep] = service.endpoints.as_slice()
        && (ep.state == EndpointState::Ready || !service.enabled)
    {
        let address = display_address(ep.protocol, ep.web_url.as_ref().unwrap_or(&ep.target));
        return if service.enabled {
            address
        } else {
            format!("{} · {address}", tr!("entry.serviceDisabled"))
        };
    }
    if !service.enabled {
        return tr!("entry.serviceDisabled").into();
    }
    if let Some(binding) = &service.adapter {
        if service
            .endpoints
            .iter()
            .any(|e| e.state != EndpointState::Ready)
        {
            let status = endpoint_summary(service.endpoints.iter().map(|ep| &ep.state));
            return format!("{} · {status}", binding.base_port);
        }
        return tr!(
            "list.channels",
            port = binding.base_port,
            count = service.endpoints.len()
        );
    }
    endpoint_summary(service.endpoints.iter().map(|e| &e.state))
}

fn service_details(service: &Service) -> Vec<String> {
    let mut lines = Vec::new();
    if service.kind == ServiceKind::Port {
        return lines;
    }
    if let Some(program) = &service.program {
        lines.push(format!("  {}", program.executable));
    }
    if let Some(binding) = &service.adapter {
        lines.push(tr!("list.adapter", adapter = unique_label(&binding.digest)));
        lines.extend(service.endpoints.iter().map(|ep| {
            format!(
                "  {} · {}",
                crate::language::channel(
                    binding.is_sunshine(),
                    ep.name.as_deref().unwrap_or(tr!("list.channel"))
                ),
                display_address(ep.protocol, &ep.target)
            )
        }));
        return lines;
    }
    for ep in &service.endpoints {
        let name = ep.name.as_deref().unwrap_or(tr!("list.port"));
        let address = display_address(ep.protocol, ep.web_url.as_ref().unwrap_or(&ep.target));
        let state = if service.enabled {
            format!(" · {}", endpoint_status(&ep.state))
        } else {
            String::new()
        };
        lines.push(format!("  {name} · {address}{state} · {}", ep.id));
    }
    lines
}

pub(super) fn saved_service(service: &Service) -> String {
    let mut text = format!(
        "{} · {} · {} · {}",
        service.name,
        service_target(service),
        policy_label(service.link_mode, service.parallel),
        unique_label(&service.id)
    );
    if service.kind == ServiceKind::Service
        && service.adapter.is_none()
        && service.endpoints.len() > 1
    {
        text.push('\n');
        text.push_str(&service_details(service).join("\n"));
    }
    text
}

pub(super) async fn services(control: &Control, options: &ListOptions, json: bool) -> Result<()> {
    let mut services: Vec<ProvidedService> = control.get(&["services"]).await?;
    services.retain(|item| {
        matches(
            options.service.as_deref(),
            &item.service.name,
            &item.service.id,
        ) && options.device.as_deref().is_none_or(|filter| {
            item.shared_with
                .iter()
                .any(|user| matches(Some(filter), &user.name, &user.peer_id))
        })
    });
    if json {
        return show(json!(services), true, &[], "");
    }
    let rows = services.iter().map(|item| {
        let service = &item.service;
        let kind = match service.kind {
            ServiceKind::Port => tr!("list.fixedPort"),
            ServiceKind::Program => tr!("list.program"),
            ServiceKind::Service if service.adapter.is_some() => tr!("common.template"),
            ServiceKind::Service => tr!("common.service"),
        };
        let shared = match item.shared_with.as_slice() {
            [] => tr!("list.private").into(),
            [device] => device.name.clone(),
            devices => tr!("list.devices", count = devices.len()),
        };
        let details = if options.details {
            let mut details = service_details(service);
            if item.shared_with.len() > 1 {
                let names = item
                    .shared_with
                    .iter()
                    .map(|u| u.name.as_str())
                    .collect::<Vec<_>>();
                details.push(tr!(
                    "list.shared",
                    devices = names.join(tr!("common.separator"))
                ));
            }
            details.join("\n")
        } else {
            String::new()
        };
        (
            [
                service.name.clone(),
                kind.into(),
                service_target(service),
                policy_label(service.link_mode, service.parallel),
                shared,
                unique_label(&service.id).into(),
            ],
            details,
        )
    });
    let empty = if options.device.is_some() || options.service.is_some() {
        tr!("list.noMatch")
    } else {
        tr!("list.noServices")
    };
    writeln!(
        io::stdout(),
        "{}",
        table(
            [
                tr!("common.service"),
                tr!("list.type"),
                tr!("list.target"),
                tr!("list.link"),
                tr!("list.users"),
                tr!("list.serviceId")
            ],
            rows,
            empty
        )
    )?;
    Ok(())
}

pub(super) fn remote_status(service: &RemoteService) -> String {
    if service
        .expires_at
        .is_some_and(|at| at <= locall_core::now_ms())
    {
        return tr!("pair.expired").into();
    }
    if !service.enabled {
        return tr!("entry.providerDisabled").into();
    }
    if !service.available {
        return tr!("list.unavailable").into();
    }
    let mut status = match &service.adapter {
        Some(adapter) if adapter.client_digest.is_some() && !adapter.approved => {
            tr!("list.approval").to_owned()
        }
        Some(_) => tr!("list.group").to_owned(),
        None => endpoint_summary(service.endpoints.iter().map(|e| &e.state)),
    };
    if service.expires_at.is_some() {
        status.push_str(&tr!(
            "share.left",
            time = super::share::remaining(service.expires_at)
        ));
    }
    status
}

pub(super) fn remote_ports(endpoints: &[RemoteEndpoint]) -> String {
    endpoints
        .iter()
        .map(|ep| display_address(ep.protocol, &ep.port.to_string()))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) async fn remote(
    control: &Control,
    device: Option<&str>,
    details: bool,
    force: bool,
    json: bool,
) -> Result<()> {
    let devices: Vec<Device> = if json && device.is_none() {
        vec![]
    } else {
        control.get(&["devices"]).await?
    };
    let peer = device
        .map(|s| super::resolve_device(&devices, s))
        .transpose()?;
    let services = super::remote_services(control, peer.map(|d| d.peer_id.as_str()), force).await?;
    if json {
        return show(json!(services), true, &[], "");
    }
    let rows = services.iter().map(|service| {
        let name = devices
            .iter()
            .find(|d| d.peer_id == service.peer_id)
            .map_or_else(|| unique_label(&service.peer_id), |d| d.name.as_str());
        let extra = if details {
            service
                .endpoints
                .iter()
                .map(|ep| {
                    if let Some(adapter) = &service.adapter {
                        return format!(
                            "  {} · {}",
                            crate::language::channel(
                                adapter.id == "sunshine",
                                ep.name.as_deref().unwrap_or(tr!("list.channel"))
                            ),
                            display_address(ep.protocol, &ep.port.to_string())
                        );
                    }
                    format!(
                        "  {} · {} · {} · {}",
                        ep.name.as_deref().unwrap_or(tr!("list.port")),
                        display_address(ep.protocol, &ep.port.to_string()),
                        endpoint_status(&ep.state),
                        ep.id
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
        (
            [
                service.name.clone(),
                name.into(),
                match &service.adapter {
                    Some(a) => tr!(
                        "list.channels",
                        port = a.id,
                        count = service.endpoints.len()
                    ),
                    None => remote_ports(&service.endpoints),
                },
                policy_label(service.link_mode, service.parallel),
                remote_status(service),
                unique_label(&service.id).into(),
            ],
            extra,
        )
    });
    let headers = [
        tr!("common.service"),
        tr!("common.device"),
        tr!("list.port"),
        tr!("list.link"),
        tr!("common.status"),
        tr!("list.serviceId"),
    ];
    let empty = if peer.is_none() && !force {
        tr!("list.noCache")
    } else {
        tr!("list.noRemote")
    };
    writeln!(io::stdout(), "{}", table(headers, rows, empty))?;
    Ok(())
}

fn interrupted_history(link: &ServiceConnection) -> Option<String> {
    (link.state == ServiceConnectionState::Disconnected && link.idle_released_at.is_none())
        .then(|| super::links::history_command(&link.peer_id, &link.service_id, link.direction))
}

pub(super) async fn grants(
    control: &Control,
    service_id: &str,
    device: Option<&str>,
    details: bool,
    watch: bool,
    json: bool,
) -> Result<()> {
    if json && !watch && !details {
        let mut grants: Vec<locall_core::Grant> =
            control.get(&["services", service_id, "grants"]).await?;
        if let Some(device) = device {
            let id = super::device_id(control, device).await?;
            grants.retain(|grant| grant.peer_id == id);
        }
        return show(json!(grants), true, &[], "");
    }
    refresh(watch, json, || async {
        let (services, node) = tokio::try_join!(
            control.get::<Vec<ProvidedService>>(&["services"]),
            control.get::<NodeView>(&["node"]),
        )?;
        let service = services
            .iter()
            .find(|item| item.service.id == service_id)
            .context(tr!("list.removed"))?;
        let users = service
            .shared_with
            .iter()
            .filter(|user| matches(device, &user.name, &user.peer_id))
            .map(|user| {
                let connection =
                    node.service_connection(ServiceDirection::Incoming, &user.peer_id, service_id);
                (user, connection)
            });
        if json {
            let users = users
                .map(|(user, connection)| {
                    json!({ "peer_id": user.peer_id, "name": user.name, "connection": connection })
                })
                .collect::<Vec<_>>();
            return Ok(serde_json::to_string(&users)?);
        }
        let rows = users.map(|(user, connection)| {
            let mut extra = Vec::new();
            if (watch || details)
                && let Some(rate) = connection.and_then(|c| c.traffic.rate)
            {
                extra.push(tr!("list.traffic", traffic = rates(rate)));
            }
            if details {
                extra.push(format!("  {} {}", tr!("common.deviceId"), user.peer_id));
                if let Some(link) = connection {
                    extra.push(connection_details(link));
                    if let Some(command) = interrupted_history(link) {
                        extra.push(format!("  {command}"));
                    } else if link
                        .last_attempt
                        .as_ref()
                        .and_then(|a| a.error.as_ref())
                        .is_some_and(|error| error.code == "TARGET_UNAVAILABLE")
                    {
                        extra.push(tr!("list.checkApp").into());
                    }
                }
            }
            let status =
                connection.map_or_else(|| tr!("list.authorized").to_owned(), connection_status);
            (
                [user.name.clone(), status, link_quality(connection)],
                extra.join("\n"),
            )
        });
        let empty = if device.is_some() {
            tr!("list.noDeviceMatch").to_owned()
        } else {
            tr!("list.noUsers", id = unique_label(service_id))
        };
        let headers = [
            tr!("common.device"),
            tr!("common.status"),
            tr!("list.latency"),
        ];
        Ok(table(headers, rows, &empty))
    })
    .await
}

pub(super) async fn entries(
    control: &Control,
    options: &ListOptions,
    watch: bool,
    json: bool,
) -> Result<()> {
    refresh(watch, json, || async {
        let (mut entries, node) =
            tokio::try_join!(control.get::<Vec<EntryView>>(&["entries"]), async {
                if json && !watch && !options.details {
                    Ok(None)
                } else {
                    control.get::<NodeView>(&["node"]).await.map(Some)
                }
            },)?;
        entries.retain(|view| {
            matches(
                options.device.as_deref(),
                view.peer_name.as_deref().unwrap_or(""),
                &view.entry.peer_id,
            ) && matches(
                options.service.as_deref(),
                view.service_name.as_deref().unwrap_or(""),
                &view.entry.service_id,
            )
        });
        if json {
            if let Some(node) = node {
                let rows = entries
                    .iter()
                    .map(|entry| {
                        let mut row = json!(entry);
                        row["connection"] = json!(entry.connection(&node));
                        row
                    })
                    .collect::<Vec<Value>>();
                return Ok(serde_json::to_string(&rows)?);
            }
            return Ok(serde_json::to_string_pretty(&entries)?);
        }
        let empty = if options.device.is_some() || options.service.is_some() {
            tr!("list.noMatch")
        } else {
            tr!("list.noEntries")
        };
        Ok(entries::render(
            &entries,
            node.as_ref(),
            options.details,
            control.remote_host(),
            empty,
        ))
    })
    .await
}
