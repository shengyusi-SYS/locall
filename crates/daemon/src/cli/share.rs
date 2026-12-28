//! Link recipients claim one service. Direct grants stay scoped to paired devices.
use std::{
    io::{self, Write},
    num::NonZeroU32,
};

use anyhow::{Result, bail};
use clap::{
    Args, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use dialoguer::{Input, Select};
use locall_core::{
    CoreError, CreateShareLink, CreatedShareLink, EntryPort, GrantRequest, SHARE_LINK_PREFIX,
    Service, ShareDuration, ShareLink, UseService, decode_share_link, now_ms,
};
use locall_manage::ShareOfferView;
use reqwest::Method;
use serde_json::json;

use super::{
    Control, adapters, entry, find_device, find_service,
    interactive::{self, DeviceChoice, DevicePurpose},
    invite_qr::Output,
    list, resolve, service_id, show, stdin,
    table::table,
    unique_label,
};

#[derive(Args)]
pub(crate) struct Create {
    #[arg(help = tr!("help.serviceId"))]
    service: String,
    #[arg(help = tr!("help.pickDevice"), conflicts_with_all = ["link", "limit", "duration", "lan", "qr", "qr_file"])]
    device: Option<String>,
    #[arg(long, help = tr!("help.newShareLink"))]
    link: bool,
    #[arg(long, value_name = "N", help = tr!("help.shareLimit"))]
    limit: Option<NonZeroU32>,
    #[arg(long, help = tr!("help.shareDuration"), value_parser = duration_parser())]
    duration: Option<ShareDuration>,
    #[command(flatten)]
    output: Output,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    #[command(about = tr!("help.acceptLink"))]
    Accept {
        #[arg(help = tr!("help.receivedLink"))]
        link: String,
        #[arg(long, help = tr!("help.previewLink"), conflicts_with = "port")]
        preview: bool,
        #[arg(long, help = tr!("help.retryPort"), value_name = "ENDPOINT=PORT", value_parser = entry::port_choice)]
        port: Vec<EntryPort>,
    },
    #[command(about = tr!("help.listShares"))]
    List {
        #[arg(long, help = tr!("help.filterService"))]
        service: Option<String>,
    },
    #[command(about = tr!("help.closeShare"))]
    Close {
        #[arg(help = tr!("help.shareId"))]
        link: String,
    },
    #[command(about = tr!("help.revokeShare"))]
    Revoke {
        #[arg(help = tr!("help.shareId"))]
        link: String,
        #[arg(help = tr!("help.claimDevice"))]
        device: Option<String>,
    },
}

fn duration_parser() -> impl TypedValueParser<Value = ShareDuration> {
    PossibleValuesParser::new(["1h", "1d", "7d", "permanent"]).map(|value| match value.as_str() {
        "1h" => ShareDuration::Hour,
        "7d" => ShareDuration::Week,
        "permanent" => ShareDuration::Permanent,
        _ => ShareDuration::Day,
    })
}

impl Create {
    pub(super) fn guided(&self) -> bool {
        self.device.is_none()
            && !self.link
            && self.limit.is_none()
            && self.duration.is_none()
            && !self.output.lan
            && !self.output.qr
            && self.output.qr_file.is_none()
    }

    pub(super) async fn execute(self, control: &Control, json_output: bool) -> Result<()> {
        let item = find_service(control, &self.service).await?;
        let choice = if self.guided() {
            interactive::choose_device(control, DevicePurpose::Share(&item.shared_with)).await?
        } else if let Some(name) = self.device {
            let peer = find_device(control, &name).await?;
            if peer.guest {
                bail!(CoreError::invalid(tr!(
                    "share.guest",
                    service = unique_label(&item.service.id)
                )));
            }
            Some(DeviceChoice::Paired(peer))
        } else {
            return create_link(
                control,
                &item.service,
                self.limit.unwrap_or(NonZeroU32::MIN),
                self.duration.unwrap_or_default(),
                self.output,
                json_output,
            )
            .await;
        };
        send(control, item.service, choice, json_output).await
    }
}

pub(super) async fn send(
    control: &Control,
    service: Service,
    choice: Option<DeviceChoice>,
    json_output: bool,
) -> Result<()> {
    let peer = match choice {
        Some(DeviceChoice::Paired(peer)) => peer,
        Some(DeviceChoice::Link) => {
            let limit = Input::new()
                .with_prompt(tr!("share.limit"))
                .default(NonZeroU32::MIN)
                .interact_text()?;
            let Some(index) = Select::new()
                .with_prompt(tr!("share.duration"))
                .items([
                    tr!("share.hour"),
                    tr!("share.day"),
                    tr!("share.week"),
                    tr!("share.longOption"),
                ])
                .default(1)
                .interact_opt()?
            else {
                return Ok(());
            };
            let duration = [
                ShareDuration::Hour,
                ShareDuration::Day,
                ShareDuration::Week,
                ShareDuration::Permanent,
            ][index];
            let output = Output {
                qr: true,
                ..Default::default()
            };
            return create_link(control, &service, limit, duration, output, json_output).await;
        }
        None => return Ok(()),
    };
    let result = control
        .send(
            Method::PUT,
            &["services", &service.id, "grants", &peer.peer_id],
            &GrantRequest {
                target_generation: service.target_generation,
                pairing_id: peer.pairing_id,
            },
        )
        .await?;
    let message = tr!("service.shared", service = service.name, device = peer.name);
    show(result, json_output, &[], &message)
}

async fn create_link(
    control: &Control,
    service: &Service,
    limit: NonZeroU32,
    duration: ShareDuration,
    output: Output,
    json_output: bool,
) -> Result<()> {
    let result = control
        .send(
            Method::POST,
            &["share-links"],
            &CreateShareLink {
                service_id: service.id.clone(),
                target_generation: service.target_generation,
                max_devices: limit.get(),
                duration,
                lan: output.lan,
            },
        )
        .await?;
    let created: CreatedShareLink = serde_json::from_value(result)?;
    let link = &created.link;
    let summary = tr!(
        "share.created",
        service = link.service_name,
        id = unique_label(&link.id),
        limit = link.max_devices,
        access = remaining(link.expires_at)
    );
    output.print(json!(created), json_output, &summary)
}

pub(super) async fn execute(control: &Control, cmd: Command, json_output: bool) -> Result<()> {
    match cmd {
        Command::Accept {
            link,
            preview,
            port,
        } => accept(control, &read_link(link)?, preview, port, json_output).await,
        Command::List { service } => {
            let links: Vec<ShareLink> = match service {
                Some(service) => {
                    let id = service_id(control, &service).await?;
                    control
                        .query(&["share-links"], &[("service_id", &id)])
                        .await?
                }
                None => control.get(&["share-links"]).await?,
            };
            if json_output {
                return show(json!(links), true, &[], "");
            }
            let headers = [
                tr!("common.service"),
                tr!("share.id"),
                tr!("share.claim"),
                tr!("common.status"),
                tr!("share.access"),
            ];
            writeln!(
                io::stdout(),
                "{}",
                table(headers, links.iter().map(row), tr!("share.empty"))
            )?;
            Ok(())
        }
        Command::Close { link } => {
            let link = find_link(control, link).await?;
            let result = control
                .send(Method::POST, &["share-links", &link.id, "close"], &())
                .await?;
            show(result, json_output, &[], tr!("share.closed"))
        }
        Command::Revoke { link, device } => {
            let link = find_link(control, link).await?;
            if let Some(name) = device {
                let claim = resolve(&link.claims, &name, |c| &c.peer_id, |c| &c.name)?;
                let result = control
                    .send(
                        Method::DELETE,
                        &["share-links", &link.id, "claims", &claim.peer_id],
                        &(),
                    )
                    .await?;
                let message = tr!("share.revoked", device = claim.name);
                return show(result, json_output, &[], &message);
            }
            let active = link.claims.iter().filter(|c| c.active);
            if interactive::available(json_output) && active.clone().count() > 1 {
                let prompt = tr!(
                    "share.confirmEnd",
                    service = link.service_name,
                    devices = active
                        .map(|claim| format!("{} · {}", claim.name, unique_label(&claim.peer_id)))
                        .collect::<Vec<_>>()
                        .join(tr!("common.separator"))
                );
                if !interactive::confirm_change(&prompt, false, "CONFIRM_REVOKE")? {
                    return Ok(());
                }
            }
            let result = control
                .send(Method::DELETE, &["share-links", &link.id], &())
                .await?;
            show(result, json_output, &[], tr!("share.ended"))
        }
    }
}

async fn find_link(control: &Control, input: String) -> Result<ShareLink> {
    let input = read_link(input)?;
    let id = if input.starts_with(SHARE_LINK_PREFIX) {
        decode_share_link(&input)?.id
    } else {
        input
    };
    let links: Vec<ShareLink> = control.get(&["share-links"]).await?;
    resolve(&links, &id, |l| &l.id, |l| &l.id).cloned()
}

pub(super) fn remaining(expiry: Option<i64>) -> String {
    let Some(at) = expiry else {
        return tr!("share.permanent").into();
    };
    let ms = at - now_ms();
    if ms <= 0 {
        return tr!("pair.expired").into();
    }
    let minutes = (ms as u64).div_ceil(60_000);
    match (minutes / 60, minutes % 60) {
        (0, m) => tr!("share.minutes", count = m),
        (h, 0) => tr!("share.hours", count = h),
        (h, m) => format!(
            "{} {}",
            tr!("share.hours", count = h),
            tr!("share.minutes", count = m)
        ),
    }
}

fn row(link: &ShareLink) -> ([String; 5], String) {
    let now = now_ms();
    let status = if link.expires_at.is_some_and(|at| at <= now) {
        tr!("pair.expired").into()
    } else if link.ended {
        tr!("share.ended").into()
    } else if link.claim_until <= now {
        tr!("share.claimExpired").into()
    } else if link.claims.len() >= link.max_devices as usize {
        tr!("share.full").into()
    } else if link.closed {
        tr!("share.closed").into()
    } else if link.expires_at.is_none() {
        tr!("share.claimLeft", time = remaining(Some(link.claim_until)))
    } else {
        tr!("share.open").into()
    };
    let access = if link.closed && !link.claims.iter().any(|peer| peer.active) {
        "—".into()
    } else {
        remaining(link.expires_at)
    };
    let recipients = link
        .claims
        .iter()
        .map(|peer| {
            let device = format!("  {} · {}", peer.name, unique_label(&peer.peer_id));
            if peer.active || link.ended {
                device
            } else {
                format!("{device} · {}", tr!("entry.revoked"))
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    (
        [
            link.service_name.clone(),
            unique_label(&link.id).into(),
            format!("{}/{}", link.claims.len(), link.max_devices),
            status,
            access,
        ],
        recipients,
    )
}

pub(super) fn read_link(input: String) -> Result<String> {
    let input = if input == "-" { stdin()? } else { input };
    // Phone shares can include a title or punctuation around the link.
    Ok(input
        .split(|ch: char| !ch.is_ascii_alphanumeric() && !":/_-".contains(ch))
        .find(|part| part.starts_with("locall://invite/"))
        .unwrap_or(input.trim())
        .into())
}

async fn preview_link(control: &Control, invitation: &str) -> Result<ShareOfferView> {
    let value = control
        .send(
            Method::POST,
            &["share-links", "preview"],
            &json!({"invitation":invitation}),
        )
        .await?;
    Ok(serde_json::from_value(value)?)
}

fn summary(view: &ShareOfferView) -> String {
    let offer = &view.offer;
    let service = &offer.service;
    let duration = remaining(service.expires_at);
    let access = if offer.already_authorized {
        format!("{} · {duration}", tr!("share.existing"))
    } else {
        duration
    };
    let label = tr!(
        "share.offer",
        service = service.name,
        provider = offer.provider_name,
        access = access
    );
    let target = match (&view.ready_entry, &service.adapter) {
        (Some(entry), _) => list::entry_address(entry),
        (_, Some(adapter)) => adapter.id.clone(),
        _ => list::remote_ports(&service.endpoints),
    };
    if target.is_empty() {
        label
    } else {
        format!("{label} · {target}")
    }
}

fn local_request(service: &locall_core::RemoteService) -> UseService {
    UseService {
        peer_id: service.peer_id.clone(),
        service_id: service.id.clone(),
        endpoint_id: None,
        ports: vec![],
    }
}

pub(super) async fn accept(
    control: &Control,
    invitation: &str,
    preview: bool,
    ports: Vec<EntryPort>,
    json_output: bool,
) -> Result<()> {
    let guided = interactive::available(json_output);
    let service = if preview || guided {
        let view = preview_link(control, invitation).await?;
        if preview {
            if json_output {
                return show(json!(view), true, &[], "");
            }
            writeln!(io::stdout(), "{}", summary(&view))?;
            return Ok(());
        }
        if ports.is_empty()
            && let Some(entry) = &view.ready_entry
        {
            return list::saved_entries(control, std::slice::from_ref(entry));
        }
        eprintln!("{}", summary(&view));
        if !interactive::confirm_change(tr!("share.connect"), false, "CONFIRM_SHARE")? {
            return Ok(());
        }
        Some(view.offer.service)
    } else {
        None
    };
    let mut result = control
        .send(
            Method::POST,
            &["share-links", "claim"],
            &json!({"invitation":invitation, "ports":ports}),
        )
        .await;
    let mut review = service.as_ref();
    loop {
        let error = match result {
            Ok(value) => return entry::finish(control, value, json_output).await,
            Err(error) => error,
        };
        let code = error.downcast_ref::<CoreError>().map(|e| e.code.as_str());
        let Some(service) = &service else {
            if code == Some("ADAPTER_APPROVAL_REQUIRED") {
                let service = preview_link(control, invitation).await?.offer.service;
                let command = entry::use_command(&local_request(&service));
                bail!(CoreError::new(
                    "ADAPTER_APPROVAL_REQUIRED",
                    tr!("share.review", command = command)
                ));
            }
            return Err(error);
        };
        let retry = match code {
            Some("ADAPTER_APPROVAL_REQUIRED") if review.take().is_some() => {
                adapters::ScriptApproval::default()
                    .prepare(control, service, false)
                    .await?
            }
            Some("GROUP_CONFLICT") => {
                interactive::confirm_change(tr!("prompt.retryGroup"), false, "GROUP_CONFLICT")?
            }
            _ => return Err(error),
        };
        if !retry {
            return Ok(());
        }
        // The grant is already saved. Only retry the local application group.
        result = control
            .send(Method::POST, &["entries"], &local_request(service))
            .await;
    }
}
