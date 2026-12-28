//! Immutable package revisions, explicit service adoption and per-peer client approvals.
use super::Node;
use crate::{
    AdapterPackage, CoreError, InstalledAdapter, OpenPermit, Protocol, RemoteAdapter, Result,
    adapter::{
        self, SUNSHINE, SUNSHINE_DIGEST,
        discovery::{self, ServiceInstance},
    },
};
use sqlx::{SqlitePool, types::Json};
use std::collections::HashMap;

impl OpenPermit {
    pub(crate) async fn verify_target(&self, protocol: Protocol) -> Result<()> {
        if self.protocol != protocol {
            return Err(CoreError::new(
                "ENDPOINT_CHANGED",
                "Channel protocol changed. Refresh the service",
            ));
        }
        if let Some(program) = &self.program
            && !super::programs::program_has_target(program, self.target).await?
        {
            return Err(CoreError::new(
                "TARGET_UNAVAILABLE",
                "Waiting for the program to listen",
            ));
        }
        if let Some(binding) = &self.adapter
            && binding.is_sunshine()
        {
            return discovery::verify_sunshine(
                binding.base_port,
                self.target,
                protocol == Protocol::Udp,
            )
            .await;
        }
        Ok(())
    }
}

pub(crate) async fn package(pool: &SqlitePool, digest: &str) -> Result<AdapterPackage> {
    if digest == *SUNSHINE_DIGEST {
        return Ok(SUNSHINE.clone());
    }
    sqlx::query_scalar::<_, Json<AdapterPackage>>(
        "SELECT package FROM adapter_packages WHERE digest=?",
    )
    .bind(digest)
    .fetch_optional(pool)
    .await?
    .map(|value| value.0)
    .ok_or_else(|| {
        CoreError::new(
            "ADAPTER_MISSING",
            "Install the selected adapter version first",
        )
    })
}

async fn references(pool: &SqlitePool) -> Result<HashMap<String, Vec<String>>> {
    let mut uses = HashMap::<String, Vec<String>>::new();
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT json_extract(adapter,'$.digest'), name FROM services WHERE adapter IS NOT NULL ORDER BY name"
    ).fetch_all(pool).await?;
    for (digest, name) in rows {
        uses.entry(digest).or_default().push(name);
    }
    Ok(uses)
}

impl Node {
    pub async fn adapters(&self) -> Result<Vec<InstalledAdapter>> {
        self.execute(|state| {
            Box::pin(async move {
                let mut uses = references(&state.pool).await?;
                let packages = sqlx::query_as::<_, (String, Json<AdapterPackage>)>(
                    "SELECT digest, package FROM adapter_packages ORDER BY rowid DESC",
                )
                .fetch_all(&state.pool)
                .await?;
                Ok(std::iter::once((&*SUNSHINE_DIGEST, &*SUNSHINE))
                    .chain(
                        packages
                            .iter()
                            .map(|(digest, package)| (digest, &package.0)),
                    )
                    .map(|(digest, package)| {
                        package.summary(digest.clone(), uses.remove(digest).unwrap_or_default())
                    })
                    .collect())
            })
        })
        .await
    }

    pub async fn adapter(&self, digest: String) -> Result<AdapterPackage> {
        self.execute(move |state| Box::pin(async move { package(&state.pool, &digest).await }))
            .await
    }

    pub async fn install_adapter(&self, package: AdapterPackage) -> Result<InstalledAdapter> {
        let package = tokio::task::spawn_blocking(move || {
            package.validate()?;
            Ok::<_, CoreError>(package)
        })
        .await
        .map_err(|_| CoreError::internal())??;
        self.execute(move |state| {
            Box::pin(async move {
                let digest = package.digest();
                if package.id != SUNSHINE.id {
                    sqlx::query(
                        "INSERT OR IGNORE INTO adapter_packages(digest,package) VALUES(?,?)",
                    )
                    .bind(&digest)
                    .bind(Json(&package))
                    .execute(&state.pool)
                    .await?;
                }
                let services = references(&state.pool)
                    .await?
                    .remove(&digest)
                    .unwrap_or_default();
                Ok(package.summary(digest, services))
            })
        })
        .await
    }

    pub async fn remove_adapter(&self, digest: String) -> Result<()> {
        self.execute(move |state| {
            Box::pin(async move {
                if digest == *SUNSHINE_DIGEST {
                    return Err(CoreError::invalid("Built-in templates cannot be removed"));
                }
                if let Some(names) = references(&state.pool).await?.get(&digest) {
                    return Err(CoreError::new(
                        "ADAPTER_IN_USE",
                        format!("Services using this version: {}", names.join(", ")),
                    ));
                }
                if sqlx::query("DELETE FROM adapter_packages WHERE digest=?")
                    .bind(digest)
                    .execute(&state.pool)
                    .await?
                    .rows_affected()
                    == 0
                {
                    return Err(CoreError::not_found());
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn adapter_instances(&self, digest: String) -> Result<Vec<ServiceInstance>> {
        let package = self.adapter(digest).await?;
        let kind = package
            .discovery
            .ok_or_else(|| CoreError::invalid("This template does not support discovery"))?;
        discovery::browse(&kind).await
    }

    pub(crate) async fn client_policy(
        &self,
        entry: &crate::Entry,
    ) -> Result<(Option<String>, Option<(String, String)>)> {
        let entry = entry.clone();
        self.execute(move |state| {
            Box::pin(async move {
                let service = state
                    .cached_service(&entry.peer_id, &entry.service_id)
                    .await?
                    .ok_or_else(CoreError::not_found)?;
                let Some(adapter) = service.adapter else {
                    return Ok((None, None));
                };
                let script = if adapter.client_digest.is_some() {
                    let source = approved_source(&state.pool, &entry.peer_id, &adapter)
                        .await?
                        .ok_or_else(|| {
                            CoreError::new("ADAPTER_APPROVAL_REQUIRED", "Approve the client script")
                        })?;
                    let channel = service
                        .endpoints
                        .into_iter()
                        .find(|e| e.id == entry.endpoint_id)
                        .and_then(|e| e.channel)
                        .ok_or_else(CoreError::not_found)?;
                    Some((source, channel))
                } else {
                    None
                };
                Ok((Some(adapter.digest), script))
            })
        })
        .await
    }

    pub(crate) async fn share_client_script(
        &self,
        peer: &str,
        service: &str,
        digest: &str,
    ) -> Result<String> {
        let (peer, service, digest) = (peer.to_owned(), service.to_owned(), digest.to_owned());
        self.execute(move |state| {
            Box::pin(async move {
                let (row, _) =
                    super::grants::authorized_service(&state.pool, &peer, &service).await?;
                let binding = super::services::binding(&row)?
                    .filter(|b| b.digest == digest)
                    .ok_or_else(CoreError::not_found)?;
                package(&state.pool, &binding.digest)
                    .await?
                    .client_script
                    .ok_or_else(CoreError::not_found)
            })
        })
        .await
    }

    /// The exact source shown to the local administrator is the source approved.
    pub async fn approve_client_script(
        &self,
        peer: String,
        service: String,
        digest: String,
        source: String,
    ) -> Result<()> {
        if source.len() > adapter::MAX_SCRIPT {
            return Err(CoreError::invalid("Adapter script too large"));
        }
        let script = adapter::digest(source.as_bytes());
        let revision = (peer.clone(), service, digest.clone(), script.clone());
        self.execute(move |state| {
            Box::pin(async move {
                let (peer, service, digest, script) = revision;
                let remote = remote_adapter(&state.pool, &peer, &service).await?;
                if remote.is_some_and(|a| {
                    a.digest == digest && a.client_digest.as_ref() == Some(&script)
                }) {
                    Ok(())
                } else {
                    Err(CoreError::new(
                        "SERVICE_RULE_CHANGED",
                        "The service adapter changed. Review it again",
                    ))
                }
            })
        })
        .await?;
        let source = tokio::task::spawn_blocking(move || {
            adapter::validate_script(&source)?;
            Ok::<_, CoreError>(source)
        })
        .await
        .map_err(|_| CoreError::internal())??;
        self.execute(move |state| Box::pin(async move {
            let mut tx = state.pool.begin().await?;
            let changed = sqlx::query("UPDATE remote_services SET adapter=json_set(adapter,'$.approved',json('true'))
                WHERE peer_id=? AND json_extract(adapter,'$.digest')=? AND json_extract(adapter,'$.client_digest')=?")
                .bind(&peer).bind(&digest).bind(script).execute(&mut *tx).await?;
            if changed.rows_affected() == 0 {
                return Err(CoreError::new("SERVICE_RULE_CHANGED", "The service adapter changed. Review it again"));
            }
            sqlx::query("INSERT OR REPLACE INTO client_approvals(peer_id,digest,source) VALUES(?,?,?)")
                .bind(peer).bind(digest).bind(source).execute(&mut *tx).await?;
            state.commit(tx).await
        })).await?;
        self.entries_changed();
        Ok(())
    }
}

pub(super) async fn remote_adapter(
    pool: &SqlitePool,
    peer: &str,
    service: &str,
) -> Result<Option<RemoteAdapter>> {
    Ok(sqlx::query_scalar::<_, Option<Json<RemoteAdapter>>>(
        "SELECT adapter FROM remote_services WHERE peer_id=? AND id=?",
    )
    .bind(peer)
    .bind(service)
    .fetch_optional(pool)
    .await?
    .flatten()
    .map(|v| v.0))
}

pub(super) async fn approved_source(
    pool: &SqlitePool,
    peer: &str,
    remote: &RemoteAdapter,
) -> Result<Option<String>> {
    let Some(expected) = &remote.client_digest else {
        return Ok(None);
    };
    let source = sqlx::query_scalar::<_, String>(
        "SELECT source FROM client_approvals WHERE peer_id=? AND digest=?",
    )
    .bind(peer)
    .bind(&remote.digest)
    .fetch_optional(pool)
    .await?;
    Ok(source.filter(|s| adapter::digest(s.as_bytes()) == *expected))
}
