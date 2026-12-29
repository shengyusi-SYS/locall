//! A service link is a credential held by the recipient. Only its hash and the
//! resulting grants live on the provider. Preview never consumes a place.
use super::{
    Node, PairingRoute,
    grants::{GrantChange, write_grant},
    pairing,
    runtime::{State, drain},
};
use crate::{
    CoreError, CreateShareLink, CreatedShareLink, InvitationPayload, RemoteService, Result,
    RuntimeState, ShareClaim, ShareLink, model::now_ms,
};
use sqlx::{FromRow, Row, SqliteConnection, sqlite::SqliteRow};

pub const SHARE_LINK_PREFIX: &str = "locall://invite/share/";

pub fn decode_share_link(text: &str) -> Result<InvitationPayload> {
    pairing::decode_link(SHARE_LINK_PREFIX, text).map_err(|_| invalid())
}

fn invalid() -> CoreError {
    CoreError::new("SHARE_INVALID", "Invalid service link")
}

#[derive(FromRow)]
struct LinkTerms {
    expires_at: Option<i64>,
    ended: bool,
    claim_until: i64,
    closed: bool,
    max_devices: u32,
}

enum LinkStatus {
    Expired,
    Ended,
    ClaimExpired,
    Closed,
    Full,
    Open,
}

impl LinkTerms {
    fn status(&self, now: i64, taken: u32) -> LinkStatus {
        if self.expires_at.is_some_and(|at| at <= now) {
            LinkStatus::Expired
        } else if self.ended {
            LinkStatus::Ended
        } else if self.claim_until <= now {
            LinkStatus::ClaimExpired
        } else if self.closed {
            LinkStatus::Closed
        } else if taken >= self.max_devices {
            LinkStatus::Full
        } else {
            LinkStatus::Open
        }
    }
}

impl LinkStatus {
    // An existing grant keeps its own expiry. Closing claims affects new devices only.
    fn check(self, authorized: bool, claimed: bool) -> Result<()> {
        let (code, message) = match self {
            Self::Expired => ("SHARE_EXPIRED", "This share has expired"),
            Self::Ended => ("SHARE_ENDED", "This share has ended"),
            _ if authorized => return Ok(()),
            _ if claimed => ("SHARE_REVOKED", "Access to this share was revoked"),
            Self::ClaimExpired => ("SHARE_EXPIRED", "This share link has expired"),
            Self::Closed => ("SHARE_CLOSED", "This link is closed to new devices"),
            Self::Full => ("SHARE_FULL", "This share link has reached its device limit"),
            Self::Open => return Ok(()),
        };
        Err(CoreError::new(code, message))
    }
}

impl Node {
    pub async fn create_share_link(&self, input: CreateShareLink) -> Result<CreatedShareLink> {
        if input.max_devices == 0 {
            return Err(CoreError::invalid("Allow at least one device"));
        }
        let (runtime, endpoint) = self.invitation_address(input.lan).await?;
        self.execute(move |state| {
            Box::pin(async move {
                if runtime.is_stopping() || *state.runtime.borrow() != RuntimeState::Running {
                    return Err(CoreError::new("CORE_STOPPED", "Start forwarding first"));
                }
                let (service_name, _) = state
                    .share_target(&input.service_id, Some(input.target_generation))
                    .await?;
                let created_at = now_ms();
                let (claim_until, expires_at) = input.duration.deadlines(created_at);
                let (invitation, hash) =
                    pairing::encode_link(SHARE_LINK_PREFIX, endpoint, claim_until)?;
                sqlx::query(
                    "INSERT INTO share_links(id,service_id,token_hash,created_at,claim_until,expires_at,max_devices)
                     VALUES(?,?,?,?,?,?,?)",
                )
                .bind(&invitation.id)
                .bind(&input.service_id)
                .bind(hash)
                .bind(created_at)
                .bind(claim_until)
                .bind(expires_at)
                .bind(input.max_devices)
                .execute(&state.pool)
                .await?;
                state.note_share_expiry(expires_at);
                Ok(CreatedShareLink {
                    link: ShareLink {
                        id: invitation.id,
                        service_id: input.service_id,
                        service_name,
                        max_devices: input.max_devices,
                        created_at,
                        claim_until,
                        expires_at,
                        closed: false,
                        ended: false,
                        claims: Vec::new(),
                    },
                    text: invitation.text,
                })
            })
        })
        .await
    }

    pub async fn share_links(&self, service: Option<&str>) -> Result<Vec<ShareLink>> {
        let service = service.map(str::to_owned);
        self.execute(move |state| {
            Box::pin(async move {
                let rows = sqlx::query(
                    "SELECT l.*, s.name AS service_name, c.peer_id, c.claimed_at,
                            coalesce(d.alias,d.name,c.name) AS name, coalesce(g.enabled,0) AS active
                     FROM share_links l JOIN services s ON s.id=l.service_id
                     LEFT JOIN share_claims c ON c.link_id=l.id
                     LEFT JOIN devices d ON d.peer_id=c.peer_id
                     LEFT JOIN grant_status g ON g.peer_id=c.peer_id AND g.service_id=l.service_id AND g.share_link_id=l.id
                     WHERE (?1 IS NULL OR l.service_id=?1)
                     ORDER BY l.created_at DESC,l.id,c.claimed_at,c.peer_id",
                )
                .bind(service)
                .fetch_all(&state.pool)
                .await?;
                let mut links = Vec::<ShareLink>::new();
                let now = now_ms();
                for row in rows {
                    let id: &str = row.try_get("id")?;
                    if links.last().is_none_or(|link| link.id != id) {
                        links.push(ShareLink::from_row(&row)?);
                    }
                    if row.try_get::<Option<&str>, _>("peer_id")?.is_some() {
                        links.last_mut().unwrap().claims.push(ShareClaim::from_row(&row)?);
                    }
                }
                for link in &mut links {
                    let status = LinkTerms {
                        expires_at: link.expires_at,
                        ended: link.ended,
                        claim_until: link.claim_until,
                        closed: link.closed,
                        max_devices: link.max_devices,
                    }.status(now, link.claims.len() as u32);
                    link.ended = matches!(status, LinkStatus::Expired | LinkStatus::Ended);
                    link.closed = !matches!(status, LinkStatus::Open);
                }
                Ok(links)
            })
        })
        .await
    }

    pub(crate) async fn preview_for_peer(
        &self,
        peer: &str,
        id: String,
        token: String,
    ) -> Result<(RemoteService, bool)> {
        let peer = peer.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let access = state.share_access(&peer, &id, &token).await?;
                let service = super::services::read_service(&state.pool, &access.service).await?;
                let published = state.published_service(service, access.expires_at).await?;
                Ok((
                    published.for_share_preview(access.authorized),
                    access.authorized,
                ))
            })
        })
        .await
    }

    pub(crate) async fn grant_share_link(
        &self,
        route: PairingRoute,
        id: String,
        token: String,
    ) -> Result<String> {
        let peer = route.address.id.to_string();
        self.execute(move |state| {
            Box::pin(async move {
                // One node operation owns both the quota check and the transaction.
                let access = state.share_access(&peer, &id, &token).await?;
                let service_id: String = access.service.try_get("id")?;
                if !access.authorized {
                    let mut tx = state.pool.begin().await?;
                    let name = route.peer_name.clone();
                    let pairing = remember_contact(&mut tx, route).await?;
                    sqlx::query(
                        "INSERT INTO share_claims(link_id,peer_id,name,claimed_at) VALUES(?,?,?,?)",
                    )
                    .bind(&id)
                    .bind(&peer)
                    .bind(name)
                    .bind(now_ms())
                    .execute(&mut *tx)
                    .await?;
                    write_grant(
                        &mut tx,
                        &peer,
                        &service_id,
                        &pairing,
                        access.service.try_get("target_generation")?,
                        GrantChange::Claim(&id),
                    )
                    .await?;
                    state.commit(tx).await?;
                }
                Ok(service_id)
            })
        })
        .await
    }

    pub(crate) async fn remember_provider(&self, route: PairingRoute) -> Result<()> {
        self.execute(move |state| {
            Box::pin(async move {
                let mut tx = state.pool.begin().await?;
                remember_contact(&mut tx, route).await?;
                state.commit(tx).await
            })
        })
        .await
    }

    pub async fn close_share_link(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let result = sqlx::query("UPDATE share_links SET closed=1 WHERE id=?")
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
                if result.rows_affected() == 0 {
                    return Err(CoreError::not_found());
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn end_share_link(&self, id: &str) -> Result<()> {
        self.withdraw_link_grants(id, None).await
    }

    pub async fn revoke_share_claim(&self, id: &str, peer: &str) -> Result<()> {
        self.withdraw_link_grants(id, Some(peer.to_owned())).await
    }

    async fn withdraw_link_grants(&self, id: &str, peer: Option<String>) -> Result<()> {
        let id = id.to_owned();
        let node = self.clone();
        self.execute_and_drain(move |state| {
            Box::pin(async move {
                let mut tx = state.pool.begin().await?;
                let exists = match &peer {
                    Some(peer) => sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM share_claims WHERE link_id=? AND peer_id=?)",
                    )
                    .bind(&id)
                    .bind(peer)
                    .fetch_one(&mut *tx)
                    .await?,
                    None => {
                        sqlx::query("UPDATE share_links SET ended=1 WHERE id=?")
                            .bind(&id)
                            .execute(&mut *tx)
                            .await?
                            .rows_affected()
                            > 0
                    }
                };
                if !exists {
                    return Err(CoreError::not_found());
                }
                let withdrawn = withdraw_claims(&mut tx, &id, peer.as_deref()).await?;
                state.commit(tx).await?;
                Ok(((), state.stop_grants(&node, withdrawn)))
            })
        })
        .await
    }
}

async fn withdraw_claims(
    sql: &mut SqliteConnection,
    id: &str,
    peer: Option<&str>,
) -> Result<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "UPDATE grants SET enabled=0, grant_generation=grant_generation+1, path_pin=NULL
         WHERE share_link_id=?1 AND (?2 IS NULL OR peer_id=?2) AND enabled=1
         RETURNING peer_id, service_id",
    )
    .bind(id)
    .bind(peer)
    .fetch_all(sql)
    .await?)
}

// A guest is an addressable contact for the normal service transport. A full
// pairing, including its name override and identity, always takes precedence.
async fn remember_contact(tx: &mut SqliteConnection, route: PairingRoute) -> Result<String> {
    let binding = sqlx::query_scalar(
        "INSERT INTO devices(peer_id,name,pairing_id,paired_at,mutual,guest) VALUES(?,?,?,?,1,1)
         ON CONFLICT(peer_id) DO UPDATE SET name=excluded.name WHERE devices.mutual=1
         RETURNING pairing_id",
    )
    .bind(route.address.id.to_string())
    .bind(&route.peer_name)
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(now_ms())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| CoreError::new("PAIRING_PENDING", "Finish pairing first"))?;
    route.remember(tx).await?;
    Ok(binding)
}

struct LinkAccess {
    service: SqliteRow,
    authorized: bool,
    expires_at: Option<i64>,
}

impl State {
    async fn share_access(&self, peer: &str, id: &str, token: &str) -> Result<LinkAccess> {
        let row = sqlx::query(
            "SELECT s.*, l.claim_until, l.closed, l.ended, l.max_devices, l.expires_at,
                    (SELECT count(*) FROM share_claims WHERE link_id=l.id) AS taken,
                    EXISTS(SELECT 1 FROM share_claims WHERE link_id=l.id AND peer_id=?1) AS claimed,
                    g.enabled AS authorized, g.expires_at AS current_expiry
             FROM share_links l JOIN services s ON s.id=l.service_id
             LEFT JOIN grant_status g ON g.service_id=s.id AND g.peer_id=?1 AND g.target_generation=s.target_generation
             WHERE l.id=?2 AND l.token_hash=?3"
        ).bind(peer).bind(id).bind(blake3::hash(token.as_bytes()).to_hex().to_string())
            .fetch_optional(&self.pool).await?.ok_or_else(invalid)?;
        let terms = LinkTerms::from_row(&row)?;
        let authorized = row
            .try_get::<Option<bool>, _>("authorized")?
            .unwrap_or(false);
        terms
            .status(now_ms(), row.try_get("taken")?)
            .check(authorized, row.try_get("claimed")?)?;
        if !row.try_get::<bool, _>("enabled")? {
            return Err(CoreError::provider_disabled());
        }
        Ok(LinkAccess {
            expires_at: if authorized {
                row.try_get("current_expiry")?
            } else {
                terms.expires_at
            },
            service: row,
            authorized,
        })
    }
}

impl State {
    pub(super) fn note_share_expiry(&mut self, deadline: Option<i64>) {
        if let Some(at) = deadline {
            self.share_deadline = Some(self.share_deadline.map_or(at, |next| next.min(at)));
        }
    }

    pub(super) async fn load_share_deadline(&mut self) -> Result<()> {
        self.share_deadline = sqlx::query_scalar(
            "SELECT min(expires_at) FROM (SELECT expires_at FROM share_links WHERE ended=0
             UNION ALL SELECT expires_at FROM remote_services)",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(())
    }

    /// The command queue owns the deadline even when forwarding is stopped.
    pub(super) async fn expire_shares(&mut self, node: &Node, now: i64) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let expired: Vec<String> = sqlx::query_scalar(
            "UPDATE share_links SET ended=1 WHERE ended=0 AND expires_at<=? RETURNING id",
        )
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
        let mut withdrawn = Vec::new();
        for id in expired {
            withdrawn.extend(withdraw_claims(&mut tx, &id, None).await?);
        }
        let retired: Vec<String> = sqlx::query_scalar(
            "DELETE FROM entries WHERE (peer_id,service_id) IN
             (SELECT peer_id,id FROM remote_services WHERE expires_at<=?) RETURNING id",
        )
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM remote_services WHERE expires_at<=?")
            .bind(now)
            .execute(&mut *tx)
            .await?;
        self.commit(tx).await?;

        let mut tasks = self.stop_grants(node, withdrawn);
        if !retired.is_empty() {
            tasks.extend(retired.iter().flat_map(|id| self.stop_entry(id)));
            node.entries_changed();
        }
        if !tasks.is_empty() {
            tokio::spawn(drain(tasks));
        }
        self.load_share_deadline().await
    }
}
