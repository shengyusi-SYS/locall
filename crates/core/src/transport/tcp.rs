mod attempt;
mod bootstrap;
mod candidates;
mod fixed;
mod negotiation;
mod progress;
mod punch;

use bytes::BytesMut;
use iroh::{
    Endpoint, EndpointId,
    endpoint::{Connection, RecvStream, SendStream, transports::CustomAddr},
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::{
    sync::{Mutex, MutexGuard, watch},
    time::Instant,
};

use super::{
    CONNECT_WAIT, TransportRuntime,
    carrier::{Origin, Port, Socket, SocketPath},
    peers::DIRECTORY_INTERVAL,
    send_control, tcp_link_unavailable,
};
use crate::{Node, TcpSource, protocol::Response};
pub(super) use attempt::signal_timeout;
pub(super) use bootstrap::Listener;
pub(super) use negotiation::Handshake;
use progress::{Attempt, Progress};

/// A subscriber keeps the peer's carrier alive and follows route changes.
pub(super) type TcpSubscription = watch::Receiver<Option<SocketPath>>;

// A fixed dial can precede the candidate exchange, sync and socket race.
// Only an explicit TCP preparation waits for all three and path validation.
pub(super) const PREPARE_WAIT: std::time::Duration = CONNECT_WAIT.saturating_mul(4);

#[derive(Default)]
pub(super) struct TcpPeer {
    attempt: Mutex<Option<Instant>>,
    retry_requested: AtomicBool,
    changed: watch::Sender<()>,
    route: watch::Sender<Option<SocketPath>>,
    bootstrap: Mutex<()>,
    progress: watch::Sender<Option<Progress>>,
}

impl TcpPeer {
    // An attempt can hold the lock for the lifetime of the carrier. A request
    // arriving while it runs must outlive any delay written by that attempt.
    pub(super) fn retry_now(&self) {
        self.retry_requested.store(true, Ordering::Release);
    }

    fn dial_slot(&self) -> Option<MutexGuard<'_, Option<Instant>>> {
        let mut retry = self.attempt.try_lock().ok()?;
        if self.retry_requested.swap(false, Ordering::AcqRel) {
            *retry = None;
        }
        if retry.is_some_and(|at| at > Instant::now()) {
            return None;
        }
        Some(retry)
    }

    async fn accept_offer(
        &self,
        node: &Node,
        endpoint: &Endpoint,
        id: EndpointId,
    ) -> crate::Result<MutexGuard<'_, Option<Instant>>> {
        if id >= endpoint.id() || !self.wanted() || self.active() {
            return Err(tcp_link_unavailable());
        }
        node.require_paired_peer(&id.to_string()).await?;
        // A fixed address on this side may still be resolving or dialing.
        // Let it finish before accepting the coordinated fallback. Rejecting
        // the offer here would discard a valid path when that address fails.
        let slot = tokio::time::timeout(CONNECT_WAIT / 2, self.attempt.lock())
            .await
            .map_err(|_| tcp_link_unavailable())?;
        if self.active() || !self.wanted() {
            return Err(tcp_link_unavailable());
        }
        Ok(slot)
    }

    pub(super) fn socket_addrs(&self, remote: &CustomAddr) -> Option<(IpAddr, SocketAddr)> {
        self.route
            .borrow()
            .as_ref()
            .filter(|route| route.remote == *remote)
            .map(|route| (route.local_addr.ip(), route.peer_addr))
    }

    pub(super) fn active(&self) -> bool {
        self.route.borrow().is_some()
    }

    pub(super) fn publish(&self, route: SocketPath) {
        // A second authenticated control connection can carry its own
        // packets, but must not move running services off a healthy carrier.
        self.route.send_if_modified(|current| {
            if current.is_some() {
                return false;
            }
            self.ready(&route);
            *current = Some(route);
            true
        });
    }

    async fn retire(&self, endpoint: &Endpoint, id: iroh::EndpointId, remote: CustomAddr) {
        self.route.send_if_modified(|current| {
            if current.as_ref().is_some_and(|route| route.remote == remote) {
                self.progress.send_replace(None);
                *current = None;
                true
            } else {
                false
            }
        });
        endpoint.retire_custom_path(id, remote).await;
    }

    pub(super) fn subscribe(&self) -> TcpSubscription {
        self.route.subscribe()
    }

    fn wanted(&self) -> bool {
        self.route.receiver_count() != 0
    }
}

impl TransportRuntime {
    pub(super) fn maybe_connect_tcp(&self, node: &Node, peer_id: EndpointId, ipv6: Option<bool>) {
        let (node, runtime) = (node.clone(), self.clone());
        self.spawn(async move {
            let id = peer_id.to_string();
            let peer = runtime.peers.get(&id).await;
            let tcp = &peer.tcp;
            if !tcp.wanted() || tcp.active() || tcp.dial_slot().is_none() {
                return;
            }
            // The answering side must stay available for an incoming offer
            // while looking up whether it has its own way to dial.
            let offerer = runtime.endpoint.id() < peer_id;
            let mut addresses = tcp.changed.subscribe();
            let Ok(fixed) = node.dial_addresses(peer_id).await else {
                return;
            };
            if !offerer && fixed.is_empty() {
                return;
            }
            let Some(mut attempt) = tcp.dial_slot() else {
                return;
            };
            if tcp.active() || addresses.has_changed().unwrap_or(false) {
                return;
            }
            let connect = async {
                node.require_paired_peer(&id)
                    .await
                    .map_err(io::Error::other)?;
                if !fixed.is_empty() {
                    let result = runtime
                        .try_fixed_tcp(&node, peer_id, tcp, fixed, ipv6)
                        .await;
                    if result.is_ok() || !offerer {
                        return result.map(|_| None);
                    }
                }
                let attempt = Attempt::begin(tcp, TcpSource::Negotiated, ipv6);
                let connection = runtime
                    .connection(&node, &id)
                    .await
                    .map_err(io::Error::other)?;
                if tcp.active() {
                    return Ok(None);
                }
                Handshake::peer(&runtime, &connection, &node, attempt)
                    .offer()
                    .await
                    .map(Some)
            };
            let result = tokio::select! {
                _ = addresses.changed() => return,
                result = connect => result,
            };
            match result {
                Ok(Some(port)) => {
                    if let Err(error) = tcp.hold(&runtime.endpoint, peer_id, port).await {
                        tracing::debug!(peer = %id, %error, "TCP carrier closed");
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tcp.failed();
                    *attempt = Some(Instant::now() + DIRECTORY_INTERVAL);
                    tracing::debug!(peer = %id, %error, "TCP link attempt ended");
                }
            }
        });
    }

    pub(super) async fn answer_tcp(
        &self,
        node: &Node,
        connection: &Connection,
        tcp: &TcpPeer,
        (candidates, nonce, ipv6): (Vec<SocketAddr>, [u8; 16], Option<bool>),
        (mut send, recv, prefix): (SendStream, RecvStream, BytesMut),
    ) {
        let id = connection.remote_id();
        let _attempt = match tcp.accept_offer(node, &self.endpoint, id).await {
            Ok(attempt) => attempt,
            Err(error) => {
                let _ = send_control(node, &mut send, Response::Error(error)).await;
                let _ = send.finish();
                return;
            }
        };
        let mut changed = tcp.changed.subscribe();
        let attempt = Attempt::begin(tcp, TcpSource::Negotiated, ipv6);
        let handshake = Handshake::peer(self, connection, node, attempt);
        let result = tokio::select! {
            _ = changed.changed() => return,
            result = handshake.answer((candidates, nonce), (send, recv, prefix)) => result,
        };
        match result {
            Ok(port) => {
                if let Err(error) = tcp.hold(&self.endpoint, id, port).await {
                    tracing::debug!(peer = %id, %error, "TCP carrier closed");
                }
            }
            Err(error) => {
                tcp.failed();
                tracing::debug!(peer = %id, %error, "TCP link attempt ended");
            }
        }
    }
}

impl TcpPeer {
    async fn hold(&self, endpoint: &Endpoint, id: EndpointId, port: Port) -> io::Result<()> {
        let remote = port.path.remote.clone();
        self.publish(port.path);
        let result = tokio::select! {
            result = port.pump => result,
            _ = self.route.closed() => Ok(()),
        };
        self.retire(endpoint, id, remote).await;
        result
    }
}

#[test]
fn retry_during_an_attempt_takes_precedence_over_its_failure_delay() {
    let peer = TcpPeer::default();
    let fail = |mut slot: MutexGuard<'_, Option<Instant>>| {
        *slot = Some(Instant::now() + DIRECTORY_INTERVAL);
    };
    let attempt = peer.dial_slot().unwrap();
    peer.retry_now();
    assert!(peer.dial_slot().is_none());
    fail(attempt);
    fail(peer.dial_slot().unwrap());
    assert!(peer.dial_slot().is_none());
    peer.retry_now();
    assert!(peer.dial_slot().is_some());
}
