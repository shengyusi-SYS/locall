//! One adapter binding owns one indivisible group of local sockets.
use super::{
    Node,
    directory::remote_row,
    entries::entry_write_error,
    listeners::{Listener, Socket, bind},
    runtime::{State, StoppingTasks, drain},
};
use crate::{CoreError, Entry, EntryStatus, RemoteService, Result, UsedService};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr},
};

type Prepared = Vec<(Entry, Option<Socket>)>;

fn reserve(
    service: &RemoteService,
    saved: &[Entry],
    others: &[Entry],
    ip: Ipv4Addr,
) -> Result<Prepared> {
    service
        .endpoints
        .iter()
        .map(|endpoint| {
            let old = saved.iter().find(|entry| entry.endpoint_id == endpoint.id);
            let addr = SocketAddr::from((ip, endpoint.port)).to_string();
            // Offline groups release their sockets but keep their saved addresses.
            if others
                .iter()
                .any(|e| e.enabled && e.protocol == endpoint.protocol && e.listen_addr == addr)
            {
                return Err(CoreError::port_in_use());
            }
            let mut entry = old.cloned().unwrap_or_else(|| Entry {
                id: uuid::Uuid::new_v4().to_string(),
                peer_id: service.peer_id.clone(),
                service_id: service.id.clone(),
                endpoint_id: endpoint.id.clone(),
                protocol: endpoint.protocol,
                listen_addr: addr.clone(),
                enabled: true,
                status: EntryStatus::Stopped,
                last_error: None,
                discovered: false,
            });
            let keep = entry.status == EntryStatus::Listening
                && entry.listen_addr == addr
                && entry.protocol == endpoint.protocol;
            let socket = if keep {
                None
            } else {
                Some(bind(endpoint.protocol, &addr)?)
            };
            entry.listen_addr = addr;
            entry.protocol = endpoint.protocol;
            entry.enabled = true;
            Ok((entry, socket))
        })
        .collect()
}

fn prepare(service: &RemoteService, saved: &[Entry], others: &[Entry]) -> Result<Prepared> {
    let adapter = service.adapter.as_ref().ok_or_else(CoreError::internal)?;
    if adapter.client_digest.is_some() {
        crate::adapter::ensure_scripts()?;
        if !adapter.approved {
            return Err(CoreError::new(
                "ADAPTER_APPROVAL_REQUIRED",
                "Approve the client script for this service first",
            ));
        }
    }
    if service.endpoints.is_empty()
        || service.endpoints.len() > 32
        || service
            .endpoints
            .iter()
            .any(|ep| ep.port == 0 || ep.state != crate::EndpointState::Ready)
    {
        return Err(CoreError::new(
            "TARGET_UNAVAILABLE",
            "Waiting for the provider",
        ));
    }
    // A previously displayed address must not silently move during recovery.
    let saved_ip = saved
        .first()
        .and_then(|entry| entry.listen_addr.parse::<std::net::SocketAddrV4>().ok());
    let addresses = saved_ip.map_or(1..=16, |addr| {
        let suffix = addr.ip().octets()[3];
        suffix..=suffix
    });
    for suffix in addresses {
        match reserve(service, saved, others, Ipv4Addr::new(127, 0, 0, suffix)) {
            Err(err) if err.code == "PORT_IN_USE" => continue,
            Err(err) if suffix != 1 && err.code == "HOST_UNAVAILABLE" => break,
            result => return result,
        }
    }
    Err(CoreError::new(
        "GROUP_CONFLICT",
        "App ports in use. Free them or pause the conflicting service and try again",
    ))
}

impl State {
    async fn activate_group(
        &mut self,
        node: &Node,
        service: &RemoteService,
        saved: &[Entry],
        others: &[Entry],
    ) -> Result<(Vec<Entry>, StoppingTasks)> {
        let group = prepare(service, saved, others)?;
        let changed = group.len() != saved.len()
            || group.iter().any(|(entry, _)| {
                !saved.iter().any(|old| {
                    old.id == entry.id
                        && old.enabled
                        && old.listen_addr == entry.listen_addr
                        && old.protocol == entry.protocol
                })
            });
        let mut tasks = vec![];
        if changed {
            let mut tx = self.pool.begin().await?;
            sqlx::query("DELETE FROM entries WHERE peer_id=? AND service_id=?")
                .bind(&service.peer_id)
                .bind(&service.id)
                .execute(&mut *tx)
                .await?;
            for (entry, _) in &group {
                sqlx::query("INSERT INTO entries(id,peer_id,service_id,endpoint_id,listen_addr,protocol) VALUES(?,?,?,?,?,?)")
                    .bind(&entry.id).bind(&entry.peer_id).bind(&entry.service_id).bind(&entry.endpoint_id)
                    .bind(&entry.listen_addr).bind(entry.protocol).execute(&mut *tx).await.map_err(entry_write_error)?;
            }
            self.commit(tx).await?;
            for old in saved {
                match group.iter().find(|(e, _)| e.id == old.id) {
                    Some((_, None)) => {}
                    Some((next, _))
                        if old.protocol == crate::Protocol::Tcp
                            && next.protocol == old.protocol =>
                    {
                        self.stop_listener(&old.id, &mut tasks);
                    }
                    _ => tasks.extend(self.stop_entry(&old.id)),
                }
            }
            node.entries_changed();
        }
        let mut entries = Vec::with_capacity(group.len());
        for (mut entry, socket) in group {
            self.listen(node, &mut entry, socket);
            entries.push(entry);
        }
        if let Some(kind) = service
            .adapter
            .as_ref()
            .and_then(|a| a.discovery.as_deref())
            && let Some(listener) = self.listeners.get_mut(&entries[0].id)
        {
            listener.publish(&service.name, kind);
            entries[0].discovered = listener.published();
        }
        Ok((entries, tasks))
    }

    pub(super) async fn restore_entries(
        &mut self,
        node: &Node,
        available: &crate::transport::ServiceAvailability,
    ) -> Result<(Vec<Entry>, StoppingTasks)> {
        let mut entries = self.entries().await?;
        let groups = sqlx::query("SELECT * FROM remote_services WHERE adapter IS NOT NULL AND EXISTS
            (SELECT 1 FROM entries e WHERE e.peer_id=remote_services.peer_id AND e.service_id=remote_services.id)")
            .fetch_all(&self.pool).await?.iter().map(remote_row).collect::<Result<Vec<_>>>()?;
        let mut by_service = HashMap::<_, Vec<Entry>>::new();
        for entry in entries.drain(..) {
            by_service
                .entry((entry.peer_id.clone(), entry.service_id.clone()))
                .or_default()
                .push(entry);
        }
        let mut tasks = vec![];
        for service in groups {
            let key = (service.peer_id.clone(), service.id.clone());
            let Some(mut saved) = by_service.remove(&key) else {
                continue;
            };
            if !saved.iter().any(|e| e.enabled) {
                entries.extend(saved);
                continue;
            }
            let result = if available.includes(&service) {
                self.activate_group(node, &service, &saved, &[]).await
            } else {
                Err(CoreError::new(
                    "PEER_UNAVAILABLE",
                    "Waiting for the device to reconnect",
                ))
            };
            match result {
                Ok((active, cleanup)) => {
                    entries.extend(active);
                    tasks.extend(cleanup);
                }
                Err(error) => {
                    for entry in &mut saved {
                        if entry.protocol == crate::Protocol::Tcp {
                            self.stop_listener(&entry.id, &mut tasks);
                        } else {
                            tasks.extend(self.stop_entry(&entry.id));
                        }
                        entry.status = EntryStatus::Blocked;
                        entry.last_error = Some(error.clone());
                        entry.discovered = false;
                        self.listeners
                            .insert(entry.id.clone(), Listener::Blocked(error.clone()));
                    }
                    entries.extend(saved);
                }
            }
        }
        for mut entry in by_service.into_values().flatten() {
            self.listen(node, &mut entry, None);
            entries.push(entry);
        }
        Ok((entries, tasks))
    }

    pub(super) async fn pause_group(&mut self, entry: &Entry) -> Result<StoppingTasks> {
        let query = "UPDATE entries SET enabled=0 WHERE peer_id=? AND service_id=? RETURNING id";
        let ids = sqlx::query_scalar::<_, String>(query)
            .bind(&entry.peer_id)
            .bind(&entry.service_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(ids.iter().flat_map(|id| self.stop_entry(id)).collect())
    }
}

impl Node {
    pub(super) async fn use_group(&self, service: &RemoteService) -> Result<UsedService> {
        let service = service.clone();
        let node = self.clone();
        let (entries, tasks) = self
            .execute(move |state| {
                Box::pin(async move {
                    let current = state.cached_service(&service.peer_id, &service.id).await?;
                    if current != service {
                        return Err(CoreError::new(
                            "ENDPOINT_CHANGED",
                            "The shared target changed. Reconnect to the service",
                        ));
                    }
                    let (saved, others): (Vec<_>, Vec<_>) =
                        state.entries().await?.into_iter().partition(|e| {
                            e.peer_id == service.peer_id && e.service_id == service.id
                        });
                    state.activate_group(&node, &service, &saved, &others).await
                })
            })
            .await?;
        drain(tasks).await;
        Ok(UsedService {
            entries,
            conflicts: vec![],
        })
    }
}
