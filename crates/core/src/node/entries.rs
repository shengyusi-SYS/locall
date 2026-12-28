//! Save independent entrances and dispatch indivisible application groups.

use super::{
    Node,
    listeners::{Listener, bind},
    pairing::require_pair,
    runtime::{State, StoppingTasks},
};
use crate::{CoreError, Protocol, Result, model::*};
use sqlx::{FromRow, Row};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
};

fn requested_ports(ports: &[EntryPort]) -> Result<HashMap<&str, u16>> {
    let mut requested = HashMap::new();
    for EntryPort { endpoint_id, port } in ports {
        if *port == 0 || requested.insert(endpoint_id.as_str(), *port).is_some() {
            return Err(CoreError::invalid(
                "Choose a valid local port for each entry",
            ));
        }
    }
    Ok(requested)
}

impl Entry {
    pub(crate) fn requested(&self) -> bool {
        self.enabled && self.service_enabled
    }

    pub(crate) fn can_listen(&self) -> bool {
        self.requested() && self.provider_enabled
    }

    pub(crate) fn check_service(&self) -> Result<()> {
        if !self.service_enabled {
            return Err(CoreError::service_disabled());
        }
        if !self.provider_enabled {
            return Err(CoreError::provider_disabled());
        }
        Ok(())
    }

    pub(super) fn new(
        peer_id: String,
        service_id: String,
        endpoint_id: String,
        protocol: Protocol,
        listen_addr: String,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            peer_id,
            service_id,
            endpoint_id,
            protocol,
            listen_addr,
            enabled: true,
            service_enabled: true,
            provider_enabled: true,
            status: EntryStatus::Stopped,
            last_error: None,
            discovered: false,
        }
    }

    pub(super) async fn insert<'e>(
        &self,
        db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    ) -> Result<()> {
        sqlx::query("INSERT INTO entries(id,peer_id,service_id,endpoint_id,listen_addr,enabled,protocol) VALUES(?,?,?,?,?,?,?)")
            .bind(&self.id)
            .bind(&self.peer_id)
            .bind(&self.service_id)
            .bind(&self.endpoint_id)
            .bind(&self.listen_addr)
            .bind(self.enabled)
            .bind(self.protocol)
            .execute(db)
            .await?;
        Ok(())
    }
}

impl State {
    pub(super) async fn entries(&self) -> Result<Vec<Entry>> {
        sqlx::query("SELECT * FROM entry_bindings ORDER BY id")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|row| entry_row(row, &self.listeners))
            .collect()
    }

    async fn set_service_enabled(
        &mut self,
        node: &Node,
        entry: &Entry,
        enabled: bool,
        available: &crate::transport::ServiceAvailability,
    ) -> Result<(Entry, StoppingTasks)> {
        let ids = sqlx::query_scalar::<_, String>(
            "UPDATE entries SET service_enabled=? WHERE peer_id=? AND service_id=? RETURNING id",
        )
        .bind(enabled)
        .bind(&entry.peer_id)
        .bind(&entry.service_id)
        .fetch_all(&self.pool)
        .await?;
        node.entries_changed();
        if enabled && *self.runtime.borrow() == RuntimeState::Running {
            let (entries, tasks) = self.restore_entries(node, available, Some(entry)).await?;
            // An adapter may have replaced its channels while the service was off.
            let updated = entries
                .iter()
                .find(|e| e.id == entry.id)
                .or_else(|| entries.first())
                .cloned()
                .ok_or_else(CoreError::endpoint_changed)?;
            return Ok((updated, tasks));
        }
        if let Some(runtime) = &self.transport {
            runtime.disconnect_service(&entry.service_id, Some(&entry.peer_id));
        }
        let tasks = ids.iter().flat_map(|id| self.stop_entry(id)).collect();
        let (updated, _) = self
            .saved_entry(&entry.id)
            .await?
            .ok_or_else(CoreError::not_found)?;
        Ok((updated, tasks))
    }

    async fn apply_entry_update(
        &mut self,
        node: &Node,
        mut entry: Entry,
        update: UpdateEntry,
    ) -> Result<(Entry, StoppingTasks)> {
        entry.enabled = update.enabled.unwrap_or(entry.enabled);
        let mut reserved = None;
        if let Some(port) = update.port {
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port)).to_string();
            if address != entry.listen_addr {
                if entry.can_listen() {
                    reserved = Some(bind(entry.protocol, &address)?);
                }
                entry.listen_addr = address;
            }
        }
        sqlx::query("UPDATE entries SET listen_addr=?,enabled=? WHERE id=?")
            .bind(&entry.listen_addr)
            .bind(entry.enabled)
            .bind(&entry.id)
            .execute(&self.pool)
            .await?;
        let tasks = if !entry.can_listen() || reserved.is_some() {
            self.stop_entry(&entry.id)
        } else {
            vec![]
        };
        self.listen(node, &mut entry, reserved);
        node.entries_changed();
        Ok((entry, tasks))
    }
}

impl Node {
    pub async fn entries(&self) -> Result<Vec<Entry>> {
        self.execute(|state| Box::pin(state.entries())).await
    }

    pub(crate) async fn entry(&self, id: &str) -> Result<Entry> {
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                state
                    .saved_entry(&id)
                    .await?
                    .map(|(entry, _)| entry)
                    .ok_or_else(CoreError::not_found)
            })
        })
        .await
    }

    async fn shared_service(&self, peer: &str, id: &str) -> Result<RemoteService> {
        let service = self
            .remote_directory(Some(peer), true)
            .await?
            .into_iter()
            .find(|service| service.id == id && service.available)
            .ok_or_else(|| CoreError::new("GRANT_REQUIRED", "Fetch the shared service first"))?;
        if !service.enabled {
            return Err(CoreError::provider_disabled());
        }
        Ok(service)
    }

    pub async fn use_shared_service(&self, request: UseService) -> Result<UsedService> {
        let service = self
            .shared_service(&request.peer_id, &request.service_id)
            .await?;
        if service.adapter.is_some() {
            if request.endpoint_id.is_some() || !request.ports.is_empty() {
                return Err(CoreError::invalid(
                    "Connect to all channels of this app together",
                ));
            }
            return Ok(UsedService {
                peer_id: request.peer_id,
                service_id: request.service_id,
                entries: self.use_group(service, None).await?,
                conflicts: vec![],
            });
        }
        let node = self.clone();
        self.execute_and_drain(move |state| {
            Box::pin(async move { state.use_endpoints(&node, &service, request).await })
        })
        .await
    }

    pub async fn update_entry(&self, id: &str, update: UpdateEntry) -> Result<Entry> {
        if update.service_enabled.is_some() && (update.enabled.is_some() || update.port.is_some()) {
            return Err(CoreError::invalid(
                "Change the service separately from an individual port",
            ));
        }
        if update.port == Some(0) {
            return Err(CoreError::invalid("The saved port must be nonzero"));
        }
        enum Change {
            Applied(Entry),
            ResumeGroup(Entry),
        }
        let available = if update.service_enabled == Some(true) {
            self.service_availability().await
        } else {
            Default::default()
        };
        let key = id.to_owned();
        let node = self.clone();
        let change = self
            .execute_and_drain(move |state| {
                Box::pin(async move {
                    let (entry, grouped) = state
                        .saved_entry(&key)
                        .await?
                        .ok_or_else(CoreError::not_found)?;
                    if let Some(enabled) = update.service_enabled {
                        let (entry, tasks) = state
                            .set_service_enabled(&node, &entry, enabled, &available)
                            .await?;
                        return Ok((Change::Applied(entry), tasks));
                    }
                    if !grouped {
                        if update.enabled == Some(true) {
                            entry.check_service()?;
                            require_pair(&state.pool, &entry.peer_id).await?;
                        }
                        let (entry, tasks) = state.apply_entry_update(&node, entry, update).await?;
                        return Ok((Change::Applied(entry), tasks));
                    }
                    if update.port.is_some() {
                        return Err(CoreError::invalid(
                            "The template manages all ports for this app",
                        ));
                    }
                    match update.enabled {
                        Some(true) => Ok((Change::ResumeGroup(entry), vec![])),
                        Some(false) => {
                            let tasks = state.pause_group(&entry).await?;
                            node.entries_changed();
                            let (paused, _) = state
                                .saved_entry(&key)
                                .await?
                                .ok_or_else(CoreError::not_found)?;
                            Ok((Change::Applied(paused), tasks))
                        }
                        None => Ok((Change::Applied(entry), vec![])),
                    }
                })
            })
            .await?;
        match change {
            Change::Applied(entry) => Ok(entry),
            Change::ResumeGroup(entry) => {
                let service = self
                    .shared_service(&entry.peer_id, &entry.service_id)
                    .await?;
                let entries = self.use_group(service, Some(entry.id)).await?;
                entries
                    .iter()
                    .find(|e| e.id == id)
                    .or_else(|| entries.first())
                    .cloned()
                    .ok_or_else(CoreError::endpoint_changed)
            }
        }
    }

    pub async fn delete_entry(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.execute_and_drain(move |state| {
            Box::pin(async move {
                let Some((saved, grouped)) = state.saved_entry(&id).await? else {
                    return Ok(((), vec![]));
                };
                let ids = sqlx::query_scalar::<_, String>(
                    "DELETE FROM entries WHERE id=? OR (? AND peer_id=? AND service_id=?)
                     RETURNING id",
                )
                .bind(id)
                .bind(grouped)
                .bind(saved.peer_id)
                .bind(saved.service_id)
                .fetch_all(&state.pool)
                .await?;
                Ok(((), ids.iter().flat_map(|id| state.stop_entry(id)).collect()))
            })
        })
        .await?;
        self.entries_changed();
        Ok(())
    }
}

impl State {
    // Directory updates and the entire join share one turn in the node queue.
    // Validate the selection before binding, but keep port conflicts independent.
    async fn use_endpoints(
        &mut self,
        node: &Node,
        selected: &RemoteService,
        request: UseService,
    ) -> Result<(UsedService, StoppingTasks)> {
        require_pair(&self.pool, &request.peer_id).await?;
        let current = self
            .cached_service(&request.peer_id, &request.service_id)
            .await?
            .ok_or_else(CoreError::endpoint_changed)?;
        if !current.enabled {
            return Err(CoreError::provider_disabled());
        }
        // Validate the entire selection before binding. Only port conflicts are per target.
        let targets = selected_endpoints(selected, &current, &request)?;
        let mut saved =
            sqlx::query("SELECT * FROM entry_bindings WHERE peer_id=? AND service_id=?")
                .bind(&request.peer_id)
                .bind(&request.service_id)
                .fetch_all(&self.pool)
                .await?
                .iter()
                .map(|row| {
                    let entry = entry_row(row, &self.listeners)?;
                    entry.check_service()?;
                    Ok((entry.endpoint_id.clone(), entry))
                })
                .collect::<Result<HashMap<_, _>>>()?;
        let mut result = UsedService {
            peer_id: request.peer_id,
            service_id: request.service_id,
            entries: vec![],
            conflicts: vec![],
        };
        let mut tasks = vec![];
        let mut suggestions = Vec::new();
        for (endpoint, port) in targets {
            let outcome = match saved.remove(&endpoint.id) {
                Some(entry) => {
                    self.apply_entry_update(
                        node,
                        entry,
                        UpdateEntry {
                            port,
                            enabled: Some(true),
                            ..Default::default()
                        },
                    )
                    .await
                }
                None => self.add_entry(node, &current, endpoint, port).await,
            };
            match outcome {
                Ok((entry, stopped)) => {
                    tasks.extend(stopped);
                    if !entry
                        .last_error
                        .as_ref()
                        .is_some_and(|error| error.code == "PORT_IN_USE")
                    {
                        result.entries.push(entry);
                        continue;
                    }
                }
                Err(error) if error.code == "PORT_IN_USE" => {}
                Err(error) => return Err(error),
            }
            let proposed = bind(endpoint.protocol, (Ipv4Addr::LOCALHOST, 0))?;
            let suggested_port = proposed
                .local_addr()
                .map_err(|_| CoreError::internal())?
                .port();
            suggestions.push(proposed);
            result.conflicts.push(PortConflict {
                protocol: endpoint.protocol,
                endpoint_id: endpoint.id.clone(),
                name: endpoint.name.clone(),
                port: port.unwrap_or(endpoint.port),
                suggested_port,
            });
        }
        Ok((result, tasks))
    }

    async fn add_entry(
        &mut self,
        node: &Node,
        service: &RemoteService,
        endpoint: &RemoteEndpoint,
        port: Option<u16>,
    ) -> Result<(Entry, StoppingTasks)> {
        let listener = bind(
            endpoint.protocol,
            (Ipv4Addr::LOCALHOST, port.unwrap_or(endpoint.port)),
        )?;
        let address = listener.local_addr().map_err(|_| CoreError::internal())?;
        let mut entry = Entry::new(
            service.peer_id.clone(),
            service.id.clone(),
            endpoint.id.clone(),
            endpoint.protocol,
            address.to_string(),
        );
        entry.insert(&self.pool).await?;
        self.listen(node, &mut entry, Some(listener));
        node.entries_changed();
        Ok((entry, vec![]))
    }

    async fn saved_entry(&self, id: &str) -> Result<Option<(Entry, bool)>> {
        sqlx::query("SELECT * FROM entry_bindings WHERE id=?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .map(|row| Ok((entry_row(&row, &self.listeners)?, row.try_get("grouped")?)))
            .transpose()
    }
}

fn selected_endpoints<'a>(
    selected: &RemoteService,
    current: &'a RemoteService,
    request: &UseService,
) -> Result<Vec<(&'a RemoteEndpoint, Option<u16>)>> {
    if current.adapter.is_some() || current.target_generation != selected.target_generation {
        return Err(CoreError::endpoint_changed());
    }
    let mut ports = requested_ports(&request.ports)?;
    if let Some(id) = request.endpoint_id.as_deref()
        && ports.keys().any(|key| *key != id)
    {
        return Err(CoreError::invalid(
            "The replacement port must belong to the selected target",
        ));
    }
    let mut targets = Vec::new();
    for old in &selected.endpoints {
        if request.endpoint_id.as_ref().is_some_and(|id| id != &old.id) {
            continue;
        }
        let port = ports.remove(old.id.as_str());
        if port.is_none() && !request.ports.is_empty() {
            continue;
        }
        let endpoint = current
            .endpoints
            .iter()
            .find(|e| e.id == old.id && e.protocol == old.protocol)
            .ok_or_else(CoreError::endpoint_changed)?;
        targets.push((endpoint, port));
    }
    if !ports.is_empty() || (request.endpoint_id.is_some() && targets.is_empty()) {
        return Err(CoreError::endpoint_changed());
    }
    Ok(targets)
}

fn entry_row(
    row: &sqlx::sqlite::SqliteRow,
    listeners: &HashMap<String, Listener>,
) -> Result<Entry> {
    let mut entry = Entry::from_row(row)?;
    if let Some(listener) = listeners.get(&entry.id) {
        (entry.status, entry.last_error) = listener.status();
        entry.discovered = listener.published();
    }
    Ok(entry)
}

#[cfg(test)]
#[tokio::test]
async fn a_stale_join_neither_resumes_the_first_entry_nor_recreates_a_removed_target() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(crate::NodeConfig::new(dir.path()))
        .await
        .unwrap();
    let selected: RemoteService = serde_json::from_value(serde_json::json!({
        "peer_id": "peer", "id": "service", "name": "example", "available": true,
        "target_generation": 1, "link_mode": "auto", "parallel": 1,
        "endpoints": [
            {"id": "first", "port": 8000, "state": "ready"},
            {"id": "second", "port": 8001, "state": "ready"}
        ]
    }))
    .unwrap();
    node.execute(|state| {
        Box::pin(async move {
            sqlx::query(
                "INSERT INTO devices(peer_id,name,pairing_id,paired_at,mutual)
                 VALUES('peer','peer','pair',0,1)",
            )
            .execute(&state.pool)
            .await?;
            let mut first = Entry::new(
                "peer".into(),
                "service".into(),
                "first".into(),
                Protocol::Tcp,
                "127.0.0.1:8000".into(),
            );
            first.enabled = false;
            first.insert(&state.pool).await
        })
    })
    .await
    .unwrap();
    node.set_remote_services("peer", vec![selected.clone()])
        .await
        .unwrap();
    let mut current = selected.clone();
    current.endpoints.pop();
    node.set_remote_services("peer", vec![current])
        .await
        .unwrap();

    let local = node.clone();
    let request = UseService {
        peer_id: selected.peer_id.clone(),
        service_id: selected.id.clone(),
        endpoint_id: None,
        ports: vec![],
    };
    let result = node
        .execute_and_drain(move |state| {
            Box::pin(async move { state.use_endpoints(&local, &selected, request).await })
        })
        .await;
    assert!(result.is_err_and(|error| error.code == "ENDPOINT_CHANGED"));
    let entries = node.entries().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].endpoint_id, "first");
    assert!(!entries[0].enabled);
}
