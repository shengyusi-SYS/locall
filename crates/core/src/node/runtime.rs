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
    collections::{HashMap, HashSet, hash_map::Entry::Occupied},
    future::Future,
    net::SocketAddr,
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

const MAX_FLOWS: usize = 256;

pub(super) type StoppingTasks = Vec<AbortOnDropHandle<()>>;

/// Information needed by a host to track forwarding without loading the dashboard.
pub struct RuntimeStatus {
    pub runtime: RuntimeState,
    pub last_error: Option<CoreError>,
    pub lan_discovery_active: bool,
}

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

// A provider can be admitting a target or already forwarding it. An outgoing
// flow belongs to its local entry, even if the remote service has the same ID.
struct FlowKey {
    peer: String,
    owner: FlowOwner,
}

enum FlowOwner {
    Provided { service: String, endpoint: String },
    Entry(String),
}

pub(super) enum FlowScope<'a> {
    All,
    Peer(&'a str),
    Entry(&'a str),
    ProvidedService {
        service: &'a str,
        peer: Option<&'a str>,
    },
    ProvidedEndpoint(&'a str),
}

impl FlowScope<'_> {
    fn includes(&self, key: &FlowKey) -> bool {
        match (self, &key.owner) {
            (Self::All, _) => true,
            (Self::Peer(id), _) => *id == key.peer,
            (Self::Entry(id), FlowOwner::Entry(entry)) => id == entry,
            (Self::ProvidedService { service, peer }, FlowOwner::Provided { service: id, .. }) => {
                service == id && peer.is_none_or(|peer| peer == key.peer)
            }
            (Self::ProvidedEndpoint(id), FlowOwner::Provided { endpoint, .. }) => id == endpoint,
            _ => false,
        }
    }
}

struct Pending {
    key: FlowKey,
    cancellation: CancellationToken,
    created_at: i64,
}
struct Flow {
    key: FlowKey,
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

    pub(super) fn stop_flows(&mut self, scope: FlowScope<'_>) -> StoppingTasks {
        self.pending.retain(|_, pending| {
            let stop = scope.includes(&pending.key);
            if stop {
                pending.cancellation.cancel();
            }
            !stop
        });
        self.flows
            .extract_if(|_, flow| scope.includes(&flow.key))
            .map(|(_, flow)| {
                flow.cancellation.cancel();
                flow.task
            })
            .collect()
    }

    fn stop_all(&mut self) -> StoppingTasks {
        let mut tasks = self.stop_flows(FlowScope::All);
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
                    .map(|flow| flow.key.peer.clone())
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
        self.execute_and_drain(move |state| {
            Box::pin(async move {
                state.transport = transport;
                state.last_error = error;
                let tasks = if runtime == RuntimeState::Stopping {
                    state.stop_all()
                } else {
                    vec![]
                };
                state.runtime.send_replace(runtime);
                Ok(((), tasks))
            })
        })
        .await
    }

    pub async fn runtime_status(&self) -> Result<RuntimeStatus> {
        if self.inner.failed.load(Ordering::Acquire) {
            return Ok(RuntimeStatus {
                runtime: RuntimeState::Failed,
                last_error: Some(CoreError::internal()),
                lan_discovery_active: false,
            });
        }
        self.execute(|state| {
            Box::pin(async move {
                state.prune();
                Ok(RuntimeStatus {
                    runtime: state.runtime.borrow().clone(),
                    last_error: state.last_error.clone(),
                    lan_discovery_active: state
                        .transport
                        .as_ref()
                        .is_some_and(TransportRuntime::lan_discovery_active),
                })
            })
        })
        .await
    }

    pub async fn snapshot(&self) -> Result<NodeView> {
        if self.inner.failed.load(Ordering::Acquire) {
            return Ok(NodeView {
                device_id: self.device_id(),
                name: "Locall".into(),
                version: env!("CARGO_PKG_VERSION").into(),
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
                .filter(|entry| entry.requested())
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
                                "SELECT DISTINCT peer_id FROM entries WHERE enabled AND service_enabled",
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
                            version: env!("CARGO_PKG_VERSION").into(),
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

    // Cancel under the same queue as admission. Wait outside the queue, before
    // reporting success, so callers can immediately reuse the released ports.
    pub(super) async fn execute_and_drain<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(&'a mut State) -> BoxFuture<'a, Result<(T, StoppingTasks)>>
            + Send
            + 'static,
    {
        let (value, tasks) = self.execute(operation).await?;
        drain(tasks).await;
        Ok(value)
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
                if state.pending.len() >= 128 || state.flows.len() >= MAX_FLOWS {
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
                        key: FlowKey {
                            peer: peer.clone(),
                            owner: FlowOwner::Provided {
                                service: service.clone(),
                                endpoint: endpoint.clone(),
                            },
                        },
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
                let pending = match state.pending.entry(permit.id.clone()) {
                    Occupied(pending) if !permit.cancellation.is_cancelled() => pending,
                    _ => {
                        return Err(CoreError::new(
                            "GRANT_STALE",
                            "Access expired. Reconnect to the service",
                        ));
                    }
                };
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
                if state.flows.len() >= MAX_FLOWS {
                    return Err(CoreError::new("RESOURCE_LIMIT", "Connection limit reached"));
                }
                let (id, pending) = pending.remove_entry();
                let flow = supervise_flow(id.clone(), pending.key, pending.cancellation, task);
                state.flows.insert(id.clone(), flow);
                Ok(id)
            })
        })
        .await
    }

    pub(super) async fn spawn_outgoing_flow<F>(&self, entry: &Arc<Entry>, task: F) -> bool
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let binding = entry.clone();
        let node = self.clone();
        let registered = self
            .execute(move |state| {
                Box::pin(async move {
                    ensure_running(state)?;
                    // Pause, rebind and unpair remove the listener on this same queue.
                    if state.active_listener(&binding).is_none() {
                        return Ok(false);
                    }
                    state.prune();
                    if state.flows.len() >= MAX_FLOWS {
                        return Err(CoreError::new("RESOURCE_LIMIT", "Connection limit reached"));
                    }
                    let id = uuid::Uuid::new_v4().to_string();
                    let key = FlowKey {
                        peer: binding.peer_id.clone(),
                        owner: FlowOwner::Entry(binding.id.clone()),
                    };
                    let forward = Box::pin(async move {
                        let result = task.await;
                        if let Err(error) = &result {
                            node.record_entry_error(&binding, Some(error.clone())).await;
                        }
                        result
                    });
                    let flow = supervise_flow(id.clone(), key, CancellationToken::new(), forward);
                    state.flows.insert(id, flow);
                    Ok(true)
                })
            })
            .await;
        match registered {
            Ok(started) => started,
            Err(error) => {
                self.record_entry_error(entry, Some(error)).await;
                false
            }
        }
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
    key: FlowKey,
    cancellation: CancellationToken,
    task: BoxFuture<'static, Result<()>>,
) -> Flow {
    let cancel = cancellation.clone();
    let task = AbortOnDropHandle::new(tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {}
            result = task => if let Err(error) = result {
                tracing::debug!(flow_id = %id, code = %error.code, "forwarding flow ended");
            }
        }
    }));
    Flow {
        key,
        cancellation,
        task,
    }
}
