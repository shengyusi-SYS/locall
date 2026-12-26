//! Save independent entrances and dispatch indivisible application groups.

use super::{
    Node,
    listeners::{Listener, bind},
    pairing::require_pair,
    runtime::{State, StoppingTasks, drain},
};
use crate::{CoreError, Result, model::*};
use sqlx::Row;
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
};

pub(super) fn requested_ports(ports: &[EntryPort]) -> Result<HashMap<&str, u16>> {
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

pub(super) fn entry_write_error(error: sqlx::Error) -> CoreError {
    if error
        .as_database_error()
        .is_some_and(|err| err.is_unique_violation())
    {
        CoreError::port_in_use()
    } else {
        CoreError::storage(error)
    }
}

impl State {
    pub(super) async fn entries(&self) -> Result<Vec<Entry>> {
        sqlx::query("SELECT * FROM entries ORDER BY id")
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|row| entry_row(row, &self.listeners))
            .collect()
    }

    async fn update_entry(
        &mut self,
        node: &Node,
        mut entry: Entry,
        update: UpdateEntry,
    ) -> Result<(Entry, StoppingTasks)> {
        let mut reserved = None;
        if let Some(port) = update.port {
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port)).to_string();
            if address != entry.listen_addr {
                reserved = Some(bind(entry.protocol, &address)?);
                entry.listen_addr = address;
            }
        }
        if let Some(enabled) = update.enabled {
            if enabled {
                require_pair(&self.pool, &entry.peer_id).await?;
            }
            entry.enabled = enabled;
        }
        sqlx::query("UPDATE entries SET listen_addr=?,enabled=? WHERE id=?")
            .bind(&entry.listen_addr)
            .bind(entry.enabled)
            .bind(&entry.id)
            .execute(&self.pool)
            .await
            .map_err(entry_write_error)?;
        let tasks = if !entry.enabled || reserved.is_some() {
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

    async fn save_entry(
        &self,
        service: &RemoteService,
        endpoint: &RemoteEndpoint,
        port: Option<u16>,
    ) -> Result<Entry> {
        let peer_id = service.peer_id.clone();
        let service_id = service.id.clone();
        let endpoint_id = endpoint.id.clone();
        let default_port = endpoint.port;
        let protocol = endpoint.protocol;
        let node = self.clone();
        let (entry, tasks) = self
            .execute(move |state| {
                Box::pin(async move {
                    let existing = sqlx::query(
                        "SELECT * FROM entries WHERE peer_id=? AND service_id=? AND endpoint_id=? ORDER BY id LIMIT 1",
                    )
                    .bind(&peer_id)
                    .bind(&service_id)
                    .bind(&endpoint_id)
                    .fetch_optional(&state.pool)
                    .await?;
                    if let Some(row) = existing {
                        let entry = entry_row(&row, &state.listeners)?;
                        return state.update_entry(&node, entry, UpdateEntry {
                            port,
                            enabled: Some(true),
                        }).await;
                    }
                    require_pair(&state.pool, &peer_id).await?;
                    let listener = bind(protocol, (Ipv4Addr::LOCALHOST, port.unwrap_or(default_port)))?;
                    let listen_addr = listener.local_addr().map_err(|_| CoreError::internal())?.to_string();
                    let mut entry = Entry {
                        protocol, discovered: false,
                        id: uuid::Uuid::new_v4().to_string(),
                        peer_id,
                        service_id,
                        endpoint_id,
                        listen_addr,
                        enabled: true,
                        status: EntryStatus::Stopped,
                        last_error: None,
                    };
                    sqlx::query("INSERT INTO entries(id,peer_id,service_id,endpoint_id,listen_addr,enabled,protocol) VALUES(?,?,?,?,?,?,?)")
                        .bind(&entry.id)
                        .bind(&entry.peer_id)
                        .bind(&entry.service_id)
                        .bind(&entry.endpoint_id)
                        .bind(&entry.listen_addr)
                        .bind(entry.enabled).bind(protocol)
                        .execute(&state.pool)
                        .await.map_err(entry_write_error)?;
                    state.listen(&node, &mut entry, Some(listener));
                    node.entries_changed();
                    Ok((entry, vec![]))
                })
            })
            .await?;
        drain(tasks).await;
        Ok(entry)
    }
    pub async fn use_shared_service(&self, request: UseService) -> Result<UsedService> {
        let service = self
            .remote_directory(Some(&request.peer_id), true)
            .await?
            .into_iter()
            .find(|service| service.id == request.service_id && service.available)
            .ok_or_else(|| CoreError::new("GRANT_REQUIRED", "Fetch the shared service first"))?;
        let endpoint_id = request.endpoint_id.as_deref();
        let ports = &request.ports;
        if service.adapter.is_some() {
            if endpoint_id.is_some() || !ports.is_empty() {
                return Err(CoreError::invalid(
                    "Connect to all channels of this app together",
                ));
            }
            return self.use_group(&service).await;
        }
        let mut requested = requested_ports(ports)?;
        if let Some(id) = endpoint_id
            && requested.keys().any(|key| *key != id)
        {
            return Err(CoreError::invalid(
                "The replacement port must belong to the selected target",
            ));
        }
        // Resolve the entire selection before changing any listener.
        let changed = || {
            CoreError::new(
                "ENDPOINT_CHANGED",
                "The shared target changed. Confirm the new target",
            )
        };
        let port_in_use = |entry: &Entry| {
            entry
                .last_error
                .as_ref()
                .is_some_and(|error| error.code == "PORT_IN_USE")
        };
        let mut selected = Vec::new();
        for endpoint in &service.endpoints {
            if endpoint_id.is_some_and(|id| id != endpoint.id) {
                continue;
            }
            let port = requested.remove(endpoint.id.as_str());
            if port.is_none() && !ports.is_empty() {
                continue;
            }
            selected.push((endpoint, port));
        }
        if !requested.is_empty() || (endpoint_id.is_some() && selected.is_empty()) {
            return Err(changed());
        }
        let mut entries = Vec::new();
        let mut conflicts = Vec::new();
        let mut suggestions = Vec::new();
        for (endpoint, port) in selected {
            match self.save_entry(&service, endpoint, port).await {
                Ok(entry) if !port_in_use(&entry) => {
                    entries.push(entry);
                    continue;
                }
                Ok(_) => {}
                Err(error) if error.code == "PORT_IN_USE" => {}
                Err(error) => return Err(error),
            }
            let proposed = bind(endpoint.protocol, (Ipv4Addr::LOCALHOST, 0))?;
            let suggested_port = proposed
                .local_addr()
                .map_err(|_| CoreError::internal())?
                .port();
            suggestions.push(proposed);
            conflicts.push(PortConflict {
                protocol: endpoint.protocol,
                endpoint_id: endpoint.id.clone(),
                name: endpoint.name.clone(),
                port: port.unwrap_or(endpoint.port),
                suggested_port,
            });
        }
        Ok(UsedService { entries, conflicts })
    }

    pub async fn update_entry(&self, id: &str, update: UpdateEntry) -> Result<Entry> {
        if update.port == Some(0) {
            return Err(CoreError::invalid("The saved port must be nonzero"));
        }
        enum Change {
            Applied(Entry, StoppingTasks),
            ResumeGroup(Entry),
        }
        let key = id.to_owned();
        let node = self.clone();
        let change = self
            .execute(move |state| {
                Box::pin(async move {
                    let (entry, grouped) = state
                        .saved_entry(&key)
                        .await?
                        .ok_or_else(CoreError::not_found)?;
                    if !grouped {
                        let (entry, tasks) = state.update_entry(&node, entry, update).await?;
                        return Ok(Change::Applied(entry, tasks));
                    }
                    if update.port.is_some() {
                        return Err(CoreError::invalid(
                            "The template manages all ports for this app",
                        ));
                    }
                    match update.enabled {
                        Some(true) => Ok(Change::ResumeGroup(entry)),
                        Some(false) => {
                            let tasks = state.pause_group(&entry).await?;
                            node.entries_changed();
                            let (paused, _) = state
                                .saved_entry(&key)
                                .await?
                                .ok_or_else(CoreError::not_found)?;
                            Ok(Change::Applied(paused, tasks))
                        }
                        None => Ok(Change::Applied(entry, vec![])),
                    }
                })
            })
            .await?;
        match change {
            Change::Applied(entry, tasks) => {
                drain(tasks).await;
                Ok(entry)
            }
            Change::ResumeGroup(entry) => {
                let group = self
                    .use_shared_service(UseService {
                        peer_id: entry.peer_id,
                        service_id: entry.service_id,
                        endpoint_id: None,
                        ports: vec![],
                    })
                    .await?;
                let mut entries = group.entries;
                let index = entries.iter().position(|e| e.id == id).unwrap_or_default();
                Ok(entries.swap_remove(index))
            }
        }
    }

    pub async fn delete_entry(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        let tasks = self
            .execute(move |state| {
                Box::pin(async move {
                    let Some((saved, grouped)) = state.saved_entry(&id).await? else {
                        return Ok(vec![]);
                    };
                    let ids = sqlx::query_scalar::<_,String>(
                "DELETE FROM entries WHERE id=? OR (? AND peer_id=? AND service_id=?) RETURNING id",
            ).bind(id).bind(grouped).bind(saved.peer_id).bind(saved.service_id)
                .fetch_all(&state.pool).await?;
                    Ok(ids.iter().flat_map(|id| state.stop_entry(id)).collect())
                })
            })
            .await?;
        drain(tasks).await;
        self.entries_changed();
        Ok(())
    }
}

impl State {
    async fn saved_entry(&self, id: &str) -> Result<Option<(Entry, bool)>> {
        sqlx::query(
            "SELECT e.*, r.adapter IS NOT NULL AS grouped FROM entries e
            LEFT JOIN remote_services r ON e.peer_id=r.peer_id AND e.service_id=r.id WHERE e.id=?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .map(|row| Ok((entry_row(&row, &self.listeners)?, row.try_get("grouped")?)))
        .transpose()
    }
}

pub(super) fn entry_row(
    row: &sqlx::sqlite::SqliteRow,
    listeners: &HashMap<String, Listener>,
) -> Result<Entry> {
    let id: String = row.try_get("id")?;
    let (status, last_error) = listeners
        .get(&id)
        .map(Listener::status)
        .unwrap_or((EntryStatus::Stopped, None));
    Ok(Entry {
        protocol: row.try_get("protocol")?,
        discovered: listeners.get(&id).is_some_and(Listener::published),
        id,
        peer_id: row.try_get("peer_id")?,
        service_id: row.try_get("service_id")?,
        endpoint_id: row.try_get("endpoint_id")?,
        listen_addr: row.try_get("listen_addr")?,
        enabled: row.try_get("enabled")?,
        status,
        last_error,
    })
}
