//! Local service directory and connection labels. A refresh replaces one peer's snapshot.
use super::{
    Node,
    pairing::require_pair,
    runtime::{State, StoppingTasks, drain},
};
use crate::{CoreError, Protocol, Result, model::*};
use futures_util::{StreamExt, stream};
use sqlx::Row;
use std::collections::HashMap;

impl Node {
    /// Browsing all services is local. A selected device may synchronize
    /// when due. Only an explicit refresh requires a running transport.
    pub async fn remote_directory(
        &self,
        peer: Option<&str>,
        refresh: bool,
    ) -> Result<Vec<RemoteService>> {
        let peers = match (peer, refresh) {
            (None, false) => return self.remote_services().await,
            (Some(id), _) => {
                self.require_paired_peer(id).await?;
                vec![id.to_owned()]
            }
            (None, true) => self.directory_providers().await?,
        };
        let runtime = match self.transport().await {
            Ok(runtime) => runtime,
            Err(error) if !refresh && error.code == "CORE_STOPPED" => {
                return self.cached_services(peer).await;
            }
            Err(error) => return Err(error),
        };
        let requests = stream::iter(peers)
            .map(|id| {
                let runtime = &runtime;
                async move { runtime.refresh_peer_services(self, &id, refresh).await }
            })
            .buffer_unordered(8);
        tokio::pin!(requests);
        // Browsing and bulk refresh keep other devices usable. An explicit
        // request for one peer must report whether that peer actually replied.
        while let Some(result) = requests.next().await {
            if let Err(error) = result
                && (error.code == "STORAGE_FAILURE" || (refresh && peer.is_some()))
            {
                return Err(error);
            }
        }
        self.cached_services(peer).await
    }

    // A guest who only received one of our links has no directory to fetch.
    async fn directory_providers(&self) -> Result<Vec<String>> {
        self.execute(|state| {
            Box::pin(async move {
                Ok(sqlx::query_scalar(
                    "SELECT peer_id FROM devices d WHERE mutual=1 AND (guest=0 OR EXISTS
                     (SELECT 1 FROM remote_services r WHERE r.peer_id=d.peer_id))",
                )
                .fetch_all(&state.pool)
                .await?)
            })
        })
        .await
    }

    /// Resolve display names after releasing the connection lock. Local services have no remote provider.
    pub async fn service_paths(&self) -> Result<Vec<ServicePaths>> {
        let mut rows = self.transport().await?.active_paths();
        if rows.is_empty() {
            return Ok(rows);
        }
        let peers: HashMap<_, _> = self
            .device_labels()
            .await?
            .into_iter()
            .map(|device| (device.peer_id, device.name))
            .collect();
        let names = self
            .execute(|state| {
                Box::pin(async move {
                    Ok(sqlx::query_as::<_, (Option<String>, String, String)>(
                        "SELECT NULL, id, name FROM services
                         UNION ALL
                         SELECT r.peer_id, r.id, r.name FROM remote_services r
                         JOIN devices d ON d.peer_id=r.peer_id WHERE d.mutual=1",
                    )
                    .fetch_all(&state.pool)
                    .await?)
                })
            })
            .await?;
        let services: HashMap<_, _> = names
            .iter()
            .map(|(peer, id, name)| ((peer.as_deref(), id.as_str()), name))
            .collect();
        for row in &mut rows {
            row.peer_name = peers.get(&row.peer_id).cloned();
            let provider =
                (row.direction == ServiceDirection::Outgoing).then_some(row.peer_id.as_str());
            row.service_name = services
                .get(&(provider, row.service_id.as_str()))
                .map(|&name| name.clone());
        }
        rows.sort_by(|a, b| {
            (&a.peer_name, &a.service_name, &a.service_id).cmp(&(
                &b.peer_name,
                &b.service_name,
                &b.service_id,
            ))
        });
        Ok(rows)
    }

    pub async fn remote_services(&self) -> Result<Vec<RemoteService>> {
        self.cached_services(None).await
    }

    async fn cached_services(&self, peer: Option<&str>) -> Result<Vec<RemoteService>> {
        let peer = peer.map(str::to_owned);
        let mut services: Vec<RemoteService> = self
            .execute(move |state| {
                Box::pin(async move {
                    sqlx::query(
                        "SELECT r.* FROM remote_services r JOIN devices d ON r.peer_id=d.peer_id
                 WHERE d.mutual=1 AND (?1 IS NULL OR r.peer_id=?1) ORDER BY r.peer_id,r.name",
                    )
                    .bind(peer)
                    .fetch_all(&state.pool)
                    .await?
                    .iter()
                    .map(remote_row)
                    .collect()
                })
            })
            .await?;
        let available = self.service_availability().await;
        for service in &mut services {
            service.available = available.includes(service);
        }
        Ok(services)
    }
    pub async fn set_remote_services(
        &self,
        peer: &str,
        services: Vec<RemoteService>,
    ) -> Result<()> {
        let peer = peer.to_owned();
        let changed = self
            .execute(move |state| {
                Box::pin(async move { state.replace_directory(&peer, services).await })
            })
            .await?;
        if let Some(tasks) = changed {
            drain(tasks).await;
            self.entries_changed();
        }
        Ok(())
    }
}

pub(super) fn remote_row(row: &sqlx::sqlite::SqliteRow) -> Result<RemoteService> {
    Ok(RemoteService {
        adapter: row
            .try_get::<Option<sqlx::types::Json<crate::RemoteAdapter>>, _>("adapter")?
            .map(|v| v.0),
        link_mode: row.try_get("link_mode")?,
        parallel: row.try_get("parallel")?,
        peer_id: row.try_get("peer_id")?,
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        endpoints: row
            .try_get::<sqlx::types::Json<Vec<RemoteEndpoint>>, _>("endpoints")?
            .0,
        target_generation: row.try_get("target_generation")?,
        available: row.try_get("available")?,
        expires_at: row.try_get("expires_at")?,
    })
}

impl State {
    pub(super) async fn cached_service(&self, peer: &str, service: &str) -> Result<RemoteService> {
        let row = sqlx::query("SELECT * FROM remote_services WHERE peer_id=? AND id=?")
            .bind(peer)
            .bind(service)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(CoreError::not_found)?;
        remote_row(&row)
    }

    async fn replace_directory(
        &mut self,
        peer: &str,
        services: Vec<RemoteService>,
    ) -> Result<Option<StoppingTasks>> {
        require_pair(&self.pool, peer).await?;
        let mut current = HashMap::new();
        for mut service in services {
            service.peer_id = peer.to_owned();
            if let Some(adapter) = &mut service.adapter {
                adapter.approved = adapter.client_digest.is_none()
                    || super::adapters::approved_source(&self.pool, peer, adapter)
                        .await?
                        .is_some();
            }
            current.insert(service.id.clone(), service);
        }
        let previous = sqlx::query("SELECT * FROM remote_services WHERE peer_id=?")
            .bind(peer)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|row| {
                let service = remote_row(row)?;
                Ok((service.id.clone(), service))
            })
            .collect::<Result<HashMap<_, _>>>()?;
        if previous == current {
            return Ok(None);
        }
        let mut removed = Vec::new();
        let mut tx = self.pool.begin().await?;
        for old in previous.values() {
            let next = current.get(&old.id);
            if next == Some(old) {
                continue;
            }
            if next.is_none() {
                sqlx::query("DELETE FROM remote_services WHERE peer_id=? AND id=?")
                    .bind(peer)
                    .bind(&old.id)
                    .execute(&mut *tx)
                    .await?;
            }
            if next.is_none_or(|s| s.target_generation != old.target_generation) {
                removed.extend(
                    sqlx::query_scalar::<_, String>(
                        "DELETE FROM entries WHERE peer_id=? AND service_id=? RETURNING id",
                    )
                    .bind(peer)
                    .bind(&old.id)
                    .fetch_all(&mut *tx)
                    .await?,
                );
            } else if let Some(next) = next
                && next.adapter.is_none()
            {
                for endpoint in &old.endpoints {
                    if !next.endpoints.iter().any(|e| e.id == endpoint.id) {
                        removed.extend(sqlx::query_scalar::<_, String>(
                            "DELETE FROM entries WHERE peer_id=? AND service_id=? AND endpoint_id=? RETURNING id",
                        ).bind(peer).bind(&old.id).bind(&endpoint.id).fetch_all(&mut *tx).await?);
                    }
                }
            }
        }
        for service in current.values().filter(|s| previous.get(&s.id) != Some(*s)) {
            sqlx::query("INSERT OR REPLACE INTO remote_services(peer_id,id,name,endpoints,target_generation,available,link_mode,parallel,adapter,expires_at)
                VALUES(?,?,?,?,?,?,?,?,?,?)")
                .bind(peer).bind(&service.id).bind(&service.name).bind(sqlx::types::Json(&service.endpoints))
                .bind(service.target_generation).bind(service.available).bind(service.link_mode).bind(service.parallel)
                .bind(service.adapter.as_ref().map(sqlx::types::Json)).bind(service.expires_at).execute(&mut *tx).await?;
        }
        self.commit(tx).await?;
        self.note_share_expiry(current.values().filter_map(|s| s.expires_at).min());
        let mut tasks: StoppingTasks = removed.iter().flat_map(|id| self.stop_entry(id)).collect();
        // Retain the saved group until its replacement is ready. Session state, unlike
        // the listening socket, belongs to one particular UDP target and policy.
        for entry in self
            .entries()
            .await?
            .into_iter()
            .filter(|e| e.peer_id == peer && e.enabled)
        {
            let Some(old) = previous.get(&entry.service_id) else {
                continue;
            };
            let Some(next) = current.get(&entry.service_id) else {
                continue;
            };
            let target = next.endpoints.iter().find(|ep| ep.id == entry.endpoint_id);
            let original = old.endpoints.iter().find(|ep| ep.id == entry.endpoint_id);
            if target.is_none() {
                tasks.extend(self.stop_entry(&entry.id));
                continue;
            }
            if entry.protocol == Protocol::Udp
                && (old.adapter != next.adapter
                    || original.map(|e| e.port) != target.map(|e| e.port))
            {
                tasks.extend(self.collect_flows(None, None, Some(&entry.id)));
            }
            if next.adapter.is_some()
                && (old.adapter != next.adapter || old.name != next.name)
                && let Some(listener) = self.listeners.get_mut(&entry.id)
            {
                listener.withdraw();
            }
        }
        Ok(Some(tasks))
    }
}
