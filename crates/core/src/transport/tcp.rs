//! TCP carriers are shared by peer. A dial owns the lock only until publication.
//! Services retain just the sockets over which they have an open QUIC path.
mod acquire;
mod addresses;
mod attempt;
mod bootstrap;
mod candidates;
mod direct;
mod fixed;
mod hints;
mod negotiation;
mod progress;
mod punch;

use bytes::BytesMut;
use iroh::{
    Endpoint, EndpointId, TransportAddr,
    endpoint::{Connection, PathId, RecvStream, SendStream, transports::CustomAddr},
};
use std::{net::SocketAddr, sync::Arc};
use tokio::{
    sync::{Mutex, oneshot, watch},
    time::Instant,
};

use super::{
    CONNECT_WAIT, TransportRuntime,
    carrier::{Origin, Port, Socket, SocketPath},
    send_control, tcp_link_unavailable,
};
use crate::{Node, TcpAttempt, network::Network, protocol::Response};
pub(super) use acquire::{Acquisition, Opening};
pub(super) use attempt::{elapsed_ms, retired, signal_timeout};
pub(super) use bootstrap::Listener;
pub(super) use negotiation::Handshake;
use progress::{Attempt, Progress, Round};

pub(super) const PREPARE_WAIT: std::time::Duration = CONNECT_WAIT.saturating_mul(4);

#[derive(Default)]
pub(super) struct TcpPeer {
    dial: Mutex<()>,
    request: Mutex<()>,
    changed: watch::Sender<()>,
    routes: watch::Sender<Vec<Arc<Channel>>>,
    bootstrap: Mutex<()>,
    progress: watch::Sender<Option<Progress>>,
}

#[derive(Debug)]
pub(super) struct Channel {
    // Punches use the nonce agreed on the authenticated stream. A bootstrap
    // uses the authenticated QUIC connection and path, never a local CustomAddr.
    id: [u8; 16],
    pub(super) path: SocketPath,
    report: TcpAttempt,
    users: watch::Sender<()>,
    opened: Instant,
}

impl Channel {
    fn new(id: [u8; 16], report: TcpAttempt, path: SocketPath) -> Arc<Self> {
        Arc::new(Self {
            id,
            path,
            report,
            users: watch::Sender::default(),
            opened: Instant::now(),
        })
    }

    pub(super) fn hold(&self) -> watch::Receiver<()> {
        self.users.subscribe()
    }

    fn matches(&self, ipv6: Option<bool>) -> bool {
        ipv6.is_none_or(|v6| self.path.peer_addr.is_ipv6() == v6)
    }

    async fn unused(&self) {
        // Leave the first client time to validate and publish its path.
        tokio::time::sleep_until(self.opened + CONNECT_WAIT).await;
        self.users.closed().await;
    }
}

pub(super) struct TcpSubscription {
    routes: watch::Receiver<Vec<Arc<Channel>>>,
    users: Vec<watch::Receiver<()>>,
}

impl TcpSubscription {
    pub(super) async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.routes.changed().await
    }

    pub(super) fn track(&mut self, conn: &Connection) -> Vec<PathId> {
        let paths = conn.paths();
        let routes = self.routes.borrow_and_update();
        let mut ids = Vec::new();
        self.users = paths
            .iter()
            .filter_map(|p| {
                let TransportAddr::Custom(remote) = p.remote_addr() else {
                    return None;
                };
                let channel = routes.iter().find(|c| &c.path.remote == remote)?;
                ids.push(p.id());
                Some(channel.users.subscribe())
            })
            .collect();
        ids
    }
}

impl TcpPeer {
    pub(super) fn subscribe(&self) -> TcpSubscription {
        TcpSubscription {
            routes: self.routes.subscribe(),
            users: Vec::new(),
        }
    }

    pub(super) fn retain(&self) -> TcpSubscription {
        let mut sub = self.subscribe();
        sub.users = self
            .routes
            .borrow()
            .iter()
            .map(|c| c.users.subscribe())
            .collect();
        sub
    }

    pub(super) fn socket_addrs(&self, remote: &CustomAddr) -> Option<(SocketAddr, SocketAddr)> {
        self.routes
            .borrow()
            .iter()
            .find(|c| c.path.remote == *remote)
            .map(|c| (c.path.local_addr, c.path.peer_addr))
    }

    pub(super) fn active(&self) -> bool {
        !self.routes.borrow().is_empty()
    }

    fn latest(&self, ipv6: Option<bool>) -> Option<Arc<Channel>> {
        self.routes
            .borrow()
            .iter()
            .rev()
            .find(|c| c.matches(ipv6))
            .cloned()
    }

    pub(super) fn publish_bootstrap(
        &self,
        network: &Network,
        path: SocketPath,
        token: [u8; 16],
        peer: EndpointId,
        authenticated: oneshot::Sender<(EndpointId, Arc<Channel>)>,
    ) {
        let channel = Channel::new(token, TcpAttempt::ready(&path, network), path);
        let ready = channel.report.clone();
        if self.routes.send_if_modified(|routes| {
            if authenticated.send((peer, channel.clone())).is_err() {
                return false;
            }
            routes.push(channel);
            true
        }) {
            self.record_bootstrap(ready);
        }
    }

    fn publish(&self, network: &Network, path: SocketPath, id: [u8; 16]) -> Arc<Channel> {
        let report = self.complete_round(TcpAttempt::ready(&path, network), id);
        let channel = Channel::new(id, report, path);
        self.routes
            .send_modify(|routes| routes.push(channel.clone()));
        channel
    }

    async fn retire(&self, endpoint: &Endpoint, id: EndpointId, remote: CustomAddr) {
        self.routes
            .send_modify(|routes| routes.retain(|c| c.path.remote != remote));
        endpoint.retire_custom_path(id, remote).await;
    }

    fn find(&self, id: [u8; 16], ipv6: Option<bool>) -> Option<Arc<Channel>> {
        self.routes
            .borrow()
            .iter()
            .find(|c| c.id == id && c.matches(ipv6))
            .cloned()
    }

    pub(super) fn invalidate(&self) {
        self.changed.send_replace(());
        self.progress.send_replace(None);
    }

    pub(super) fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }
}

impl TransportRuntime {
    fn run_tcp(
        &self,
        peer: &Arc<TcpPeer>,
        id: EndpointId,
        port: Port,
        nonce: [u8; 16],
    ) -> Arc<Channel> {
        let channel = peer.publish(&self.network, port.path, nonce);
        let (ch, peer, endpoint) = (channel.clone(), peer.clone(), self.endpoint.clone());
        self.spawn(async move {
            tokio::select! {
                result = port.pump => if let Err(error) = result {
                    tracing::debug!(peer = %id, %error, "TCP carrier closed");
                },
                _ = ch.unused() => (),
            }
            peer.retire(&endpoint, id, ch.path.remote.clone()).await;
        });
        channel
    }

    pub(super) async fn answer_tcp(
        &self,
        node: &Node,
        connection: &Connection,
        tcp: &Arc<TcpPeer>,
        (targets, nonce, ipv6): (crate::protocol::TcpTargets, [u8; 16], Option<bool>),
        (mut send, recv, prefix): (SendStream, RecvStream, BytesMut),
    ) {
        let id = connection.remote_id();
        let admit = if id >= self.endpoint.id() || tcp.routes.receiver_count() == 0 {
            Err(tcp_link_unavailable())
        } else {
            node.require_paired_peer(&id.to_string()).await.map(|_| ())
        };
        if let Err(error) = admit {
            let _ = send_control(node, &mut send, Response::Error(error)).await;
            let _ = send.finish();
            return;
        }
        let mut changed = tcp.changes();
        let round = Round::begin(tcp, nonce, ipv6).await;
        let handshake = Handshake::peer(self, connection, node, round.attempt());
        let result = tokio::select! {
            _ = changed.changed() => return,
            result = handshake.answer((targets, nonce), (send, recv, prefix)) => result,
        };
        match result {
            Ok(port) => {
                self.run_tcp(tcp, id, port, nonce);
            }
            Err(error) => {
                round.failed(&error);
                tracing::debug!(peer = %id, %error, "TCP link attempt ended");
            }
        }
    }
}
