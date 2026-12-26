use std::io::{self, IsTerminal};

use anyhow::{Result, bail};
use dialoguer::{Confirm, Input, Select};
use locall_core::{Device, ListeningProgram, NodeView, PortConflict};
use serde::Deserialize;

use super::{
    Control, CoreError, CreateService, EndpointInput, EntryPort, LinkMode, Pair, PairingView,
    Parallelism, ProgramSelector, RemoteService, ServiceRule, invite_qr, list, policy_label,
    target, unique_label,
};

pub(crate) fn available(json: bool) -> bool {
    !json && io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal()
}

pub(super) fn confirm_change(prompt: &str, json_output: bool, code: &str) -> Result<bool> {
    if !available(json_output) {
        bail!(CoreError::new(code, tr!("confirm.yes")));
    }
    Ok(Confirm::new()
        .with_prompt(prompt)
        .default(false)
        .interact_opt()?
        .unwrap_or(false))
}

pub(super) fn select<T>(
    prompt: &str,
    options: &[T],
    label: impl Fn(&T) -> String,
) -> Result<Option<usize>> {
    let labels: Vec<_> = options.iter().map(label).collect();
    Ok(Select::new()
        .with_prompt(prompt)
        .items(&labels)
        .default(0)
        .interact_opt()?)
}

fn text(prompt: &str) -> Result<String> {
    Ok(Input::new().with_prompt(prompt).interact_text()?)
}

pub(super) async fn pairing(control: &Control) -> Result<Option<Pair>> {
    let mut pending: Vec<PairingView> =
        control.query(&["pairings"], &[("pending", "true")]).await?;
    pending.sort_by_key(|item| !super::pair::needs_action(item));
    let choices = [
        tr!("prompt.paste"),
        tr!("prompt.nearby"),
        tr!("prompt.invite"),
        tr!("prompt.lanInvite"),
        tr!("prompt.pairByAddress"),
        tr!("prompt.receive"),
    ];
    let labels: Vec<_> = pending
        .iter()
        .map(super::pair::summary)
        .chain(choices.into_iter().map(str::to_owned))
        .collect();
    let Some(index) = select(tr!("prompt.pair"), &labels, Clone::clone)? else {
        return Ok(None);
    };
    if index < pending.len() {
        return super::pair::resume(pending.swap_remove(index));
    }
    let action = match index - pending.len() {
        0 => Pair::Accept {
            invitation: text(tr!("prompt.link"))?,
        },
        1 => Pair::Nearby { peer: None },
        index @ (2 | 3) => Pair::Invite(invite_qr::Output {
            lan: index == 3,
            qr: true,
            qr_file: None,
        }),
        4 => Pair::Connect {
            address: text(tr!("prompt.pairAddress"))?,
        },
        _ => Pair::Open,
    };
    Ok(Some(action))
}

pub(super) async fn add_service(
    control: &Control,
    name: Option<String>,
    link: Option<LinkMode>,
    parallel: Parallelism,
) -> Result<Option<CreateService>> {
    let kinds = [
        tr!("prompt.custom"),
        tr!("prompt.program"),
        tr!("prompt.port"),
        tr!("prompt.app"),
    ];
    let Some(kind) = select(tr!("prompt.kind"), &kinds, |kind| (*kind).into())? else {
        return Ok(None);
    };
    let mut targets = target::Targets::new(control, false);
    let (rule, suggested_name) = match kind {
        0 => {
            let first = endpoint(&mut targets).await?;
            let suggested = target::name(&first);
            let mut endpoints = vec![first];
            while endpoints.len() < 32 {
                match Confirm::new()
                    .with_prompt(tr!("prompt.addPort"))
                    .default(false)
                    .interact_opt()?
                {
                    Some(false) => break,
                    None => return Ok(None),
                    Some(true) => {}
                }
                endpoints.push(endpoint(&mut targets).await?);
            }
            let single = endpoints.len() == 1;
            if !single {
                for endpoint in &mut endpoints {
                    endpoint.name = Some(
                        Input::new()
                            .with_prompt(tr!("prompt.portName", target = endpoint.target))
                            .default(target::name(endpoint))
                            .interact_text()?,
                    );
                }
            }
            (
                ServiceRule::Service {
                    adapter: None,
                    endpoints,
                },
                single.then_some(suggested),
            )
        }
        1 => {
            #[derive(Deserialize)]
            struct Candidate {
                #[serde(flatten)]
                listening: ListeningProgram,
                selector: ProgramSelector,
            }
            let programs: Vec<Candidate> = control.get(&["programs"]).await?;
            if programs.is_empty() {
                bail!(CoreError::new("NOT_FOUND", tr!("prompt.noPrograms")));
            }
            let Some(index) = select(tr!("prompt.pickProgram"), &programs, |item| {
                let program = &item.listening;
                let ports = program
                    .ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let identity = item
                    .selector
                    .directory
                    .as_deref()
                    .unwrap_or(&program.executable);
                let context = item.selector.arguments.last().map_or("", String::as_str);
                format!("{} · {ports} · {identity} {context}", program.name)
            })?
            else {
                return Ok(None);
            };
            let selected = programs.into_iter().nth(index).expect("selected program");
            let suggested = selected
                .selector
                .directory
                .as_deref()
                .and_then(|path| path.rsplit(['/', '\\']).find(|part| !part.is_empty()))
                .unwrap_or(&selected.listening.name)
                .to_owned();
            (
                ServiceRule::Program {
                    program: selected.selector,
                    web_url: None,
                },
                Some(suggested),
            )
        }
        2 => {
            let endpoint = endpoint(&mut targets).await?;
            let name = target::name(&endpoint);
            (ServiceRule::Port { endpoint }, Some(name))
        }
        _ => {
            let Some(selected) = super::adapters::choose(control).await? else {
                return Ok(None);
            };
            selected
        }
    };
    let name = match (name, suggested_name) {
        (Some(value), _) => value,
        (None, Some(default)) => Input::new()
            .with_prompt(tr!("help.serviceName"))
            .default(default)
            .interact_text()?,
        (None, None) => text(tr!("help.serviceName"))?,
    };
    Ok(Some(CreateService {
        name,
        rule,
        link_mode: link.unwrap_or_default(),
        parallel,
    }))
}

async fn endpoint(targets: &mut target::Targets<'_>) -> Result<EndpointInput> {
    let value = Input::<String>::new()
        .with_prompt(tr!("prompt.target"))
        .validate_with(|value: &String| {
            target::parse(value)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
        .interact_text()?;
    targets.resolve(&value, None).await
}

pub(super) enum DeviceChoice {
    Paired(Device),
    Link,
}

pub(super) enum DevicePurpose<'a> {
    Receive,
    Share(&'a [locall_core::ServiceUser]),
    AfterAdd,
}

pub(super) async fn choose_device(
    control: &Control,
    purpose: DevicePurpose<'_>,
) -> Result<Option<DeviceChoice>> {
    let (mut devices, node) = tokio::try_join!(
        control.get::<Vec<Device>>(&["devices"]),
        control.get::<NodeView>(&["node"]),
    )?;
    let receiving = matches!(purpose, DevicePurpose::Receive);
    if !receiving {
        devices.retain(|device| !device.guest);
    }
    if let DevicePurpose::Share(shared) = purpose {
        devices.retain(|device| !shared.iter().any(|peer| peer.peer_id == device.peer_id));
        if devices.is_empty() {
            return Ok(Some(DeviceChoice::Link));
        }
    }
    if receiving && devices.is_empty() {
        bail!(CoreError::new("NOT_FOUND", tr!("prompt.noDevices")));
    }
    if receiving && let [device] = devices.as_slice() {
        eprintln!("{}", tr!("prompt.from", device = device.name));
        return Ok(Some(DeviceChoice::Paired(device.clone())));
    }
    let mut choices: Vec<_> = devices
        .iter()
        .map(|device| {
            format!(
                "{} · {} · {}",
                device.name,
                super::connection::device_summary(&node, &device.peer_id).0,
                unique_label(&device.peer_id)
            )
        })
        .collect();
    if !receiving {
        choices.push(tr!("prompt.shareLink").into());
    }
    let saved = matches!(purpose, DevicePurpose::AfterAdd);
    if saved {
        choices.insert(0, tr!("prompt.shareLater").into());
    }
    let prompt = if receiving {
        tr!("prompt.provider")
    } else {
        tr!("prompt.share")
    };
    let Some(index) = select(prompt, &choices, Clone::clone)? else {
        return Ok(None);
    };
    let Some(index) = index.checked_sub(usize::from(saved)) else {
        return Ok(None);
    };
    Ok(Some(match devices.get(index) {
        Some(device) => DeviceChoice::Paired(device.clone()),
        None => DeviceChoice::Link,
    }))
}

pub(super) fn choose_service(services: &[RemoteService]) -> Result<Option<String>> {
    if services.is_empty() {
        bail!(CoreError::new("NOT_FOUND", tr!("prompt.noShares")));
    }
    Ok(select(tr!("prompt.service"), services, |service| {
        let mut label = format!("{} · {}", service.name, list::remote_status(service));
        if !service.endpoints.is_empty() {
            label.push_str(&format!(" · {}", list::remote_ports(&service.endpoints)));
        }
        if service.link_mode != LinkMode::Auto || service.parallel != Parallelism::Single {
            label.push_str(&format!(
                " · {}",
                policy_label(service.link_mode, service.parallel)
            ));
        }
        label
    })?
    .map(|index| services[index].id.clone()))
}

pub(super) fn suggested_ports(conflicts: &[PortConflict]) -> Result<Option<Vec<EntryPort>>> {
    super::output_conflicts(conflicts, None)?;
    let proceed = Confirm::new()
        .with_prompt(tr!("prompt.suggested"))
        .default(true)
        .interact_opt()?;
    Ok(proceed.filter(|value| *value).map(|_| {
        conflicts
            .iter()
            .map(|conflict| EntryPort {
                endpoint_id: conflict.endpoint_id.clone(),
                port: conflict.suggested_port,
            })
            .collect()
    }))
}
