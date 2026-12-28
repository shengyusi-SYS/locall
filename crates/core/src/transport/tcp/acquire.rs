//! A local request only queues if it needs a new carrier. Inbound requests
//! never take the local turn, so either device can start a check.
use iroh::EndpointId;
use std::{io, sync::Arc};
use tokio::sync::{MutexGuard, watch};

use super::{Channel, Handshake, Node, Progress, Round, TcpPeer, TransportRuntime, attempt};
use crate::{
    CoreError, Result, TcpAttempt,
    protocol::{TcpPlan, TcpRequest},
};

type DialResult = std::result::Result<Arc<Channel>, (CoreError, Option<Box<TcpAttempt>>)>;

pub(in crate::transport) struct Acquisition<'a> {
    peer: &'a Arc<TcpPeer>,
    pub(in crate::transport) request: TcpRequest,
    _turn: Option<MutexGuard<'a, ()>>,
}

/// A service can observe only the dial it negotiated, never another
/// service's attempt or a later bootstrap on the same peer.
pub(in crate::transport) struct Opening {
    nonce: [u8; 16],
    progress: watch::Receiver<Option<Progress>>,
}

impl Opening {
    pub(in crate::transport) fn snapshot(&self) -> Option<TcpAttempt> {
        self.progress
            .borrow()
            .as_ref()
            .filter(|p| p.nonce == Some(self.nonce))
            .map(Progress::snapshot)
    }
}

impl TcpPeer {
    pub(in crate::transport) async fn reserve(
        self: &Arc<Self>,
        ipv6: Option<bool>,
        automatic: bool,
        planned: bool,
        stale: Option<[u8; 16]>,
    ) -> Acquisition<'_> {
        // A retry skips only the channel that failed. A replacement published
        // by another service can be reused without waiting for the dial lock.
        let available = || self.latest(ipv6).filter(|c| Some(c.id) != stale);
        let mut channel = available();
        let mut turn = None;
        if channel.is_none() {
            turn = Some(self.request.lock().await);
            // Another service may have installed the channel while we waited.
            channel = available();
        }
        let plan = planned.then(|| match channel {
            Some(channel) => TcpPlan::Reuse(channel.id),
            None => TcpPlan::Open(rand::random()),
        });
        Acquisition {
            peer: self,
            request: TcpRequest {
                ipv6,
                automatic,
                plan,
            },
            _turn: turn,
        }
    }

    pub(in crate::transport) fn accept(self: &Arc<Self>, request: TcpRequest) -> Acquisition<'_> {
        Acquisition {
            peer: self,
            request,
            _turn: None,
        }
    }

    // A control offer can arrive before the corresponding service request.
    async fn wait_for_channel(&self, request: TcpRequest) -> DialResult {
        let mut routes = self.routes.subscribe();
        let mut progress = self.progress.subscribe();
        let expected = match request.plan {
            Some(TcpPlan::Open(nonce)) => Some(nonce),
            _ => None,
        };
        loop {
            if let Some(channel) = routes
                .borrow_and_update()
                .iter()
                .rev()
                .find(|c| c.matches(request.ipv6) && expected.is_none_or(|id| c.id == id))
            {
                return Ok(channel.clone());
            }
            if let Some(p) = progress.borrow_and_update().as_ref()
                && expected.is_some()
                && p.nonce == expected
                && let Some(error) = &p.report.error
            {
                return Err((error.clone(), Some(Box::new(p.snapshot()))));
            }
            tokio::select! {
                _ = routes.changed() => (),
                _ = progress.changed() => (),
            }
        }
    }
}

impl<'a> Acquisition<'a> {
    pub(in crate::transport) fn opening(&self) -> Option<Opening> {
        let TcpPlan::Open(nonce) = self.request.plan? else {
            return None;
        };
        Some(Opening {
            nonce,
            progress: self.peer.progress.subscribe(),
        })
    }

    /// Consume the reservation at publication, before any service validation.
    pub(in crate::transport) async fn open(
        self,
        runtime: &TransportRuntime,
        node: &Node,
        id: EndpointId,
    ) -> (Result<Arc<Channel>>, TcpAttempt) {
        let TcpRequest { ipv6, plan, .. } = self.request;
        let channel = match plan {
            Some(TcpPlan::Reuse(key)) => Some(
                self.peer
                    .find(key, ipv6)
                    .ok_or_else(|| (attempt::retired(), None)),
            ),
            Some(TcpPlan::Open(_)) => None,
            None => self.peer.latest(ipv6).map(Ok),
        };
        let reused = channel.is_some();
        let result = match channel {
            Some(existing) => existing,
            // Only a fresh dial needs the socket race. Keep its future out
            // of every service's recovery, comparison and path-action state.
            None => Box::pin(self.dial(runtime, node, id)).await,
        };
        let (result, mut report) = match result {
            Ok(channel) => {
                let report = if reused {
                    TcpAttempt::ready(&channel.path, &runtime.network)
                } else {
                    channel.report.clone()
                };
                (Ok(channel), report)
            }
            Err((error, report)) => (
                Err(error),
                report
                    .map(|r| *r)
                    .unwrap_or_else(|| TcpAttempt::negotiating(ipv6)),
            ),
        };
        report.requested_ip_version = ipv6.map(super::super::links::ip_version);
        report.reused = reused;
        (result, report)
    }

    async fn dial(&self, runtime: &TransportRuntime, node: &Node, id: EndpointId) -> DialResult {
        let peer = self.peer;
        let mut changed = peer.changes();
        let operation = async {
            if runtime.endpoint.id() > id {
                return peer.wait_for_channel(self.request).await;
            }
            let nonce = match self.request.plan {
                Some(TcpPlan::Open(nonce)) => nonce,
                _ => rand::random(),
            };
            let round = Round::begin(peer, nonce, self.request.ipv6).await;
            let result = async {
                let conn = runtime
                    .connection(node, &id.to_string())
                    .await
                    .map_err(io::Error::other)?;
                Handshake::peer(runtime, &conn, node, round.attempt())
                    .offer_with(nonce)
                    .await
            }
            .await;
            let port = result.map_err(|e| round.failed(&e))?;
            Ok(runtime.run_tcp(peer, id, port, nonce))
        };
        tokio::select! {
            _ = changed.changed() => Err((attempt::retired(), None)),
            result = operation => result,
        }
    }
}
