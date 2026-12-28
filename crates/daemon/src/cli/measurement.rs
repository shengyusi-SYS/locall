use std::{io, io::Write, time::Duration};

use anyhow::{Result, bail};
use locall_core::{
    CoreError, MeasurementMode, MeasurementPhase, MeasurementRequest, MeasurementTarget, NodeView,
    RuntimeState, ServiceConnectionState, ServiceDirection, ServiceMeasurement,
};
use locall_manage::{EntryAccess, EntryView, MeasurementStarted, MeasurementStatus};
use reqwest::Method;

use super::{
    Control,
    connection::{
        active_path, elapsed, entry_status, link_quality, milliseconds, scaled_amount, sender_label,
    },
    device_id,
    entry::find as find_entry,
    find_service, interactive, unique_label,
};

fn require_forwarding(state: &RuntimeState) -> Result<()> {
    match state {
        RuntimeState::Running => Ok(()),
        RuntimeState::Waiting => bail!(tr!("status.waiting")),
        _ => bail!(tr!("measure.start")),
    }
}

pub(super) async fn entry(
    control: &Control,
    entry: Option<&str>,
    sustained: bool,
    json_output: bool,
) -> Result<()> {
    let entry_id = match entry {
        Some(id) => find_entry(control, id).await?.entry.id,
        None if interactive::available(json_output) => {
            let (entries, node) = tokio::try_join!(
                control.get::<Vec<EntryView>>(&["entries"]),
                control.get::<NodeView>(&["node"]),
            )?;
            require_forwarding(&node.runtime)?;
            let enabled: Vec<_> = crate::entries::by_service(&entries)
                .into_iter()
                .filter_map(|group| {
                    group.into_iter().find(|view| {
                        view.entry.enabled
                            && !matches!(
                                view.access,
                                EntryAccess::PairingRequired
                                    | EntryAccess::Revoked
                                    | EntryAccess::ServiceDisabled
                                    | EntryAccess::ProviderDisabled
                            )
                    })
                })
                .collect();
            if enabled.is_empty() {
                bail!(tr!("measure.noEntries"));
            }
            let Some(index) = interactive::select(tr!("measure.service"), &enabled, |view| {
                let connection = view.connection(&node);
                let status = if connection.is_some_and(|link| link.path.is_some()) {
                    link_quality(connection)
                } else {
                    entry_status(view, connection)
                };
                format!(
                    "{} · {} · {} · {}",
                    view.service_name
                        .as_deref()
                        .unwrap_or(tr!("common.service")),
                    view.peer_name
                        .as_deref()
                        .unwrap_or_else(|| unique_label(&view.entry.peer_id)),
                    status,
                    unique_label(&view.entry.id)
                )
            })?
            else {
                return Ok(());
            };
            enabled[index].entry.id.clone()
        }
        None => bail!(tr!("measure.entry")),
    };
    measure(
        control,
        MeasurementTarget::Entry { entry_id },
        sustained,
        json_output,
    )
    .await
}

pub(super) async fn shared(
    control: &Control,
    service: &str,
    device: Option<&str>,
    sustained: bool,
    json_output: bool,
) -> Result<()> {
    let provided = find_service(control, service).await?;
    let service_id = provided.service.id;
    let peer_id = match device {
        Some(device) => device_id(control, device).await?,
        None if interactive::available(json_output) => {
            let node: NodeView = control.get(&["node"]).await?;
            require_forwarding(&node.runtime)?;
            let connected: Vec<_> = provided
                .shared_with
                .iter()
                .filter_map(|user| {
                    let link = node.service_connection(
                        ServiceDirection::Incoming,
                        &user.peer_id,
                        &service_id,
                    )?;
                    (link.state == ServiceConnectionState::Connected).then_some((user, link))
                })
                .collect();
            if connected.is_empty() {
                bail!(tr!("measure.wait"));
            }
            let Some(index) =
                interactive::select(tr!("measure.device"), &connected, |(user, link)| {
                    format!(
                        "{} · {} · {}",
                        user.name,
                        link_quality(Some(link)),
                        unique_label(&user.peer_id)
                    )
                })?
            else {
                return Ok(());
            };
            connected[index].0.peer_id.clone()
        }
        None => bail!(tr!("measure.id", service = format_args!("{:?}", service))),
    };
    measure(
        control,
        MeasurementTarget::SharedService {
            service_id,
            peer_id,
        },
        sustained,
        json_output,
    )
    .await
}

async fn measure(
    control: &Control,
    target: MeasurementTarget,
    sustained: bool,
    json_output: bool,
) -> Result<()> {
    let request = MeasurementRequest {
        target,
        mode: if sustained {
            MeasurementMode::Sustained
        } else {
            MeasurementMode::Quick
        },
    };
    let started: MeasurementStarted = serde_json::from_value(
        control
            .send(Method::POST, &["measurements"], &request)
            .await?,
    )?;
    let path = &["measurements", started.id.as_str()];
    let wait = async {
        let mut last = None;
        loop {
            match control.get(path).await? {
                MeasurementStatus::Running { phase } => {
                    if !json_output && last != Some(phase) {
                        let text = match phase {
                            MeasurementPhase::Connecting => tr!("measure.connecting"),
                            MeasurementPhase::Latency => tr!("measure.latency"),
                            MeasurementPhase::Upload => tr!("measure.upload"),
                            MeasurementPhase::Download => tr!("measure.download"),
                        };
                        writeln!(io::stderr(), "{text}…")?;
                        last = Some(phase);
                    }
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }
                MeasurementStatus::Complete { result } => return print(result, json_output),
                MeasurementStatus::Failed { error } => return Err(error.into()),
                MeasurementStatus::Cancelled => {
                    bail!(CoreError::new(
                        "MEASUREMENT_CANCELLED",
                        tr!("measure.cancelled")
                    ))
                }
            }
        }
    };
    tokio::select! {
        result = wait => result,
        signal = tokio::signal::ctrl_c() => {
            signal?;
            control.send(Method::DELETE, path, &()).await?;
            bail!(CoreError::new("MEASUREMENT_CANCELLED", tr!("measure.cancelled")))
        }
    }
}

fn print(result: ServiceMeasurement, json_output: bool) -> Result<()> {
    let mut output = io::stdout().lock();
    if json_output {
        writeln!(output, "{}", serde_json::to_string(&result)?)?;
        return Ok(());
    }
    let same_path = result.upload.path == result.download.path
        && result.upload.active_paths == result.download.active_paths;
    if same_path {
        writeln!(
            output,
            "{}",
            tr!(
                "measure.results",
                path = active_path(result.upload.path, result.upload.active_paths)
            )
        )?;
    }
    if let Some(exit) = &result.local_egress {
        writeln!(
            output,
            "{}  {}",
            tr!("network.egress"),
            super::network::local(exit)
        )?;
    }
    writeln!(
        output,
        "{}",
        tr!("measure.rtt", latency = milliseconds(result.latency_ms))
    )?;
    for (label, direction) in [
        (tr!("common.upload"), result.upload),
        (tr!("common.download"), result.download),
    ] {
        let duration = elapsed(direction.duration_ms);
        writeln!(
            output,
            "{label}      {} · {} · {duration}{}{}",
            scaled_amount(
                direction.bits_per_second,
                &["bps", "kbps", "Mbps", "Gbps", "Tbps"]
            ),
            sender_label(direction.sender),
            if same_path {
                String::new()
            } else {
                format!(" · {}", active_path(direction.path, direction.active_paths))
            },
            direction
                .loaded_latency_ms
                .map(|ms| tr!("measure.loaded", latency = milliseconds(ms)))
                .unwrap_or_default(),
        )?;
    }
    Ok(())
}
