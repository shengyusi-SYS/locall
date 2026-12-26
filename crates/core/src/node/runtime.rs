//! Serialized runtime state, stream admission, and cancellation supervision.
//!
//! Authorization writes and final stream registration use the same control
//! queue. Network I/O and waiting for cancelled tasks stay outside that queue.

use super::{
    Node, NodeInner, Operation,
    grants::{authorized_service_link, check_access},
    listeners::Listener,
    read_settings,
};
use crate::{CoreError, Result, model::*, transport::TransportRuntime};
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use sqlx::SqlitePool;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    net::SocketAddr,
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

pub(super) type StoppingTasks = Vec<AbortOnDropHandle<()>>;

pub struct OpenPermit {
    pub id: String,
    pub peer_id: String,
    pub service_id: String,
    pub endpoint_id: String,
    pub(crate) program: Option<ProgramSelector>,
    pub(crate) protocol: crate::Protocol,
    pub(crate) adapter: Option<crate::AdapterBinding>,
    pub(crate) channel: Option<String>,
    pub target: SocketAddr,
    pub pairing_id: String,
    pub target_generation: i64,
    pub grant_generation: i64,
    pub cancellation: CancellationToken,
    pub(crate) node: Node,
}

impl Drop for OpenPermit {
    fn drop(&mut self) {
        self.node.discard_pending(&self.id);
    }
}

pub(super) struct State {
    pub(super) pool: SqlitePool,
    pub(super) device_id: String,
    pub(super) runtime: watch::Sender<RuntimeState>,
    // Committed alongside the runtime state. Control operations must never
    // wait for the lifecycle lock held by startup, shutdown and network refresh.
    pub(super) transport: Option<TransportRuntime>,
    pub(super) last_error: Option<CoreError>,
    pub(super) share_deadline: Option<i64>,
    pending: HashMap<String, Pending>,
    flows: HashMap<String, Flow>,
    pub(super) listeners: HashMap<String, Listener>,
}
struct Pending {
    peer_id: String,
    service_id: String,
    endpoint_id: String,
    cancellation: CancellationToken,
    created_at: i64,
}
struct Flow {
    peer_id: String,
    service_id: String,
    endpoint_id: String,
    entry_id: Option<String>,
    cancellation: CancellationToken,
    task: AbortOnDropHandle<()>,
}
impl Drop for State {
    fn drop(&mut self) {
        for pending in self.pending.values() {
            pending.cancellation.cancel();
        }
        for flow in self.flows.values() {
            flow.cancellation.cancel();
        }
    }
}

impl State {
    pub(super) fn new(
        pool: SqlitePool,
        device_id: String,
        runtime: watch::Sender<RuntimeState>,
    ) -> Self {
        Self {
            pool,
            device_id,
            runtime,
            transport: None,
            last_error: None,
            share_deadline: None,
            pending: HashMap::new(),
            flows: HashMap::new(),
            listeners: HashMap::new(),
        }
    }

    pub(super) async fn run(
        mut self,
        mut commands: mpsc::Receiver<Operation>,
        owner: Weak<NodeInner>,
    ) {
        loop {
            let next = if let Some(at) = self.share_deadline {
                let wait = Duration::from_millis((at - now_ms()).max(0) as u64);
                let next = tokio::time::timeout(wait, commands.recv()).await;
                // Check wall time before the first command after sleep as well.
                let now = now_ms();
                if now >= at {
                    let Some(inner) = owner.upgrade() else { break };
                    if let Err(error) = self.expire_shares(&Node { inner }, now).await {
                        tracing::warn!(code = %error.code, "share expiration failed");
                        self.share_deadline = Some(now_ms() + 1000);
                    }
                }
                let Ok(next) = next else { continue };
                next
            } else {
                commands.recv().await
            };
            let Some(operation) = next else { break };
            operation(&mut self).await;
        }
    }

    pub(super) fn collect_flows(
        &mut self,
        peer: Option<&str>,
        service: Option<&str>,
        entry: Option<&str>,
    ) -> StoppingTasks {
        self.take_flows(peer, service, entry, None)
    }

    pub(super) fn collect_endpoint_flows(&mut self, endpoint: &str) -> StoppingTasks {
        self.take_flows(None, None, None, Some(endpoint))
    }

    fn take_flows(
        &mut self,
        peer: Option<&str>,
        service: Option<&str>,
        entry: Option<&str>,
        endpoint: Option<&str>,
    ) -> StoppingTasks {
        if entry.is_none() {
            self.pending.retain(|_, pending| {
                let matched = peer.is_none_or(|id| id == pending.peer_id)
                    && service.is_none_or(|id| id == pending.service_id)
                    && endpoint.is_none_or(|id| id == pending.endpoint_id);
                if matched {
                    pending.cancellation.cancel();
                }
                !matched
            });
        }
        self.flows
            .extract_if(|_, flow| {
                peer.is_none_or(|id| id == flow.peer_id)
                    && service.is_none_or(|id| id == flow.service_id)
                    && entry.is_none_or(|id| flow.entry_id.as_deref() == Some(id))
                    && endpoint.is_none_or(|id| id == flow.endpoint_id)
                    && ((service.is_none() && endpoint.is_none())
                        || entry.is_some()
                        || flow.entry_id.is_none())
            })
            .map(|(_, flow)| {
                flow.cancellation.cancel();
                flow.task
            })
            .collect()
    }

    fn stop_all(&mut self) -> StoppingTasks {
        let mut tasks = self.collect_flows(None, None, None);
        for (_, listener) in self.listeners.drain() {
            listener.stop(&mut tasks);
        }
        tasks
    }

    fn prune(&mut self) {
        self.flows.retain(|_, flow| !flow.task.is_finished());
        self.pending.retain(|_, pending| {
            let keep = now_ms() - pending.created_at < 30_000;
            if !keep {
                pending.cancellation.cancel();
            }
            keep
        });
    }
    pub(super) async fn commit(
        &mut self,
        transaction: sqlx::Transaction<'_, sqlx::Sqlite>,
    ) -> Result<()> {
        if let Err(error) = transaction.commit().await {
            let error = CoreError::storage(error);
            self.last_error = Some(error.clone());
            self.runtime.send_replace(RuntimeState::Failed);
            drop(self.stop_all());
            return Err(error);
        }
        Ok(())
    }
}

impl Node {
    pub(crate) async fn active_peers(&self) -> Result<HashSet<String>> {
        self.execute(|state| {
            Box::pin(async move {
                state.prune();
                Ok(state
                    .flows
                    .values()
                    .map(|flow| flow.peer_id.clone())
                    .collect())
            })
        })
        .await
    }

    pub async fn set_runtime_state(
        &self,
        runtime: RuntimeState,
        error: Option<CoreError>,
    ) -> Result<()> {
        self.publish_runtime(runtime, error, None).await
    }

    pub(crate) async fn publish_runtime(
        &self,
        runtime: RuntimeState,
        error: Option<CoreError>,
        transport: Option<TransportRuntime>,
    ) -> Result<()> {
        self.execute(move |state| {
            Box::pin(async move {
                state.transport = transport;
                state.last_error = error;
                state.runtime.send_replace(runtime);
                Ok(())
            })
        })
        .await
    }
    pub async fn snapshot(&self) -> Result<NodeView> {
        if self.inner.failed.load(Ordering::Acquire) {
            return Ok(NodeView {
                device_id: self.device_id(),
                name: "Locall".into(),
                runtime: RuntimeState::Failed,
                active_flows: 0,
                network: NetworkStatus::default(),
                program_rules: super::programs::SUPPORTED,
                last_error: Some(CoreError::internal()),
                connections: vec![],
                service_connections: vec![],
            });
        }
        let devices = if *self.inner.runtime_state.borrow() == RuntimeState::Running {
            self.device_labels().await?
        } else {
            Vec::new()
        };
        self.snapshot_with_devices(&devices, None).await
    }

    /// A full entry list already contains every device that needs a connection.
    /// For a single update, read just the enabled peer IDs.
    pub async fn snapshot_with_devices(
        &self,
        devices: &[DeviceLabel],
        all_entries: Option<&[Entry]>,
    ) -> Result<NodeView> {
        let wanted = all_entries.map(|entries| {
            entries
                .iter()
                .filter(|entry| entry.enabled)
                .map(|entry| entry.peer_id.clone())
                .collect::<HashSet<_>>()
        });
        let (mut view, settings, wanted) = self
            .execute(move |state| {
                Box::pin(async move {
                    state.prune();
                    let settings = read_settings(&state.pool).await?;
                    let wanted = match wanted {
                        Some(peers) => peers,
                        None if *state.runtime.borrow() == RuntimeState::Running => {
                            sqlx::query_scalar::<_, String>(
                                "SELECT DISTINCT peer_id FROM entries WHERE enabled=1",
                            )
                            .fetch_all(&state.pool)
                            .await?
                            .into_iter()
                            .collect()
                        }
                        None => HashSet::new(),
                    };
                    Ok((
                        NodeView {
                            device_id: state.device_id.clone(),
                            name: settings.node_name.clone(),
                            network: NetworkStatus::default(),
                            runtime: state.runtime.borrow().clone(),
                            active_flows: state.flows.len(),
                            program_rules: super::programs::SUPPORTED,
                            last_error: state.last_error.clone(),
                            connections: vec![],
                            service_connections: vec![],
                        },
                        settings,
                        wanted,
                    ))
                })
            })
            .await?;
        let runtime = self.inner.runtime.read().await.clone();
        if let Some(runtime) = runtime {
            view.network = runtime.network_status(&settings);
            view.connections = runtime.peer_connections(devices, &wanted).await;
            view.service_connections = runtime.service_connections();
        }
        Ok(view)
    }
    pub(crate) async fn stop_listeners_and_flows(&self) -> Result<()> {
        let tasks = self
            .execute(|state| Box::pin(async move { Ok(state.stop_all()) }))
            .await?;
        drain(tasks).await;
        Ok(())
    }
    pub(crate) fn discard_pending(&self, id: &str) {
        let id = id.to_owned();
        let work: Operation = Box::new(move |state| {
            Box::pin(async move {
                if let Some(pending) = state.pending.remove(&id) {
                    pending.cancellation.cancel();
                }
            })
        });
        let _ = self.inner.commands.try_send(work);
    }
    /// Registers a service connection in the same queue that applies grant changes.
    pub(crate) async fn bind_service<T>(
        &self,
        peer: &str,
        service: &str,
        register: impl FnOnce(ServiceLink, ServiceTuning, PathPreference) -> Result<T> + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
    {
        let (peer, service) = (peer.to_owned(), service.to_owned());
        self.execute(move |state| {
            Box::pin(async move {
                ensure_running(state)?;
                let (link, preference) =
                    authorized_service_link(&state.pool, &peer, &service).await?;
                register(
                    link,
                    state.service_tuning(&service, None).await?,
                    preference,
                )
            })
        })
        .await
    }

    pub(crate) async fn save_path_preference(
        &self,
        peer: String,
        service: String,
        preference: PathPreference,
        still_bound: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<()> {
        self.execute(move |state| {
            Box::pin(async move {
                ensure_running(state)?;
                // Replacing a session or revoking a grant closes the old connection in this queue.
                if !still_bound() {
                    return Err(CoreError::new(
                        "PATH_SESSION_GONE",
                        "Service connection changed",
                    ));
                }
                sqlx::query(
                    "UPDATE grants SET path_pin=?,path_strategy=? WHERE peer_id=? AND service_id=? AND enabled=1",
                )
                .bind(preference.pinned.map(sqlx::types::Json))
                .bind(preference.strategy)
                .bind(peer)
                .bind(service)
                .execute(&state.pool)
                .await?;
                Ok(())
            })
        })
        .await
    }

    pub async fn prepare_open(
        &self,
        peer: &str,
        service: &str,
        endpoint: &str,
    ) -> Result<OpenPermit> {
        let (peer, service, endpoint, node) = (
            peer.to_owned(),
            service.to_owned(),
            endpoint.to_owned(),
            self.clone(),
        );
        self.execute(move |state| {
            Box::pin(async move {
                state.prune();
                ensure_running(state)?;
                if state.pending.len() >= 128 || state.flows.len() >= 256 {
                    return Err(CoreError::new(
                        "RESOURCE_LIMIT",
                        "Connection limit reached. Try again shortly",
                    ));
                }
                let access = check_access(&state.pool, &peer, &service, &endpoint).await?;
                let id = uuid::Uuid::new_v4().to_string();
                let cancellation = CancellationToken::new();
                state.pending.insert(
                    id.clone(),
                    Pending {
                        peer_id: peer.clone(),
                        service_id: service.clone(),
                        endpoint_id: endpoint.clone(),
                        cancellation: cancellation.clone(),
                        created_at: now_ms(),
                    },
                );
                Ok(OpenPermit {
                    id,
                    peer_id: peer,
                    service_id: service,
                    endpoint_id: endpoint,
                    program: access.program,
                    target: access.target,
                    protocol: access.protocol,
                    adapter: access.adapter,
                    channel: access.channel,
                    pairing_id: access.grant.pairing_id,
                    target_generation: access.grant.target_generation,
                    grant_generation: access.grant.grant_generation,
                    cancellation,
                    node,
                })
            })
        })
        .await
    }
    pub async fn spawn_flow<F>(&self, permit: OpenPermit, task: F) -> Result<String>
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let task: BoxFuture<'static, Result<()>> = Box::pin(task);
        self.execute(move |state| {
            Box::pin(async move {
                ensure_running(state)?;
                state.prune();
                if permit.cancellation.is_cancelled() || !state.pending.contains_key(&permit.id) {
                    return Err(CoreError::new(
                        "GRANT_STALE",
                        "Access expired. Reconnect to the service",
                    ));
                }
                let access = check_access(
                    &state.pool,
                    &permit.peer_id,
                    &permit.service_id,
                    &permit.endpoint_id,
                )
                .await?;
                let grant = access.grant;
                if grant.pairing_id != permit.pairing_id
                    || grant.target_generation != permit.target_generation
                    || grant.grant_generation != permit.grant_generation
                    || access.target != permit.target
                    || access.protocol != permit.protocol
                    || access.adapter != permit.adapter
                {
                    return Err(CoreError::new("GRANT_STALE", "Access or target changed"));
                }
                if state.flows.len() >= 256 {
                    return Err(CoreError::new("RESOURCE_LIMIT", "Connection limit reached"));
                }
                state.pending.remove(&permit.id);
                let id = permit.id.clone();
                let cancel = permit.cancellation.clone();
                let handle = supervise_flow(id.clone(), cancel.clone(), task);
                state.flows.insert(
                    id.clone(),
                    Flow {
                        peer_id: permit.peer_id.clone(),
                        service_id: permit.service_id.clone(),
                        endpoint_id: permit.endpoint_id.clone(),
                        entry_id: None,
                        cancellation: cancel,
                        task: handle,
                    },
                );
                Ok(id)
            })
        })
        .await
    }
    pub(super) async fn spawn_outgoing_flow<F>(&self, entry: Arc<Entry>, task: F) -> Result<()>
    where
        F: std::future::Future<Output = Result<()>> + Send + 'static,
    {
        let task: BoxFuture<'static, Result<()>> = Box::pin(task);
        self.execute(move |state| {
            Box::pin(async move {
                ensure_running(state)?;
                // The same control queue removes the listener on pause, rebind or unpair.
                if state.active_listener(&entry).is_none() {
                    return Ok(());
                }
                state.prune();
                if state.flows.len() >= 256 {
                    return Err(CoreError::new("RESOURCE_LIMIT", "Connection limit reached"));
                }
                let id = uuid::Uuid::new_v4().to_string();
                let cancel = CancellationToken::new();
                let handle = supervise_flow(id.clone(), cancel.clone(), task);
                state.flows.insert(
                    id,
                    Flow {
                        peer_id: entry.peer_id.clone(),
                        service_id: entry.service_id.clone(),
                        endpoint_id: entry.endpoint_id.clone(),
                        entry_id: Some(entry.id.clone()),
                        cancellation: cancel,
                        task: handle,
                    },
                );
                Ok(())
            })
        })
        .await
    }
}

// The control queue already requested cancellation. Dropping this wait also
// aborts unfinished tasks if the management client disconnects.
pub(super) async fn drain(tasks: StoppingTasks) {
    let mut waiting: FuturesUnordered<_> = tasks.into_iter().collect();
    if tokio::time::timeout(Duration::from_secs(2), async {
        while waiting.next().await.is_some() {}
    })
    .await
    .is_err()
    {
        for task in waiting.iter() {
            task.abort();
        }
        while waiting.next().await.is_some() {}
    }
}

fn ensure_running(state: &State) -> Result<()> {
    if *state.runtime.borrow() == RuntimeState::Running {
        Ok(())
    } else {
        Err(CoreError::new("CORE_STOPPED", "Forwarding has not started"))
    }
}
fn supervise_flow(
    id: String,
    cancel: CancellationToken,
    task: BoxFuture<'static, Result<()>>,
) -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {}
            result = task => if let Err(error) = result {
                tracing::debug!(flow_id = %id, code = %error.code, "forwarding flow ended");
            }
        }
    }))
}
