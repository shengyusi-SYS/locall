use std::{
    io::{self, Write},
    time::Duration,
};

use anyhow::{Result, bail};
use clap::Subcommand;
use locall_core::{LanDiscoveryStatus, NodeView, PairingWindow, SHARE_LINK_PREFIX};
use reqwest::Method;
use serde_json::{Value, json};

use super::{
    Control, CoreError, PairingState, PairingView, interactive, invite_qr, resolve, share, show,
    unique_label,
};

const WINDOW: [&str; 2] = ["pairings", "window"];

#[derive(Subcommand)]
pub(crate) enum Pair {
    #[command(about = tr!("help.nearby"))]
    Nearby {
        #[arg(long, value_name = "NODE_ID", help = tr!("help.nearbyPeer"))]
        peer: Option<String>,
    },
    #[command(about = tr!("help.openPairing"))]
    Open,
    #[command(about = tr!("help.closePairing"))]
    Close,
    #[command(about = tr!("help.pairByAddress"))]
    Connect {
        #[arg(value_name = "HOST[:PORT]", help = tr!("help.pairAddress", port = locall_core::DEFAULT_DIRECT_PORT))]
        address: String,
    },
    #[command(about = tr!("help.invite"))]
    Invite(invite_qr::Output),
    #[command(about = tr!("help.accept"))]
    Accept {
        #[arg(help = tr!("help.invitation"))]
        invitation: String,
    },
    #[command(about = tr!("help.pending"))]
    List,
    #[command(about = tr!("help.pairDetails"))]
    Show { pairing: String },
    #[command(about = tr!("help.confirm"))]
    Confirm {
        #[arg(help = tr!("help.pairId"))]
        pairing: String,
    },
    #[command(about = tr!("help.cancel"))]
    Cancel { pairing: String },
    #[command(about = tr!("help.revoke"))]
    Revoke { invitation: String },
}

pub(super) async fn execute(control: &Control, command: Pair, json_output: bool) -> Result<()> {
    let verify = matches!(
        command,
        Pair::Accept { .. } | Pair::Nearby { .. } | Pair::Connect { .. }
    );
    let result = match command {
        Pair::Open | Pair::Close => {
            let open = matches!(command, Pair::Open);
            let method = if open { Method::POST } else { Method::DELETE };
            let window = control.send(method, &WINDOW, &()).await?;
            if !json_output && open {
                local_id(control).await?;
            }
            return show(
                window,
                json_output,
                &[],
                if open {
                    tr!("pair.opened")
                } else {
                    tr!("pair.closed")
                },
            );
        }
        Pair::Nearby { peer: None } if !interactive::available(json_output) => {
            let window: PairingWindow = control.get(&WINDOW).await?;
            if json_output {
                return show(json!(window), true, &[], "");
            }
            require_discovery(&window)?;
            if window.nearby.is_empty() {
                writeln!(io::stdout(), "{}", tr!("pair.noNearby"))?;
            }
            for peer in window.nearby {
                writeln!(io::stdout(), "{}", peer.peer_id)?;
            }
            return Ok(());
        }
        Pair::Nearby { peer: None } => {
            let Some(value) = nearby(control).await? else {
                return Ok(());
            };
            value
        }
        Pair::Nearby { peer: Some(id) } => select_peer(control, &id).await?,
        Pair::Connect { address } => {
            control
                .send(Method::POST, &["pairings"], &json!({"address":address}))
                .await?
        }
        Pair::Invite(output) => {
            let result = control
                .send(Method::POST, &["invitations"], &json!({"lan":output.lan}))
                .await?;
            return output.print(result, json_output, tr!("pair.continue"));
        }
        Pair::Accept { invitation } => {
            let invitation = share::read_link(invitation)?;
            if invitation.starts_with(SHARE_LINK_PREFIX) {
                return share::accept(control, &invitation, false, vec![], json_output).await;
            }
            control
                .send(
                    Method::POST,
                    &["pairings"],
                    &json!({ "invitation": invitation }),
                )
                .await?
        }
        Pair::List => {
            let value = control.get(&["pairings"]).await?;
            if json_output {
                return show(value, true, &[], "");
            }
            let mut items: Vec<PairingView> = serde_json::from_value(value)?;
            items.sort_by_key(|item| !needs_action(item));
            if items.is_empty() {
                writeln!(io::stdout(), "{}", tr!("pair.empty"))?;
            }
            for item in &items {
                print_pairing(item)?;
            }
            return Ok(());
        }
        Pair::Show { pairing } => {
            let pairing = pairing_id(control, &pairing).await?;
            control.get(&["pairings", &pairing]).await?
        }
        Pair::Confirm { pairing } => {
            let pairing = pairing_id(control, &pairing).await?;
            confirm(control, &pairing).await?
        }
        Pair::Cancel { pairing } => {
            let pairing = pairing_id(control, &pairing).await?;
            let result = control
                .send(Method::DELETE, &["pairings", &pairing], &())
                .await?;
            return show(result, json_output, &[], tr!("pair.cancelled"));
        }
        Pair::Revoke { invitation } => {
            let invitation = if invitation.starts_with("locall://") {
                locall_core::node::decode_invitation(&invitation)?.id
            } else {
                invitation
            };
            let result = control
                .send(Method::DELETE, &["invitations", &invitation], &())
                .await?;
            return show(result, json_output, &[], tr!("pair.revoked"));
        }
    };
    if json_output {
        return show(result, true, &[], "");
    }
    let mut pairing: PairingView = serde_json::from_value(result)?;
    if verify && needs_action(&pairing) && interactive::available(false) && confirm_code(&pairing)?
    {
        pairing = serde_json::from_value(confirm(control, &pairing.id).await?)?;
    }
    print_pairing(&pairing)
}

async fn confirm(control: &Control, id: &str) -> Result<Value> {
    control
        .send(Method::POST, &["pairings", id, "confirm"], &())
        .await
}

fn confirm_code(item: &PairingView) -> Result<bool> {
    let prompt = tr!("prompt.confirm", device = subject(item), code = item.code);
    interactive::confirm_change(&prompt, false, "CONFIRM_PAIRING")
}

pub(super) fn resume(item: PairingView) -> Result<Option<Pair>> {
    if !needs_action(&item) {
        return Ok(Some(Pair::Show { pairing: item.id }));
    }
    Ok(confirm_code(&item)?.then_some(Pair::Confirm { pairing: item.id }))
}

pub(super) fn needs_action(item: &PairingView) -> bool {
    item.state == PairingState::WaitingConfirmation
}

fn subject(item: &PairingView) -> String {
    let id = unique_label(&item.peer_id);
    item.peer_name
        .as_ref()
        .map_or_else(|| id.to_owned(), |name| format!("{name} ({id})"))
}

pub(super) fn summary(item: &PairingView) -> String {
    let state = match item.state {
        PairingState::WaitingConfirmation => tr!("pair.local"),
        PairingState::WaitingPeer => tr!("pair.remote"),
        PairingState::Completed => tr!("pair.done"),
        PairingState::Cancelled => tr!("pair.cancel"),
        PairingState::Expired => tr!("pair.expired"),
    };
    format!("{} · {state}", subject(item))
}

fn print_pairing(item: &PairingView) -> Result<()> {
    let id = unique_label(&item.id);
    let mut output = io::stdout().lock();
    writeln!(output, "{} · {id}", summary(item))?;
    if matches!(
        item.state,
        PairingState::WaitingConfirmation | PairingState::WaitingPeer
    ) {
        writeln!(output, "  {}", tr!("pair.code", code = item.code))?;
    }
    if item.state == PairingState::WaitingConfirmation {
        writeln!(output, "  {}", tr!("pair.confirm", id = id))?;
    }
    Ok(())
}

async fn pairing_id(control: &Control, id: &str) -> Result<String> {
    if id.len() == 64 {
        return Ok(id.into());
    }
    let list: Vec<PairingView> = control.get(&["pairings"]).await?;
    Ok(resolve(&list, id, |item| &item.id, |item| &item.id)?
        .id
        .clone())
}

async fn local_id(control: &Control) -> Result<()> {
    let node: NodeView = control.get(&["node"]).await?;
    eprintln!(
        "{}",
        tr!("pair.thisDevice", id = unique_label(&node.device_id))
    );
    Ok(())
}

async fn select_peer(control: &Control, id: &str) -> Result<Value> {
    control
        .send(Method::POST, &["pairings"], &json!({"nearby_peer_id":id}))
        .await
}

fn require_discovery(window: &PairingWindow) -> Result<()> {
    if window.lan.status != LanDiscoveryStatus::Active {
        let reason = window
            .lan
            .reason
            .as_deref()
            .map(crate::language::message)
            .unwrap_or_else(|| tr!("pair.noDiscovery").into());
        bail!(CoreError::new("LAN_UNAVAILABLE", reason));
    }
    Ok(())
}

async fn nearby(control: &Control) -> Result<Option<Value>> {
    let mut window: PairingWindow = control.get(&WINDOW).await?;
    require_discovery(&window)?;
    local_id(control).await?;
    let opened = window.expires_at.is_none();
    if opened {
        window = serde_json::from_value(control.send(Method::POST, &WINDOW, &()).await?)?;
    }
    let result = tokio::select! {
        result = choose_nearby(control, window) => result,
        signal = tokio::signal::ctrl_c() => signal.map(|_|None).map_err(anyhow::Error::from),
    };
    if opened {
        let _ = control.send(Method::DELETE, &WINDOW, &()).await;
    }
    result
}

async fn choose_nearby(control: &Control, mut window: PairingWindow) -> Result<Option<Value>> {
    eprintln!("{}", tr!("pair.waiting"));
    loop {
        if let Some(id) = window.pairing_id {
            return Ok(Some(control.get(&["pairings", &id]).await?));
        }
        if window.expires_at.is_none() {
            return Ok(None);
        }
        require_discovery(&window)?;
        if window.nearby.is_empty() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        } else {
            let mut choices: Vec<_> = window.nearby.iter().map(|p| p.peer_id.as_str()).collect();
            choices.push(tr!("pair.refresh"));
            let Some(index) =
                interactive::select(tr!("pair.choose"), &choices, |label| (*label).to_owned())?
            else {
                return Ok(None);
            };
            if let Some(peer) = window.nearby.get(index) {
                return Ok(Some(select_peer(control, &peer.peer_id).await?));
            }
        }
        window = control.get(&WINDOW).await?;
    }
}
