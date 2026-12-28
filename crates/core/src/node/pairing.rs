//! One-use invitations, identity-bound verification, and paired devices.

use super::{
    Node, PairingRoute,
    runtime::{FlowScope, State},
};
use crate::{CoreError, Result, model::*};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use std::collections::HashSet;

const INVITE_PREFIX: &str = "locall://invite/v2/";

enum PairingUpdate {
    Confirm,
    Remote {
        peer: String,
        confirmed: bool,
        committed: bool,
    },
}

pub enum PairingScope {
    History,
    Pending,
    Invitation(String),
}

#[derive(Serialize, Deserialize)]
struct CompactInvitation {
    id: [u8; 16],
    token: [u8; 32],
    endpoint: EndpointAddr,
    expires_at: i64,
}

pub(super) fn encode_link(
    prefix: &str,
    endpoint: EndpointAddr,
    expires_at: i64,
) -> Result<(CreatedInvitation, String)> {
    let id = uuid::Uuid::new_v4();
    let invitation = CompactInvitation {
        id: *id.as_bytes(),
        token: rand::random(),
        endpoint,
        expires_at,
    };
    let bytes = postcard::to_allocvec(&invitation).map_err(|_| CoreError::internal())?;
    let hash = blake3::hash(hex::encode(invitation.token).as_bytes())
        .to_hex()
        .to_string();
    let link = CreatedInvitation {
        id: id.to_string(),
        text: format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes)),
        expires_at,
    };
    Ok((link, hash))
}

pub(super) fn decode_link(prefix: &str, text: &str) -> Result<InvitationPayload> {
    let encoded = text
        .trim()
        .strip_prefix(prefix)
        .ok_or_else(|| CoreError::invalid("Invalid invitation link"))?;
    if encoded.len() > 16 * 1024 {
        return Err(CoreError::invalid("Invitation too long"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| CoreError::invalid("Invalid invitation encoding"))?;
    let (payload, remaining) = postcard::take_from_bytes::<CompactInvitation>(&bytes)
        .map_err(|_| CoreError::invalid("Invalid invitation content"))?;
    if !remaining.is_empty() {
        return Err(CoreError::invalid("Invalid invitation content"));
    }
    Ok(InvitationPayload {
        id: uuid::Uuid::from_bytes(payload.id).to_string(),
        token: hex::encode(payload.token),
        endpoint: payload.endpoint,
        expires_at: payload.expires_at,
    })
}

pub fn decode_invitation(text: &str) -> Result<InvitationPayload> {
    let invitation = decode_link(INVITE_PREFIX, text)?;
    if invitation.expires_at <= now_ms() {
        return Err(CoreError::new(
            "INVITE_EXPIRED",
            "Invitation expired. Send a new invitation",
        ));
    }
    Ok(invitation)
}

pub(super) fn device(row: &sqlx::sqlite::SqliteRow) -> Result<Device> {
    let reported_name: String = row.try_get("name")?;
    let alias: Option<String> = row.try_get("alias")?;
    Ok(Device {
        peer_id: row.try_get("peer_id")?,
        guest: row.try_get("guest")?,
        fixed_addresses: row
            .try_get::<sqlx::types::Json<Vec<String>>, _>("fixed_addresses")?
            .0,
        name: alias.clone().unwrap_or_else(|| reported_name.clone()),
        reported_name,
        alias,
        pairing_id: row.try_get("pairing_id")?,
        paired_at: row.try_get("paired_at")?,
    })
}

impl Node {
    pub(crate) async fn update_peer_name(&self, peer_id: &str, name: String) -> Result<()> {
        let peer_id = peer_id.to_owned();
        let name = super::valid_device_name(name)?;
        self.execute(move |state| {
            Box::pin(async move {
                sqlx::query("UPDATE devices SET name=? WHERE peer_id=? AND name!=?")
                    .bind(&name)
                    .bind(peer_id)
                    .bind(&name)
                    .execute(&state.pool)
                    .await?;
                Ok(())
            })
        })
        .await
    }

    pub async fn devices(&self) -> Result<Vec<Device>> {
        self.execute(|state| {
            Box::pin(async move {
                sqlx::query("SELECT * FROM visible_devices ORDER BY paired_at")
                    .fetch_all(&state.pool)
                    .await?
                    .iter()
                    .map(device)
                    .collect()
            })
        })
        .await
    }

    pub async fn device_labels(&self) -> Result<Vec<DeviceLabel>> {
        self.execute(|state| {
            Box::pin(async move {
                Ok(sqlx::query_as(
                    "SELECT peer_id, COALESCE(alias, name) AS name
                     FROM visible_devices ORDER BY paired_at",
                )
                .fetch_all(&state.pool)
                .await?)
            })
        })
        .await
    }

    pub(crate) async fn visible_peer_ids(&self) -> Result<HashSet<String>> {
        self.execute(|state| {
            Box::pin(async move {
                let ids = sqlx::query_scalar("SELECT peer_id FROM visible_devices")
                    .fetch_all(&state.pool)
                    .await?;
                Ok(ids.into_iter().collect())
            })
        })
        .await
    }

    pub(crate) async fn pairing_id(&self, peer: &str) -> Result<Option<String>> {
        let peer = peer.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                Ok(sqlx::query_scalar(
                    "SELECT pairing_id FROM devices WHERE peer_id=? AND mutual=1 AND guest=0",
                )
                .bind(peer)
                .fetch_optional(&state.pool)
                .await?)
            })
        })
        .await
    }

    pub(crate) async fn require_paired_peer(&self, peer_id: &str) -> Result<()> {
        let peer_id = peer_id.to_owned();
        self.execute(move |state| {
            Box::pin(async move { require_pair(&state.pool, &peer_id).await.map(|_| ()) })
        })
        .await
    }
    pub async fn set_device_alias(&self, peer_id: &str, alias: String) -> Result<Device> {
        let alias = if alias.trim().is_empty() {
            None
        } else {
            Some(super::valid_device_name(alias)?)
        };
        let peer = peer_id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let row = sqlx::query(
                    "UPDATE devices SET alias=? WHERE peer_id=? AND mutual=1 RETURNING *",
                )
                .bind(alias)
                .bind(peer)
                .fetch_optional(&state.pool)
                .await?
                .ok_or_else(|| CoreError::new("NOT_FOUND", "Device not found"))?;
                device(&row)
            })
        })
        .await
    }
    pub async fn delete_device(&self, peer_id: &str) -> Result<()> {
        let peer_id = peer_id.to_owned();
        let node = self.clone();
        self.execute_and_drain(move |state| {
            Box::pin(async move {
                let mut tx = state.pool.begin().await?;
                sqlx::query("DELETE FROM devices WHERE peer_id=?")
                    .bind(&peer_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM grants WHERE peer_id=?")
                    .bind(&peer_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM remote_services WHERE peer_id=?")
                    .bind(&peer_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM peer_addresses WHERE peer_id=?")
                    .bind(&peer_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "UPDATE pairings SET cancelled=1,route=NULL WHERE inviter_id=? OR invitee_id=?",
                )
                .bind(&peer_id)
                .bind(&peer_id)
                .execute(&mut *tx)
                .await?;
                let entry_ids: Vec<String> =
                    sqlx::query_scalar("DELETE FROM entries WHERE peer_id=? RETURNING id")
                        .bind(&peer_id)
                        .fetch_all(&mut *tx)
                        .await?;
                state.commit(tx).await?;
                let mut tasks = state.stop_flows(FlowScope::Peer(&peer_id));
                for id in entry_ids {
                    state.stop_listener(&id, &mut tasks);
                }
                if let Some(runtime) = &state.transport {
                    runtime.close_peer_services(&peer_id);
                }
                node.entries_changed();
                Ok(((), tasks))
            })
        })
        .await
    }
    pub async fn create_invitation(&self) -> Result<CreatedInvitation> {
        self.create_invitation_for(false).await
    }

    pub async fn create_invitation_for(&self, lan: bool) -> Result<CreatedInvitation> {
        let (runtime, endpoint) = self.invitation_address(lan).await?;
        self.issue_invitation(runtime, endpoint, None).await
    }

    pub(super) async fn invitation_address(
        &self,
        lan: bool,
    ) -> Result<(crate::transport::TransportRuntime, EndpointAddr)> {
        let runtime = self.transport().await?;
        let endpoint = if lan {
            runtime.lan_endpoint()?
        } else {
            runtime.invitation_endpoint().await?
        };
        Ok((runtime, endpoint))
    }

    pub(crate) async fn issue_invitation(
        &self,
        runtime: crate::transport::TransportRuntime,
        endpoint: EndpointAddr,
        window_peer: Option<String>,
    ) -> Result<CreatedInvitation> {
        self.execute(move |state| {
            Box::pin(async move {
                if runtime.is_stopping() || *state.runtime.borrow() != RuntimeState::Running {
                    return Err(CoreError::new("CORE_STOPPED", "Start forwarding first"));
                }
                let (invitation, hash) = encode_link(INVITE_PREFIX, endpoint, now_ms() + 600_000)?;
                sqlx::query(
                    "INSERT INTO invitations(id,token_hash,expires_at,window_peer) VALUES(?,?,?,?)",
                )
                .bind(&invitation.id)
                .bind(hash)
                .bind(invitation.expires_at)
                .bind(window_peer)
                .execute(&state.pool)
                .await?;
                Ok(invitation)
            })
        })
        .await
    }

    pub async fn revoke_invitation(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let mut tx = state.pool.begin().await?;
                sqlx::query("UPDATE invitations SET revoked=1 WHERE id=?")
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "UPDATE pairings SET cancelled=1,route=NULL WHERE invitation_id=? AND local_committed=0",
                )
                .bind(&id)
                .execute(&mut *tx)
                .await?;
                state.commit(tx).await
            })
        })
        .await
    }
    pub async fn claim_invitation(&self, peer_id: &str, id: &str, token: &str) -> Result<Pairing> {
        self.claim_via(peer_id, id, token, None, false).await
    }
    pub(crate) async fn claim_via(
        &self,
        peer_id: &str,
        id: &str,
        token: &str,
        route: Option<PairingRoute>,
        window_permit: bool,
    ) -> Result<Pairing> {
        parse_peer(peer_id)?;
        let (peer, id, token) = (peer_id.to_owned(), id.to_owned(), token.to_owned());
        self.execute(move |state|Box::pin(async move {
            if peer==state.device_id {return Err(CoreError::invalid("Choose another device to pair with"));}
            let mut tx=state.pool.begin().await?;
            let row=sqlx::query("SELECT * FROM invitations WHERE id=?").bind(&id).fetch_optional(&mut *tx).await?.ok_or_else(||CoreError::invalid("Invalid invitation"))?;
            let expected:String=row.try_get("token_hash")?;
            if expected!=blake3::hash(token.as_bytes()).to_hex().as_str() {return Err(CoreError::invalid("Invalid invitation token"));}
            if row.try_get::<bool,_>("revoked")? {return Err(CoreError::new("PAIRING_ENDED","Invitation revoked"));}
            if row.try_get::<i64,_>("expires_at")?<=now_ms(){return Err(CoreError::new("INVITE_EXPIRED","Invitation expired"));}
            if let Some(claimed)=row.try_get::<Option<String>,_>("claimed_by")? {
                if claimed!=peer {return Err(CoreError::new("INVITE_USED","Invitation already claimed. Send a new invitation"));}
                let pairing_id:String=row.try_get("pairing_id")?;
                tx.rollback().await?;
                let pairing=read_pairing(state,&pairing_id).await?;
                ensure_pairing_active(&pairing)?;
                return Ok(pairing);
            }
            if let Some(expected) = row.try_get::<Option<String>,_>("window_peer")?
                && (!window_permit || expected != peer)
            {
                return Err(CoreError::new("PEER_UNAVAILABLE","The pairing window is closed"));
            }
            let pairing_id=hex::encode(rand::random::<[u8;32]>());
            let expires_at:i64=row.try_get("expires_at")?;
            let changed=sqlx::query("UPDATE invitations SET claimed_by=?,pairing_id=? WHERE id=? AND claimed_by IS NULL AND revoked=0 AND expires_at>?")
                .bind(&peer).bind(&pairing_id).bind(&id).bind(now_ms()).execute(&mut *tx).await?.rows_affected();
            if changed!=1{return Err(CoreError::new("INVITE_USED","Invitation already claimed"));}
            sqlx::query("INSERT INTO pairings(id,invitation_id,inviter_id,invitee_id,expires_at,peer_name,route) VALUES(?,?,?,?,?,?,?)")
                .bind(&pairing_id).bind(&id).bind(&state.device_id).bind(&peer).bind(expires_at)
                .bind(route.as_ref().map(|r|&r.peer_name)).bind(route.as_ref().map(sqlx::types::Json)).execute(&mut *tx).await?;
            state.commit(tx).await?;
            read_pairing(state,&pairing_id).await
        })).await
    }
    pub async fn import_pairing(
        &self,
        invitation: &InvitationPayload,
        pairing: &Pairing,
    ) -> Result<Pairing> {
        self.import_via(invitation, pairing, None).await
    }
    pub(crate) async fn import_via(
        &self,
        invitation: &InvitationPayload,
        pairing: &Pairing,
        route: Option<PairingRoute>,
    ) -> Result<Pairing> {
        let inviter_id = invitation.endpoint.id.to_string();
        let invitation_id = invitation.id.clone();
        let expires_at = invitation.expires_at;
        let pairing = pairing.clone();
        self.execute(move |state|Box::pin(async move {
            if pairing.inviter_id!=inviter_id || pairing.invitee_id!=state.device_id || pairing.invitation_id!=invitation_id {
                return Err(CoreError::invalid("Verification session does not match the invitation"));
            }
            verification_code(&pairing.invitation_id,&pairing.id,&pairing.inviter_id,&pairing.invitee_id)?;
            let mut tx=state.pool.begin().await?;
            sqlx::query("INSERT INTO pairings(id,invitation_id,inviter_id,invitee_id,expires_at,peer_name,route) VALUES(?,?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING")
                .bind(&pairing.id).bind(&pairing.invitation_id).bind(&pairing.inviter_id).bind(&pairing.invitee_id).bind(pairing.expires_at.min(expires_at))
                .bind(route.as_ref().map(|r|&r.peer_name)).bind(route.as_ref().map(sqlx::types::Json)).execute(&mut *tx).await?;
            state.commit(tx).await?;
            let stored=read_pairing(state,&pairing.id).await?;
            ensure_pairing_active(&stored)?;
            if stored.inviter_id!=pairing.inviter_id || stored.invitee_id!=pairing.invitee_id || stored.invitation_id!=pairing.invitation_id {return Err(CoreError::invalid("Verification session identity mismatch"));}
            Ok(stored)
        })).await
    }
    pub async fn pairings(&self, scope: PairingScope) -> Result<Vec<Pairing>> {
        self.execute(move |state| {
            Box::pin(async move {
                let query = match &scope {
                    PairingScope::History => {
                        sqlx::query("SELECT * FROM pairings ORDER BY expires_at DESC")
                    }
                    PairingScope::Invitation(id) => sqlx::query(
                        "SELECT * FROM pairings WHERE invitation_id=? AND cancelled=0
                         AND (local_committed OR expires_at>?)",
                    )
                    .bind(id)
                    .bind(now_ms()),
                    PairingScope::Pending => sqlx::query(
                        "SELECT * FROM pairings WHERE cancelled=0
                         AND (local_committed OR expires_at>?)
                         AND (NOT local_committed OR NOT remote_committed)
                         ORDER BY expires_at DESC",
                    )
                    .bind(now_ms()),
                };
                query
                    .fetch_all(&state.pool)
                    .await?
                    .into_iter()
                    .map(|row| pairing_from_row(&state.device_id, row))
                    .collect()
            })
        })
        .await
    }

    /// Both confirmations are durable, but the peer's last commit message
    /// may have been lost before this side could mark the device mutual.
    pub(crate) async fn pending_commit(&self, peer: &str) -> Result<Option<Pairing>> {
        let peer = peer.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let row = sqlx::query(
                    "SELECT * FROM pairings WHERE (inviter_id=?1 OR invitee_id=?1)
                     AND local_committed=1 AND remote_committed=0 AND cancelled=0",
                )
                .bind(peer)
                .fetch_optional(&state.pool)
                .await?;
                row.map(|row| pairing_from_row(&state.device_id, row))
                    .transpose()
            })
        })
        .await
    }

    pub async fn pairing(&self, id: &str) -> Result<Pairing> {
        let id = id.to_owned();
        self.execute(move |state| Box::pin(async move { read_pairing(state, &id).await }))
            .await
    }

    pub async fn confirm_pairing(&self, id: &str) -> Result<Pairing> {
        self.update_pairing(id, PairingUpdate::Confirm).await
    }

    pub async fn receive_pairing_status(
        &self,
        peer_id: &str,
        id: &str,
        remote_confirmed: bool,
        remote_committed: bool,
    ) -> Result<Pairing> {
        self.update_pairing(
            id,
            PairingUpdate::Remote {
                peer: peer_id.to_owned(),
                confirmed: remote_confirmed,
                committed: remote_committed,
            },
        )
        .await
    }

    async fn update_pairing(&self, id: &str, update: PairingUpdate) -> Result<Pairing> {
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let pairing = read_pairing(state, &id).await?;
                ensure_pairing_active(&pairing)?;
                let write = match update {
                    PairingUpdate::Confirm if pairing.local_confirmed => return Ok(pairing),
                    PairingUpdate::Confirm => sqlx::query(
                        "UPDATE pairings SET local_confirmed=1 WHERE id=? AND cancelled=0",
                    )
                    .bind(&id),
                    PairingUpdate::Remote {
                        peer,
                        confirmed,
                        committed,
                    } => {
                        if pairing.peer_id != peer {
                            return Err(CoreError::new(
                                "PAIRING_ENDED",
                                "Verification session belongs to another device",
                            ));
                        }
                        if committed && !confirmed {
                            return Err(CoreError::invalid(
                                "Invalid pairing state on the other device",
                            ));
                        }
                        if (!confirmed || pairing.remote_confirmed)
                            && (!committed || pairing.remote_committed)
                        {
                            return Ok(pairing);
                        }
                        sqlx::query(
                            "UPDATE pairings SET remote_confirmed=MAX(remote_confirmed,?),
                             remote_committed=MAX(remote_committed,?) WHERE id=?",
                        )
                        .bind(confirmed)
                        .bind(committed)
                        .bind(&id)
                    }
                };
                let mut tx = state.pool.begin().await?;
                write.execute(&mut *tx).await?;
                commit_pair_if_confirmed(&mut tx, &id, &state.device_id).await?;
                state.commit(tx).await?;
                read_pairing(state, &id).await
            })
        })
        .await
    }

    pub(crate) async fn apply_pairing_reply(
        &self,
        pending: &Pairing,
        reply: Result<Pairing>,
    ) -> Result<()> {
        let remote = match reply {
            Ok(remote) => remote,
            Err(error) if matches!(error.code.as_str(), "PAIRING_ENDED" | "INVITE_EXPIRED") => {
                return self.peer_ended_pairing(&pending.id).await;
            }
            Err(_) => return Ok(()),
        };
        self.receive_pairing_status(
            &pending.peer_id,
            &pending.id,
            remote.local_confirmed,
            remote.local_committed,
        )
        .await?;
        Ok(())
    }

    pub async fn cancel_pairing(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let pairing = read_pairing(state, &id).await?;
                if pairing.local_committed {
                    return Err(CoreError::new(
                        "PAIRING_ENDED",
                        "Unpair confirmed devices from the device list",
                    ));
                }
                sqlx::query("UPDATE pairings SET cancelled=1,route=NULL WHERE id=?")
                    .bind(&id)
                    .execute(&state.pool)
                    .await?;
                Ok(())
            })
        })
        .await
    }

    /// A cancelled peer answers the next sync with PAIRING_ENDED. Discard
    /// a half-commit, but never remove an established device on a remote reply.
    async fn peer_ended_pairing(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let mut tx = state.pool.begin().await?;
                sqlx::query("UPDATE pairings SET cancelled=1,route=NULL WHERE id=? AND NOT (local_committed AND remote_committed)")
                    .bind(&id).execute(&mut *tx).await?;
                sqlx::query("DELETE FROM devices WHERE pairing_id=? AND mutual=0")
                    .bind(&id).execute(&mut *tx).await?;
                state.commit(tx).await
            })
        })
        .await
    }
}

pub(super) fn parse_peer(value: &str) -> Result<iroh::EndpointId> {
    value
        .parse()
        .map_err(|_| CoreError::invalid("Invalid device identity format"))
}
pub fn verification_code(
    invitation: &str,
    pairing: &str,
    inviter: &str,
    invitee: &str,
) -> Result<String> {
    let invitation = uuid::Uuid::parse_str(invitation)
        .map_err(|_| CoreError::invalid("Invalid invitation ID"))?;
    let pairing =
        hex::decode(pairing).map_err(|_| CoreError::invalid("Invalid verification session ID"))?;
    if pairing.len() != 32 {
        return Err(CoreError::invalid("Invalid verification session ID"));
    }
    let inviter = parse_peer(inviter)?;
    let invitee = parse_peer(invitee)?;
    let mut hash = blake3::Hasher::new();
    hash.update(b"locall-pair-v1");
    hash.update(invitation.as_bytes());
    hash.update(&pairing);
    hash.update(inviter.as_bytes());
    hash.update(invitee.as_bytes());
    let value = hex::encode_upper(&hash.finalize().as_bytes()[..6]);
    Ok(format!("{}-{}-{}", &value[..4], &value[4..8], &value[8..]))
}
async fn read_pairing(state: &State, id: &str) -> Result<Pairing> {
    let row = sqlx::query("SELECT * FROM pairings WHERE id=?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(CoreError::not_found)?;
    pairing_from_row(&state.device_id, row)
}

fn pairing_from_row(own: &str, row: sqlx::sqlite::SqliteRow) -> Result<Pairing> {
    let id: &str = row.try_get("id")?;
    let inviter: String = row.try_get("inviter_id")?;
    let invitee: String = row.try_get("invitee_id")?;
    let invitation: String = row.try_get("invitation_id")?;
    let local_confirmed: bool = row.try_get("local_confirmed")?;
    let remote_confirmed: bool = row.try_get("remote_confirmed")?;
    let local_committed: bool = row.try_get("local_committed")?;
    let remote_committed: bool = row.try_get("remote_committed")?;
    let expires_at: i64 = row.try_get("expires_at")?;
    let cancelled: bool = row.try_get("cancelled")?;
    let pairing_state = if cancelled {
        PairingState::Cancelled
    } else if local_committed && remote_committed {
        PairingState::Completed
    } else if !local_committed && expires_at <= now_ms() {
        PairingState::Expired
    } else if local_confirmed {
        PairingState::WaitingPeer
    } else {
        PairingState::WaitingConfirmation
    };
    let peer_id = if own == inviter {
        invitee.clone()
    } else {
        inviter.clone()
    };
    let code = verification_code(&invitation, id, &inviter, &invitee)?;
    Ok(Pairing {
        id: id.to_owned(),
        invitation_id: invitation,
        inviter_id: inviter,
        invitee_id: invitee,
        peer_id,
        code,
        peer_name: row.try_get("peer_name")?,
        expires_at,
        local_confirmed,
        remote_confirmed,
        local_committed,
        remote_committed,
        state: pairing_state,
    })
}
fn ensure_pairing_active(pairing: &Pairing) -> Result<()> {
    match pairing.state {
        PairingState::Cancelled => Err(CoreError::new(
            "PAIRING_ENDED",
            "Verification ended. Send a new invitation",
        )),
        PairingState::Expired => Err(CoreError::new(
            "INVITE_EXPIRED",
            "Verification session expired",
        )),
        _ => Ok(()),
    }
}
async fn commit_pair_if_confirmed(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: &str,
    own: &str,
) -> Result<()> {
    let row = sqlx::query("SELECT * FROM pairings WHERE id=?")
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
    if row.try_get::<bool, _>("cancelled")?
        || !row.try_get::<bool, _>("local_confirmed")?
        || !row.try_get::<bool, _>("remote_confirmed")?
    {
        return Ok(());
    }
    let inviter: String = row.try_get("inviter_id")?;
    let invitee: String = row.try_get("invitee_id")?;
    let peer = if inviter == own { invitee } else { inviter };
    let device =
        sqlx::query_as::<_, (String, bool)>("SELECT pairing_id,guest FROM devices WHERE peer_id=?")
            .bind(&peer)
            .fetch_optional(&mut **tx)
            .await?;
    if let Some((existing, false)) = &device
        && existing != id
    {
        return Err(CoreError::new(
            "PAIRING_ENDED",
            "This device already has a different pairing",
        ));
    }
    let mutual: bool = row.try_get("remote_committed")?;
    sqlx::query("UPDATE pairings SET local_committed=1, route=CASE WHEN ? THEN NULL ELSE route END WHERE id=?")
        .bind(mutual)
        .bind(id)
        .execute(&mut **tx)
        .await?;
    if let Some((previous, true)) = device {
        // Keep the guest's existing access intact until the exchange is complete.
        if !mutual {
            return Ok(());
        }
        sqlx::query("UPDATE devices SET guest=0,pairing_id=?,paired_at=? WHERE peer_id=?")
            .bind(id)
            .bind(now_ms())
            .bind(&peer)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE grants SET pairing_id=? WHERE peer_id=? AND pairing_id=?")
            .bind(id)
            .bind(&peer)
            .bind(previous)
            .execute(&mut **tx)
            .await?;
    } else {
        let name = row
            .try_get::<Option<String>, _>("peer_name")?
            .unwrap_or_else(|| format!("Locall {}", &peer[..peer.len().min(8)]));
        sqlx::query("INSERT INTO devices(peer_id,name,pairing_id,paired_at,mutual) VALUES(?,?,?,?,?) ON CONFLICT(peer_id) DO UPDATE SET mutual=MAX(devices.mutual,excluded.mutual)")
            .bind(&peer).bind(name).bind(id).bind(now_ms()).bind(mutual).execute(&mut **tx).await?;
    }
    if mutual
        && let Some(route) = row.try_get::<Option<sqlx::types::Json<PairingRoute>>, _>("route")?
    {
        if let Some(address) = &route.0.fixed {
            super::addresses::add_fixed_address(tx, id, address).await?;
        }
        route.0.remember(tx).await?;
    }
    Ok(())
}

pub(super) async fn require_pair(pool: &SqlitePool, peer: &str) -> Result<(String, bool)> {
    sqlx::query_as("SELECT pairing_id, guest FROM devices WHERE peer_id=? AND mutual=1")
        .bind(peer)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| CoreError::new("PAIR_REQUIRED", "Confirm pairing on both devices first"))
}
