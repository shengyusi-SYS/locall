//! Host callbacks change application bindings. iroh owns socket migration,
//! QUIC path validation and the network epoch that refreshes probes.
use super::TransportRuntime;
use crate::{Node, Result, RuntimeState, network::Change};
use iroh::Watcher;

impl Node {
    pub async fn network_changed(&self) {
        if let Err(error) = self.refresh_network(true).await {
            tracing::warn!(code = %error.code, "Could not refresh network");
        }
    }

    pub async fn reprobe_links(&self) -> Result<()> {
        self.refresh_network(true).await?;
        self.transport().await?.retry_rejected_relays().await
    }

    async fn refresh_network(&self, notify: bool) -> Result<()> {
        self.with_runtime(move |node, mut current| async move {
            if let Some(runtime) = current.as_ref() {
                let change = runtime.network.refresh().await;
                if change == Change::Unavailable {
                    node.shutdown(current.take().unwrap()).await?;
                    return node.wait_for_network().await;
                }
                runtime.apply_network_change(change, notify).await;
            } else if notify
                && matches!(
                    *node.inner.runtime_state.borrow(),
                    RuntimeState::Waiting | RuntimeState::Failed
                )
            {
                node.apply_saved(&mut current, node.settings().await?)
                    .await?;
            }
            Ok(())
        })
        .await
    }

    // This observer may park the node when its last allowed interface goes
    // away. It must neither own the endpoint nor wait on its own shutdown.
    pub(super) fn watch_network(&self, runtime: &TransportRuntime) {
        let mut epoch = runtime.endpoint.network_epoch();
        let inner = std::sync::Arc::downgrade(&self.inner);
        let stop = runtime.cancellation.clone();
        tokio::spawn(async move {
            while let Some(Ok(_)) = stop.run_until_cancelled(epoch.updated()).await {
                let Some(inner) = inner.upgrade() else { break };
                if let Err(error) = (Node { inner }).refresh_network(false).await {
                    tracing::warn!(code = %error.code, "Could not refresh network");
                }
            }
        });
    }

    pub(super) async fn wait_for_network(&self) -> Result<()> {
        if *self.inner.runtime_state.borrow() == RuntimeState::Waiting {
            return Ok(());
        }
        self.set_runtime_state(RuntimeState::Waiting, None).await?;
        // Android continues to send NetworkCallbacks while parked. A pinned
        // desktop interface has no endpoint left to observe its return.
        #[cfg(not(target_os = "android"))]
        self.watch_for_return();
        Ok(())
    }

    #[cfg(not(target_os = "android"))]
    fn watch_for_return(&self) {
        let inner = std::sync::Arc::downgrade(&self.inner);
        let mut state = self.runtime_states();
        state.mark_unchanged();
        tokio::spawn(async move {
            let monitor = match netwatch::netmon::Monitor::new().await {
                Ok(monitor) => monitor,
                Err(error) => {
                    tracing::warn!(%error, "Could not watch for the selected interface");
                    return;
                }
            };
            let mut interfaces = monitor.interface_state();
            // Check once after subscribing in case the interface is already back.
            while matches!(state.has_changed(), Ok(false)) {
                let Some(inner) = inner.upgrade() else { break };
                if let Err(error) = (Node { inner }).refresh_network(true).await {
                    tracing::warn!(code = %error.code, "Could not resume forwarding");
                    break;
                }
                tokio::select! {
                    _ = state.changed() => break,
                    result = interfaces.updated() => if result.is_err() { break },
                }
            }
        });
    }
}

impl TransportRuntime {
    pub(super) async fn apply_network_change(&self, change: Change, notify: bool) {
        let changed = change != Change::Unchanged;
        if changed {
            self.carrier.refresh(&self.network);
            if change == Change::Rebind {
                self.endpoint.rebind_network().await;
            }
            self.start_tcp_listener(change == Change::Rebind).await;
            self.discovery.restart();
            self.services.refresh_routes(&self.infrastructure.tracker);
        } else if notify {
            if self.tcp_listener_status().1.is_some() {
                self.start_tcp_listener(false).await;
            }
            if !self.discovery.available() && self.settings.lan_discovery {
                self.discovery.restart();
            }
        } else {
            return;
        }
        self.peers.reset_delays(changed).await;
        if notify && (changed || !self.network.constrained()) {
            self.endpoint.network_change().await;
        }
    }
}
