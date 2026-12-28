//! Coalesce explicit refreshes, change notifications and maintenance per peer.
use std::{collections::HashSet, sync::Arc};

use futures_util::{StreamExt, stream};
use tokio::time::{Instant, timeout};

use super::{DirectoryRefresh, Peer};
use crate::{
    CoreError, Node, Result,
    protocol::{Request, Response},
    transport::{CONNECT_WAIT, TransportRuntime, control},
};

impl TransportRuntime {
    pub(crate) fn announce_change(&self, node: Node, changed_peer: Option<String>) {
        let runtime = self.clone();
        self.spawn(async move {
            let peers = runtime.peers.connected_peers(changed_peer.as_deref()).await;
            stream::iter(peers)
                .for_each_concurrent(8, |peer| {
                    let runtime = runtime.clone();
                    let node = node.clone();
                    async move {
                        if node
                            .require_paired_peer(&peer.remote_id().to_string())
                            .await
                            .is_ok()
                        {
                            let _ = timeout(
                                CONNECT_WAIT,
                                runtime.request_on(&node, &peer, Request::DirectoryChanged),
                            )
                            .await;
                        }
                    }
                })
                .await;
        });
    }

    pub(in crate::transport) async fn peer_directory_changed(
        &self,
        node: &Node,
        id: &str,
    ) -> Result<()> {
        node.require_paired_peer(id).await?;
        let peer = self.peers.get(id).await;
        peer.invalidate_directory().await;
        // Refresh even a first grant or a paused entry without adding a keepalive.
        self.schedule_directory(node, id.to_owned(), peer);
        Ok(())
    }

    pub(crate) async fn refresh_peer_services(
        &self,
        node: &Node,
        id: &str,
        force: bool,
    ) -> Result<()> {
        let peer = self.peers.get(id).await;
        let requested = Instant::now();
        let mut refresh = peer.refresh.lock().await;
        if let Some((finished, result)) = &*refresh
            && *finished >= requested
        {
            return result.clone();
        }
        self.refresh_peer_locked(node, id, &peer, force, &mut refresh)
            .await
    }

    async fn refresh_peer_locked(
        &self,
        node: &Node,
        id: &str,
        peer: &Peer,
        force: bool,
        refresh: &mut DirectoryRefresh,
    ) -> Result<()> {
        if !force && !peer.refresh_due().await {
            return Ok(());
        }
        let _slot = tokio::select! {
            _ = self.cancellation.cancelled() => return Err(CoreError::new("CORE_STOPPED", "Forwarding stopped")),
            permit = self.peers.directory_slots.acquire() => permit.map_err(|_| CoreError::internal())?,
        };
        let started = Instant::now();
        let result = async {
            match self.request(node, id, Request::ListServices).await? {
                Response::Services(services) => node.set_remote_services(id, services).await,
                _ => Err(control::incompatible()),
            }
        }
        .await;
        peer.refreshed(result.as_ref().err(), started.elapsed())
            .await;
        if result.is_ok() {
            node.clear_peer_connection_errors(id).await?;
            self.peers.wake.notify_one();
        }
        *refresh = Some((Instant::now(), result.clone()));
        result
    }

    pub(in crate::transport) async fn maintain_peers(&self, node: &Node) -> Result<()> {
        let entries = node.listening_entries(self).await?;
        self.maintain_services(node, &entries);
        let known = node.visible_peer_ids().await?;
        let wanted = entries
            .into_iter()
            // Keep the directory fresh while the provider is paused so we see its return.
            .filter(|e| e.requested() && known.contains(&e.peer_id))
            .map(|e| e.peer_id)
            .collect::<HashSet<_>>();
        let mut protected = node.active_peers().await?;
        protected.extend(wanted.iter().cloned());
        protected.extend(
            node.pairings(crate::node::PairingScope::Pending)
                .await?
                .into_iter()
                .map(|p| p.peer_id),
        );
        self.peers.expire_idle(&protected, &known).await;
        for id in wanted {
            let peer = self.peers.get(&id).await;
            if peer.refresh_due().await {
                self.schedule_directory(node, id, peer);
            }
        }
        Ok(())
    }

    fn schedule_directory(&self, node: &Node, id: String, peer: Arc<Peer>) {
        let Ok(mut refresh) = peer.refresh.clone().try_lock_owned() else {
            return;
        };
        let runtime = self.clone();
        let node = node.clone();
        self.spawn(async move {
            let _ = runtime
                .refresh_peer_locked(&node, &id, &peer, false, &mut refresh)
                .await;
        });
    }
}
