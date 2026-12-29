//! Define local services and publish their targets to authorized devices.

use super::{
    Node, grants::service_users, pairing::require_pair, rules::ProgramWeb, runtime::FlowScope,
    valid_name,
};
use crate::{AdapterBinding, CoreError, Result, model::*};
use sqlx::{FromRow, Row, SqlitePool, sqlite::SqliteRow, types::Json};
use std::collections::HashMap;

struct ServiceChange {
    previous: Option<Service>,
    service: Service,
    endpoints_changed: bool,
    replaced: bool,
    affected: Vec<ServiceUser>,
}

async fn prepare_change(
    pool: &SqlitePool,
    id: &str,
    update: UpdateService,
    program_web: Option<ProgramWeb>,
    creating: bool,
) -> Result<ServiceChange> {
    let UpdateService {
        enabled,
        name,
        rule,
        expected_rule_revision,
        expected_revocations,
        link_mode,
        parallel,
    } = update;
    let editing_rule = rule.is_some();
    let previous = if creating {
        None
    } else {
        Some(service_by_id(pool, id).await?)
    };
    let mut service = previous.clone().unwrap_or(Service {
        id: id.to_owned(),
        name: String::new(),
        enabled: true,
        kind: ServiceKind::Port,
        program: None,
        adapter: None,
        endpoints: Vec::new(),
        rule_revision: 1,
        target_generation: 1,
        link_mode: LinkMode::default(),
        parallel: Parallelism::default(),
    });
    if let Some(enabled) = enabled {
        service.enabled = enabled;
    }
    if let Some(name) = name {
        service.name = valid_name(name)?;
    }
    if let Some(link_mode) = link_mode {
        service.link_mode = link_mode;
    }
    if let Some(parallel) = parallel {
        service.parallel = parallel;
    }
    if let Some(rule) = rule {
        if expected_rule_revision.is_some_and(|revision| revision != service.rule_revision) {
            return Err(CoreError::new(
                "SERVICE_RULE_CHANGED",
                "The service target changed. Reopen the editor",
            ));
        }
        service.apply_rule(pool, rule, program_web).await?;
    }
    let replaced = match &previous {
        Some(old) if editing_rule => service.replaces_target(old, pool).await?,
        _ => false,
    };
    if replaced {
        service.target_generation += 1;
    }
    let endpoints_changed = previous
        .as_ref()
        .is_none_or(|old| old.endpoints != service.endpoints);
    if previous
        .as_ref()
        .is_some_and(|old| replaced || endpoints_changed || old.adapter != service.adapter)
    {
        service.rule_revision += 1;
    }
    let affected = if replaced {
        service_users(pool, Some(id))
            .await?
            .remove(id)
            .unwrap_or_default()
    } else {
        vec![]
    };
    if let Some(expected) = expected_revocations
        && expected != affected.iter().map(|user| user.peer_id.clone()).collect()
    {
        return Err(CoreError::new(
            "SERVICE_RULE_CHANGED",
            "Devices with access changed. Confirm sharing again",
        ));
    }
    Ok(ServiceChange {
        previous,
        service,
        endpoints_changed,
        replaced,
        affected,
    })
}

impl Node {
    pub(super) async fn service(&self, id: &str) -> Result<Service> {
        let id = id.to_owned();
        self.execute(move |state| Box::pin(async move { service_by_id(&state.pool, &id).await }))
            .await
    }

    pub async fn services(&self) -> Result<Vec<Service>> {
        self.execute(|state| Box::pin(read_services(&state.pool)))
            .await
    }

    pub async fn provided_services(&self) -> Result<Vec<ProvidedService>> {
        self.execute(|state| {
            Box::pin(async move {
                let mut users = service_users(&state.pool, None).await?;
                Ok(read_services(&state.pool)
                    .await?
                    .into_iter()
                    .map(|service| ProvidedService {
                        shared_with: users.remove(&service.id).unwrap_or_default(),
                        service,
                    })
                    .collect())
            })
        })
        .await
    }

    pub async fn create_service(&self, request: CreateService) -> Result<Service> {
        let id = uuid::Uuid::new_v4().to_string();
        self.save_service(
            id,
            UpdateService {
                name: Some(request.name),
                rule: Some(request.rule),
                link_mode: Some(request.link_mode),
                parallel: Some(request.parallel),
                ..Default::default()
            },
            true,
        )
        .await
    }

    pub async fn preview_service_update(
        &self,
        id: &str,
        update: UpdateService,
    ) -> Result<ServicePreview> {
        let id = id.to_owned();
        let web = ProgramWeb::resolve(update.rule.as_ref()).await?;
        self.execute(move |state| {
            Box::pin(async move {
                let change = prepare_change(&state.pool, &id, update, web, false).await?;
                let removes_endpoints = change.previous.as_ref().is_some_and(|old| {
                    old.endpoints.iter().any(|before| {
                        !change
                            .service
                            .endpoints
                            .iter()
                            .any(|after| before.id == after.id)
                    })
                });
                Ok(ServicePreview {
                    service: change.service,
                    replaces_target: change.replaced,
                    removes_endpoints,
                    affected: change.affected,
                })
            })
        })
        .await
    }

    pub async fn update_service(&self, id: &str, update: UpdateService) -> Result<Service> {
        self.save_service(id.into(), update, false).await
    }

    async fn save_service(
        &self,
        id: String,
        update: UpdateService,
        creating: bool,
    ) -> Result<Service> {
        let editing_rule = update.rule.is_some();
        let web = ProgramWeb::resolve(update.rule.as_ref()).await?;
        let (service, refresh_targets) = self.execute_and_drain(move |state| Box::pin(async move {
            let ServiceChange { previous, service, endpoints_changed, replaced, .. } =
                prepare_change(&state.pool, &id, update, web, creating).await?;
            let mut tx = state.pool.begin().await?;
            sqlx::query("INSERT INTO services(id,name,kind,program,target_generation,link_mode,parallel,rule_revision,adapter,enabled)
                VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET name=excluded.name,kind=excluded.kind,adapter=excluded.adapter,
                enabled=excluded.enabled,
                program=excluded.program,target_generation=excluded.target_generation,
                link_mode=excluded.link_mode,parallel=excluded.parallel,rule_revision=excluded.rule_revision")
                .bind(&id).bind(&service.name).bind(service.kind)
                .bind(service.program.as_ref().map(sqlx::types::Json))
                .bind(service.target_generation).bind(service.link_mode).bind(service.parallel).bind(service.rule_revision)
                .bind(service.adapter.as_ref().map(sqlx::types::Json))
                .bind(service.enabled)
                .execute(&mut *tx).await?;
            if endpoints_changed {
                // Preserve the declared order (the first channel is the primary address)
                // without storing a second channel index. Endpoint IDs stay stable.
                sqlx::query("DELETE FROM service_endpoints WHERE service_id=?")
                    .bind(&id).execute(&mut *tx).await?;
                for endpoint in &service.endpoints {
                    put_endpoint(&mut tx, &id, endpoint).await?;
                }
            }
            let mode_changed = previous.as_ref().is_some_and(|old| old.link_mode != service.link_mode);
            if replaced {
                sqlx::query("UPDATE share_links SET ended=1 WHERE service_id=?")
                    .bind(&id).execute(&mut *tx).await?;
                sqlx::query("UPDATE grants SET enabled=0,path_pin=NULL,path_strategy=?,grant_generation=grant_generation+1 WHERE service_id=?")
                    .bind(PathStrategy::default()).bind(&id).execute(&mut *tx).await?;
            } else if mode_changed {
                sqlx::query("UPDATE grants SET path_pin=NULL WHERE service_id=?")
                    .bind(&id).execute(&mut *tx).await?;
            }
            state.commit(tx).await?;
            let parallel_changed = previous.as_ref().is_some_and(|old| old.parallel != service.parallel);
            let switched = previous.as_ref().is_some_and(|old| old.enabled != service.enabled);
            let tasks = if replaced {
                state.retire_provided_service(&id, None)
            } else if mode_changed || parallel_changed || (switched && !service.enabled) {
                let tasks = state.stop_flows(FlowScope::ProvidedService { service: &id, peer: None });
                if let Some(runtime) = &state.transport {
                    runtime.disconnect_service(&id, None);
                }
                tasks
            } else {
                previous.iter().flat_map(|old| service.retired_endpoints(old))
                    .flat_map(|id| state.stop_flows(FlowScope::ProvidedEndpoint(id))).collect()
            };
            let refresh_targets = service.enabled && (editing_rule || switched) && service.observes_program();
            Ok(((service, refresh_targets), tasks))
        })).await?;
        let service = if refresh_targets {
            if let Err(error) = self.refresh_program_targets().await {
                tracing::debug!(code = %error.code, "program target refresh failed");
            }
            self.service(&service.id).await?
        } else {
            service
        };
        if !creating {
            self.directory_changed(None);
        }
        Ok(service)
    }

    pub async fn delete_service(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.execute_and_drain(move |state| {
            Box::pin(async move {
                let mut transaction = state.pool.begin().await?;
                sqlx::query("DELETE FROM services WHERE id=?")
                    .bind(&id)
                    .execute(&mut *transaction)
                    .await?;
                sqlx::query("DELETE FROM grants WHERE service_id=?")
                    .bind(&id)
                    .execute(&mut *transaction)
                    .await?;
                state.commit(transaction).await?;
                Ok(((), state.retire_provided_service(&id, None)))
            })
        })
        .await?;
        self.directory_changed(None);
        Ok(())
    }

    pub async fn services_for_peer(&self, peer: &str) -> Result<Vec<RemoteService>> {
        let peer = peer.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let (pairing_id, _) = require_pair(&state.pool, &peer).await?;
                let rows = sqlx::query("SELECT s.*,g.expires_at FROM services s JOIN grant_status g ON g.service_id=s.id WHERE g.peer_id=? AND g.pairing_id=? AND g.enabled=1 AND g.target_generation=s.target_generation")
                    .bind(peer)
                    .bind(pairing_id)
                    .fetch_all(&state.pool)
                    .await?;
                let mut services = Vec::with_capacity(rows.len());
                let selected = load_services(&state.pool, &rows).await?;
                for (service, row) in selected.into_iter().zip(rows) {
                    services.push(state.published_service(service, row.try_get("expires_at")?).await?);
                }
                Ok(services)
            })
        })
        .await
    }
}

impl super::runtime::State {
    pub(super) async fn published_service(
        &self,
        service: Service,
        expires_at: Option<i64>,
    ) -> Result<RemoteService> {
        let adapter = if let Some(binding) = service.adapter {
            Some(
                super::adapters::package(&self.pool, &binding.digest)
                    .await?
                    .public(binding.digest),
            )
        } else {
            None
        };
        Ok(RemoteService {
            enabled: service.enabled,
            adapter,
            link_mode: service.link_mode,
            parallel: service.parallel,
            peer_id: self.device_id.clone(),
            endpoints: service
                .endpoints
                .into_iter()
                .map(RemoteEndpoint::try_from)
                .collect::<Result<_>>()?,
            id: service.id,
            name: service.name,
            target_generation: service.target_generation,
            available: true,
            expires_at,
        })
    }
}

async fn read_services(pool: &SqlitePool) -> Result<Vec<Service>> {
    let rows = sqlx::query("SELECT * FROM services ORDER BY name,id")
        .fetch_all(pool)
        .await?;
    load_services(pool, &rows).await
}

async fn service_by_id(pool: &SqlitePool, id: &str) -> Result<Service> {
    let row = sqlx::query("SELECT * FROM services WHERE id=?")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(CoreError::not_found)?;
    read_service(pool, &row).await
}

pub(super) async fn read_service(pool: &SqlitePool, row: &SqliteRow) -> Result<Service> {
    let endpoints =
        sqlx::query_as("SELECT * FROM service_endpoints WHERE service_id=? ORDER BY rowid")
            .bind(row.try_get::<&str, _>("id")?)
            .fetch_all(pool)
            .await?;
    service_from_row(row, endpoints)
}

// Only fetch targets from the caller's selection. The service order comes
// from that selection, and rowid preserves the primary channel within each.
pub(super) async fn load_services(pool: &SqlitePool, rows: &[SqliteRow]) -> Result<Vec<Service>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids = rows
        .iter()
        .map(|row| row.try_get::<&str, _>("id"))
        .collect::<sqlx::Result<Vec<_>>>()?;
    let targets = sqlx::query(
        "SELECT * FROM service_endpoints WHERE service_id IN (SELECT value FROM json_each(?))
         ORDER BY service_id, rowid",
    )
    .bind(Json(&ids))
    .fetch_all(pool)
    .await?;
    let mut grouped = HashMap::<&str, Vec<ServiceEndpoint>>::new();
    for row in &targets {
        grouped
            .entry(row.try_get("service_id")?)
            .or_default()
            .push(ServiceEndpoint::from_row(row)?);
    }
    rows.iter()
        .zip(ids)
        .map(|(row, id)| service_from_row(row, grouped.remove(id).unwrap_or_default()))
        .collect()
}

pub(super) fn binding(row: &SqliteRow) -> Result<Option<AdapterBinding>> {
    Ok(row
        .try_get::<Option<Json<AdapterBinding>>, _>("adapter")?
        .map(|v| v.0))
}

fn service_from_row(row: &SqliteRow, mut endpoints: Vec<ServiceEndpoint>) -> Result<Service> {
    for endpoint in &mut endpoints {
        endpoint.restore_web_url();
    }
    Ok(Service {
        endpoints,
        ..Service::from_row(row)?
    })
}

impl TryFrom<ServiceEndpoint> for RemoteEndpoint {
    type Error = CoreError;

    fn try_from(endpoint: ServiceEndpoint) -> Result<Self> {
        Ok(Self {
            protocol: endpoint.protocol,
            channel: endpoint.channel,
            id: endpoint.id,
            name: endpoint.name,
            web_url: endpoint.web_url,
            port: loopback_address(&endpoint.target)?.port(),
            state: endpoint.state,
        })
    }
}

pub(super) async fn put_endpoint(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    service: &str,
    endpoint: &ServiceEndpoint,
) -> Result<()> {
    sqlx::query("INSERT INTO service_endpoints(id,service_id,name,target,web_url,state,protocol,channel) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET name=excluded.name,target=excluded.target,web_url=excluded.web_url,state=excluded.state,protocol=excluded.protocol,channel=excluded.channel")
        .bind(&endpoint.id).bind(service).bind(&endpoint.name).bind(&endpoint.target)
        .bind(&endpoint.web_url).bind(&endpoint.state).bind(endpoint.protocol).bind(&endpoint.channel).execute(&mut **tx).await?;
    Ok(())
}
