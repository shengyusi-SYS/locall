//! Serialize endpoint changes across the host, management clients and network callbacks.
use std::time::Duration;

use tokio::{
    sync::OwnedRwLockWriteGuard,
    time::{MissedTickBehavior, interval},
};

use super::TransportRuntime;
use crate::{CoreError, Node, Result, RuntimeState, Settings, UpdateSettings, network::Network};

impl Node {
    // Take the lock in caller order. Once admitted, the node owns the guard and
    // completes the operation even if the caller drops its JoinHandle.
    pub(super) async fn with_runtime<T, F>(
        &self,
        run: impl FnOnce(Node, OwnedRwLockWriteGuard<Option<TransportRuntime>>) -> F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let current = self.inner.runtime.clone().write_owned().await;
        tokio::spawn(run(self.clone(), current))
            .await
            .map_err(|error| {
                tracing::error!(%error, "runtime transition failed");
                CoreError::internal()
            })?
    }

    pub async fn start_runtime(&self) -> Result<()> {
        self.with_runtime(|node, mut current| async move {
            node.activate(&mut current, node.settings().await?).await
        })
        .await
    }

    pub async fn stop_runtime(&self) -> Result<()> {
        self.with_runtime(|node, mut current| async move { node.deactivate(&mut current).await })
            .await
    }

    pub async fn restart_runtime(&self) -> Result<()> {
        self.with_runtime(|node, mut current| async move {
            node.deactivate(&mut current).await?;
            node.apply_saved(&mut current, node.settings().await?).await
        })
        .await
    }

    pub async fn set_keep_running(&self, enabled: bool) -> Result<()> {
        self.apply_runtime_settings(UpdateSettings {
            keep_running: Some(enabled),
            ..Default::default()
        })
        .await
        .map(|_| ())
    }

    /// Persist and act on a host's run request in the same operation.
    pub async fn apply_runtime_settings(&self, update: UpdateSettings) -> Result<Settings> {
        let interfaces = update.interfaces(self).await;
        self.with_runtime(move |node, mut current| async move {
            let saved = node.store_settings(update, interfaces).await?;
            node.apply_saved(&mut current, saved.clone()).await?;
            Ok(saved)
        })
        .await
    }

    pub async fn reconcile_runtime(&self) -> Result<()> {
        self.with_runtime(|node, mut current| async move {
            node.apply_saved(&mut current, node.settings().await?).await
        })
        .await
    }

    pub(super) async fn apply_saved(
        &self,
        current: &mut Option<TransportRuntime>,
        settings: Settings,
    ) -> Result<()> {
        if settings.keep_running {
            self.activate(current, settings).await
        } else {
            self.deactivate(current).await
        }
    }

    async fn activate(
        &self,
        current: &mut Option<TransportRuntime>,
        settings: Settings,
    ) -> Result<()> {
        if current.is_some() {
            return Ok(());
        }
        let Some(network) = Network::new(&settings).await else {
            return self.wait_for_network().await;
        };
        self.set_runtime_state(RuntimeState::Starting, None).await?;
        let runtime = match TransportRuntime::bind(self, settings, network).await {
            Ok(runtime) => runtime,
            Err(error) => {
                self.set_runtime_state(RuntimeState::Failed, Some(error.clone()))
                    .await?;
                return Err(error);
            }
        };
        runtime.start_tcp_listener(false).await;
        runtime.start_discovery();
        runtime.start_probes();
        runtime.watch_relay_access();
        self.watch_network(&runtime);
        *current = Some(runtime.clone());
        self.publish_runtime(RuntimeState::Running, None, Some(runtime.clone()))
            .await?;
        runtime.start_workers(self);
        self.listening_entries(&runtime).await?;
        Ok(())
    }

    async fn deactivate(&self, current: &mut Option<TransportRuntime>) -> Result<()> {
        if let Some(runtime) = current.take() {
            self.shutdown(runtime).await?;
        }
        if *self.inner.runtime_state.borrow() != RuntimeState::Stopped {
            self.set_runtime_state(RuntimeState::Stopped, None).await?;
        }
        Ok(())
    }

    pub(super) async fn shutdown(&self, runtime: TransportRuntime) -> Result<()> {
        let stopped = self.set_runtime_state(RuntimeState::Stopping, None).await;
        // A control stream can finish before iroh has sent the last close frame.
        let _carriers = runtime.peers.retain_carriers().await;
        runtime.endpoint.close().await;
        runtime.cancellation.cancel();
        runtime.tasks.close();
        runtime.tasks.wait().await;
        stopped
    }
}

impl TransportRuntime {
    fn start_workers(&self, owner: &Node) {
        let receiver = self.clone();
        let node = owner.clone();
        self.spawn(async move {
            receiver.accept_connections(node).await;
        });
        let background = self.clone();
        let node = owner.clone();
        self.spawn(async move {
            let mut tick = interval(Duration::from_secs(1));
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                background.synchronize(&node).await;
            }
        });
        let background = self.clone();
        let node = owner.clone();
        self.spawn(async move {
            let mut tick = interval(Duration::from_secs(5));
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut routes = Default::default();
            loop {
                tokio::select! { _ = tick.tick() => {}, _ = background.peers.wake.notified() => {} }
                if let Err(error) = background.maintain_peers(&node).await {
                    tracing::warn!(code = %error.code, "peer maintenance failed");
                }
                background.check_tcp_routes(&mut routes).await;
            }
        });
        if crate::node::programs::SUPPORTED {
            let node = owner.clone();
            self.spawn(async move {
                let mut tick = interval(Duration::from_secs(1));
                tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    if let Err(error) = node.refresh_program_targets().await {
                        tracing::debug!(code = %error.code, "program target refresh failed");
                    }
                }
            });
        }
    }
}
