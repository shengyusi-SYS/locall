//! Service authorization. Selection checks, changes and stream admission all
//! refer to the same pairing, service target and grant generation.
use super::{
    Node,
    pairing::require_pair,
    runtime::{State, StoppingTasks, drain},
    services::binding,
};
use crate::{AdapterBinding, CoreError, Protocol, Result, model::*};
use sqlx::{Row, SqlitePool};
use std::{collections::HashMap, net::SocketAddr};

fn stale() -> CoreError {
    CoreError::new(
        "GRANT_STALE",
        "The target or pairing changed. Confirm sharing again",
    )
}

impl State {
    /// Retire only the affected provider sessions after the database commit.
    pub(super) fn stop_grants(
        &mut self,
        node: &Node,
        withdrawn: impl IntoIterator<Item = (String, String)>,
    ) -> StoppingTasks {
        let mut tasks = Vec::new();
        for (peer, service) in withdrawn {
            tasks.extend(self.collect_flows(Some(&peer), Some(&service), None));
            if let Some(runtime) = &self.transport {
                runtime.close_provided_service(&service, Some(&peer));
                runtime.announce_change(node.clone(), Some(peer));
            }
        }
        tasks
    }

    /// Check after any network wait, in the same node operation that issues access.
    pub(super) async fn share_target(
        &self,
        id: &str,
        expected: Option<i64>,
    ) -> Result<(String, i64)> {
        let target = sqlx::query_as::<_, (String, i64)>(
            "SELECT name, target_generation FROM services WHERE id=?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(CoreError::not_found)?;
        if expected.is_some_and(|generation| generation != target.1) {
            return Err(stale());
        }
        Ok(target)
    }
}

pub(super) async fn service_users(
    pool: &SqlitePool,
    service_id: Option<&str>,
) -> Result<HashMap<String, Vec<ServiceUser>>> {
    let mut users: HashMap<String, Vec<ServiceUser>> = HashMap::new();
    let rows = sqlx::query_as::<_, (String, String, String)>(
        "SELECT g.service_id, g.peer_id, COALESCE(d.alias, d.name)
         FROM grant_status g
         JOIN devices d ON d.peer_id=g.peer_id AND d.pairing_id=g.pairing_id
         JOIN services s ON s.id=g.service_id AND s.target_generation=g.target_generation
         WHERE d.mutual=1 AND g.enabled=1 AND (?1 IS NULL OR g.service_id=?1)
         ORDER BY COALESCE(d.alias, d.name), g.peer_id",
    )
    .bind(service_id)
    .fetch_all(pool)
    .await?;
    for (service, peer_id, name) in rows {
        users
            .entry(service)
            .or_default()
            .push(ServiceUser { peer_id, name });
    }
    Ok(users)
}

impl Node {
    pub async fn grants(&self, service_id: &str) -> Result<Vec<Grant>> {
        let service_id = service_id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                sqlx::query("SELECT * FROM grant_status WHERE service_id=? ORDER BY peer_id")
                    .bind(service_id)
                    .fetch_all(&state.pool)
                    .await?
                    .iter()
                    .map(grant_row)
                    .collect()
            })
        })
        .await
    }
    /// Grant access to the selected target and pairing, or revoke with None.
    pub async fn set_grant(
        &self,
        service_id: &str,
        peer_id: &str,
        request: Option<GrantRequest>,
    ) -> Result<Grant> {
        let (service_id, peer_id) = (service_id.to_owned(), peer_id.to_owned());
        let node = self.clone();
        let (grant, tasks) = self
            .execute(move |state| {
                Box::pin(async move {
                    let (pairing_id, guest): (String, bool) = sqlx::query_as(
                        "SELECT pairing_id,guest FROM devices WHERE peer_id=? AND mutual=1",
                    )
                    .bind(&peer_id)
                    .fetch_optional(&state.pool)
                    .await?
                    .ok_or_else(|| {
                        CoreError::new("PAIR_REQUIRED", "Confirm pairing on both devices first")
                    })?;
                    let (_, generation) = state
                        .share_target(&service_id, request.as_ref().map(|r| r.target_generation))
                        .await?;
                    let change = match request {
                        None => GrantChange::Revoke,
                        Some(selected) if selected.pairing_id != pairing_id => return Err(stale()),
                        Some(_) if guest => {
                            return Err(CoreError::new(
                                "PAIR_REQUIRED",
                                "Pair this device or send a share link",
                            ));
                        }
                        Some(_) => GrantChange::Direct,
                    };
                    let mut tx = state.pool.begin().await?;
                    let (grant, changed) = write_grant(
                        &mut tx,
                        &peer_id,
                        &service_id,
                        &pairing_id,
                        generation,
                        change,
                    )
                    .await?;

                    state.commit(tx).await?;
                    let tasks = if changed {
                        state.stop_grants(&node, [(peer_id, service_id)])
                    } else {
                        vec![]
                    };
                    Ok((grant, tasks))
                })
            })
            .await?;
        drain(tasks).await;
        Ok(grant)
    }
}

pub(super) enum GrantChange<'a> {
    Direct,
    Claim(&'a str),
    Revoke,
}

/// Link claims and direct grants share a single generation for stream admission.
pub(super) async fn write_grant(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    peer: &str,
    service: &str,
    pairing: &str,
    target_generation: i64,
    change: GrantChange<'_>,
) -> Result<(Grant, bool)> {
    let (enabled, link_id) = match change {
        GrantChange::Direct => (true, None),
        GrantChange::Claim(link) => (true, Some(link)),
        GrantChange::Revoke => (false, None),
    };
    let existing = sqlx::query("SELECT * FROM grant_status WHERE peer_id=? AND service_id=?")
        .bind(peer)
        .bind(service)
        .fetch_optional(&mut **tx)
        .await?
        .as_ref()
        .map(grant_row)
        .transpose()?;
    let changed = existing.as_ref().is_none_or(|old| {
        old.enabled != enabled
            || (enabled && old.share_link_id.as_deref() != link_id)
            || old.pairing_id != pairing
            || old.target_generation != target_generation
    });
    if !changed {
        return Ok((existing.unwrap(), false));
    }
    sqlx::query(
        "INSERT INTO grants(peer_id,service_id,pairing_id,target_generation,enabled,path_strategy,share_link_id)
         VALUES(?,?,?,?,?,?,?)
         ON CONFLICT(peer_id,service_id) DO UPDATE SET
            pairing_id=excluded.pairing_id,target_generation=excluded.target_generation,
            grant_generation=grants.grant_generation+1,enabled=excluded.enabled,share_link_id=excluded.share_link_id,
            path_pin=NULL,path_strategy=excluded.path_strategy",
    )
    .bind(peer)
    .bind(service)
    .bind(pairing)
    .bind(target_generation)
    .bind(enabled)
    .bind(PathStrategy::default())
    .bind(link_id)
    .execute(&mut **tx)
    .await?;
    let row = sqlx::query("SELECT * FROM grant_status WHERE peer_id=? AND service_id=?")
        .bind(peer)
        .bind(service)
        .fetch_one(&mut **tx)
        .await?;
    Ok((grant_row(&row)?, true))
}

fn grant_row(row: &sqlx::sqlite::SqliteRow) -> Result<Grant> {
    Ok(Grant {
        peer_id: row.try_get("peer_id")?,
        service_id: row.try_get("service_id")?,
        pairing_id: row.try_get("pairing_id")?,
        target_generation: row.try_get("target_generation")?,
        grant_generation: row.try_get("grant_generation")?,
        enabled: row.try_get("enabled")?,
        share_link_id: row.try_get("share_link_id")?,
        expires_at: row.try_get("expires_at")?,
    })
}
pub(super) async fn authorized_service(
    pool: &SqlitePool,
    peer: &str,
    service: &str,
) -> Result<(sqlx::sqlite::SqliteRow, Grant)> {
    let pairing = require_pair(pool, peer).await?;
    let row = sqlx::query(
        "SELECT s.target_generation AS current_generation, s.link_mode, s.parallel, s.program, s.adapter, g.*
         FROM services s LEFT JOIN grant_status g ON g.service_id=s.id AND g.peer_id=?
         WHERE s.id=?",
    )
    .bind(peer)
    .bind(service)
    .fetch_optional(pool)
    .await?
    .ok_or_else(CoreError::not_found)?;
    if row.try_get::<Option<&str>, _>("peer_id")?.is_none() {
        return Err(CoreError::new(
            "GRANT_REQUIRED",
            "The provider has not shared this service with you",
        ));
    }
    let generation: i64 = row.try_get("current_generation")?;
    let grant = grant_row(&row)?;
    if !grant.enabled {
        return Err(CoreError::new(
            "GRANT_REQUIRED",
            "Access to this service was revoked",
        ));
    }
    if grant.pairing_id != pairing || grant.target_generation != generation {
        return Err(CoreError::new(
            "GRANT_STALE",
            "The target or pairing changed. Grant access again",
        ));
    }
    Ok((row, grant))
}

pub(super) async fn authorized_service_link(
    pool: &SqlitePool,
    peer: &str,
    service: &str,
) -> Result<(ServiceLink, PathPreference)> {
    let (row, _) = authorized_service(pool, peer, service).await?;
    let pin: Option<sqlx::types::Json<PathTarget>> = row.try_get("path_pin")?;
    Ok((
        ServiceLink {
            mode: row.try_get("link_mode")?,
            parallel: row.try_get("parallel")?,
        },
        PathPreference {
            strategy: row.try_get("path_strategy")?,
            pinned: pin.map(|v| v.0),
            ..Default::default()
        },
    ))
}

pub(super) struct Access {
    pub grant: Grant,
    pub target: SocketAddr,
    pub protocol: Protocol,
    pub program: Option<ProgramSelector>,
    pub adapter: Option<AdapterBinding>,
    pub channel: Option<String>,
}

pub(super) async fn check_access(
    pool: &SqlitePool,
    peer: &str,
    service: &str,
    endpoint: &str,
) -> Result<Access> {
    let (row, grant) = authorized_service(pool, peer, service).await?;
    let target = sqlx::query(
        "SELECT target,state,protocol,channel FROM service_endpoints WHERE id=? AND service_id=?",
    )
    .bind(endpoint)
    .bind(service)
    .fetch_optional(pool)
    .await?
    .ok_or_else(CoreError::not_found)?;
    match target.try_get::<&str, _>("state")? {
        "ready" => {}
        "needs_mapping" => {
            return Err(CoreError::new(
                "TARGET_MAPPING_REQUIRED",
                "Waiting for the provider to confirm ports",
            ));
        }
        _ => {
            return Err(CoreError::new(
                "TARGET_UNAVAILABLE",
                "Waiting for the program to listen",
            ));
        }
    }
    let program = row
        .try_get::<Option<sqlx::types::Json<ProgramSelector>>, _>("program")?
        .map(|value| value.0);
    Ok(Access {
        grant,
        target: loopback_address(target.try_get("target")?)?,
        protocol: target.try_get("protocol")?,
        program,
        adapter: binding(&row)?,
        channel: target.try_get("channel")?,
    })
}

#[cfg(test)]
#[sqlx::test]
async fn grant_strategy_follows_the_authorization_lifetime(pool: SqlitePool) -> Result<()> {
    let mut tx = pool.begin().await?;
    let strategy = || sqlx::query_scalar::<_, PathStrategy>("SELECT path_strategy FROM grants");
    write_grant(&mut tx, "peer", "service", "pair", 1, GrantChange::Direct).await?;
    assert_eq!(strategy().fetch_one(&mut *tx).await?, PathStrategy::Latency);

    // Repeating a grant must keep the user's selection, including the old default.
    sqlx::query("UPDATE grants SET path_strategy='direct'")
        .execute(&mut *tx)
        .await?;
    write_grant(&mut tx, "peer", "service", "pair", 1, GrantChange::Direct).await?;
    assert_eq!(strategy().fetch_one(&mut *tx).await?, PathStrategy::Direct);

    write_grant(&mut tx, "peer", "service", "pair", 1, GrantChange::Revoke).await?;
    write_grant(&mut tx, "peer", "service", "pair", 1, GrantChange::Direct).await?;
    assert_eq!(strategy().fetch_one(&mut *tx).await?, PathStrategy::Latency);
    Ok(())
}
