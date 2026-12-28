mod client;
mod commit;
#[cfg(test)]
mod tests;

use std::io::Cursor;

use futures_util::future::join_all;
use iroh::endpoint::{RecvStream, SendStream};
use noq::StreamAffinity;
use tokio::{
    io::AsyncReadExt,
    sync::oneshot,
    time::{Instant, timeout, timeout_at},
};

use super::super::tcp;
use super::{
    CONNECT_WAIT, ConnectionPath, CoreError, Node, Response, Result, ServiceDirection,
    ServiceRequest, Session, TransportRuntime, measurement, peer_error, send_control,
};
use crate::{
    PathAction, PathProbe, PathResult, PathStrategy,
    protocol::{self, ClientPath, Envelope, PathChoice},
};

pub(super) fn excluded() -> CoreError {
    CoreError::new("PATH_EXCLUDED", "The service does not allow this path")
}

pub(super) fn unavailable() -> CoreError {
    CoreError::new("PATH_UNAVAILABLE", "The path is unavailable")
}

fn session_gone() -> CoreError {
    CoreError::new("PATH_SESSION_GONE", "Service connection changed")
}

impl PathProbe {
    // Five round trips over a congested relay can exceed the probe budget.
    // The same alternative must still win twice. Other errors are inconclusive.
    pub(super) fn comparable(&self, current: ConnectionPath) -> bool {
        self.rtt_ms.is_some()
            || (current == ConnectionPath::Relay
                && self
                    .error
                    .as_ref()
                    .is_some_and(|e| e.code == "PATH_PROBE_TIMEOUT"))
    }
}

impl Node {
    pub async fn path_action(&self, session_id: &str, action: PathAction) -> Result<PathResult> {
        let runtime = self.transport().await?;
        let _slot = runtime.check_slot()?;
        let (key, lease) = runtime
            .services
            .lease_by_session(session_id)
            .ok_or_else(session_gone)?;
        let session = lease.session.clone();
        let mut probes = Vec::new();
        let review = matches!(
            action,
            PathAction::Optimize | PathAction::Prefer { .. } | PathAction::Auto
        );
        let pin = matches!(action, PathAction::Pin { .. });
        let choice = match action {
            PathAction::Prefer { strategy } => Some(PathChoice::Prefer(strategy)),
            PathAction::Probe { path_id } => {
                probes.push(session.probe(self, path_id).await?);
                None
            }
            PathAction::Select { path_id } | PathAction::Pin { path_id } => {
                let probe = session.probe(self, path_id).await?;
                let id = probe.path_id.clone();
                probes.push(probe);
                Some(if pin {
                    PathChoice::Pin(id)
                } else {
                    PathChoice::Select(id)
                })
            }
            PathAction::TryUdp6
            | PathAction::TryUdp4
            | PathAction::TryUdpNew
            | PathAction::TryRelay => {
                let request = match action {
                    PathAction::TryUdp6 => ClientPath::Udp6,
                    PathAction::TryUdp4 => ClientPath::Udp4,
                    PathAction::TryUdpNew => ClientPath::UdpNew,
                    _ => ClientPath::Relay,
                };
                let id = runtime.client_path(self, &session, request, None).await?;
                probes.push(session.probe(self, id).await?);
                None
            }
            PathAction::TryTcp | PathAction::TryTcp4 | PathAction::TryTcp6 => {
                let ipv6 = match action {
                    PathAction::TryTcp6 => Some(true),
                    PathAction::TryTcp4 => Some(false),
                    _ => None,
                };
                probes.push(runtime.test_tcp(self, &session, ipv6).await?);
                None
            }
            PathAction::Optimize => {
                let preference = session.routing.preference();
                let strategy = preference.strategy;
                if strategy == PathStrategy::Bandwidth && session.automatic_route().is_some() {
                    Some(PathChoice::Optimize {
                        strategy,
                        path_id: None,
                    })
                } else {
                    runtime.prepare_candidates(self, &session).await;
                    probes = session.probe_paths(self, |_, _| true).await?;
                    session
                        .best_probe(strategy, &probes)
                        .filter(|_| {
                            preference.manual_id().is_none()
                                && session.routing.preference() == preference
                        })
                        .map(|id| PathChoice::Optimize {
                            strategy,
                            path_id: Some(id.to_string()),
                        })
                }
            }
            PathAction::Auto => Some(PathChoice::Auto),
        };
        if let Some(choice) = choice {
            if key.direction == ServiceDirection::Incoming {
                // Finish a provider-side change even if the dashboard disconnects
                // after the other peer has already accepted it.
                let (tx, rx) = oneshot::channel();
                let (owner, node) = (runtime.clone(), self.clone());
                runtime.spawn(async move {
                    let result = owner
                        .change_path(&node, &lease.session, &key.service_id, choice, None)
                        .await;
                    let _ = tx.send(result);
                });
                rx.await.map_err(|_| unavailable())??;
            } else {
                session
                    .request(self, ServiceRequest::ChoosePath(choice))
                    .await?;
            }
        }
        let waiting_for_traffic = review
            && session
                .automatic_route()
                .is_some_and(|(p, _)| p.strategy == PathStrategy::Bandwidth);
        let selected = session
            .path
            .borrow()
            .as_ref()
            .map(|path| path.id.to_string());
        Ok(PathResult {
            probes,
            selected,
            waiting_for_traffic,
        })
    }
}

impl Session {
    pub(super) async fn probe_paths(
        &self,
        node: &Node,
        include: impl Fn(ConnectionPath, bool) -> bool,
    ) -> Result<Vec<PathProbe>> {
        let candidates = self
            .selectable_paths()
            .into_iter()
            .filter(|p| include(p.target.path, p.selected));
        let probes = join_all(candidates.map(|path| async move {
            let path_id = path.id.to_string();
            self.probe(node, path_id.clone())
                .await
                .unwrap_or_else(|error| PathProbe {
                    path_id,
                    target: path.target,
                    rtt_ms: None,
                    error: Some(error),
                })
        }))
        .await;
        probes
            .iter()
            .any(|p| p.rtt_ms.is_some())
            .then_some(probes)
            .ok_or_else(unavailable)
    }

    pub(super) async fn probe(&self, node: &Node, path_id: String) -> Result<PathProbe> {
        let (id, target) = self.eligible(&path_id).map_err(|err| {
            if err.code == "PATH_UNAVAILABLE" {
                CoreError::new("PATH_RETIRED", "Path closed before probing")
            } else {
                err
            }
        })?;
        let request = ServiceRequest::ProbePath {
            path_id: path_id.clone(),
        };
        let rtt = timeout(CONNECT_WAIT, async {
            let (mut send, mut recv) = self
                .start_channel(node, request, StreamAffinity::Sticky(id))
                .await?;
            let (reply, prefix) = self.read_reply(node, &mut recv).await?;
            if !matches!(reply, Response::Ready) {
                return Err(unavailable());
            }
            let result =
                measurement::latency(&mut send, &mut Cursor::new(prefix).chain(&mut recv)).await;
            let _ = send.finish();
            result
        })
        .await
        .map_err(|_| CoreError::new("PATH_PROBE_TIMEOUT", "Path latency probe timed out"))??;
        Ok(PathProbe {
            path_id,
            target,
            rtt_ms: Some(rtt),
            error: None,
        })
    }

    pub(super) async fn request(&self, node: &Node, request: ServiceRequest) -> Result<()> {
        match self.exchange(node, request).await? {
            Response::Ready => Ok(()),
            _ => Err(unavailable()),
        }
    }

    pub(super) async fn exchange(&self, node: &Node, request: ServiceRequest) -> Result<Response> {
        let response = self.send_command(node, request).await?.read().await?;
        self.accept_reply(node, response).await
    }

    // Once a complete command has been sent, a missing reply leaves its outcome unknown.
    async fn send_command(&self, node: &Node, request: ServiceRequest) -> Result<PendingReply> {
        let prepare = matches!(request, ServiceRequest::PrepareTcp(_));
        let deadline = Instant::now()
            + if prepare {
                tcp::PREPARE_WAIT
            } else {
                CONNECT_WAIT
            };
        let expired: fn() -> CoreError = if prepare {
            tcp::signal_timeout
        } else {
            unavailable
        };
        let (mut send, recv) = timeout_at(
            deadline,
            self.start_channel(node, request, StreamAffinity::Any),
        )
        .await
        .map_err(|_| expired())??;
        let _ = send.finish();
        Ok(PendingReply {
            recv,
            deadline,
            expired,
        })
    }
}

struct PendingReply {
    recv: RecvStream,
    deadline: Instant,
    expired: fn() -> CoreError,
}

impl PendingReply {
    async fn read(mut self) -> Result<Envelope<Response>> {
        let (reply, _) = timeout_at(self.deadline, protocol::read_message(&mut self.recv))
            .await
            .map_err(|_| (self.expired)())?
            .map_err(peer_error)?;
        Ok(reply)
    }
}

impl TransportRuntime {
    // A comparison can use existing paths even if opening a backup fails.
    // The normal relay watcher already prepares required and preferred relays.
    pub(super) async fn prepare_candidates(&self, node: &Node, session: &Session) {
        let Some((pref, route)) = session.automatic_route() else {
            return;
        };
        tokio::join!(
            async {
                if pref.strategy.consider(route.path, ConnectionPath::Tcp)
                    && !session.has_path(ConnectionPath::Tcp)
                {
                    // While relaying the client's recovery loop already seeks TCP.
                    if route.path != ConnectionPath::Relay {
                        let _ =
                            timeout(CONNECT_WAIT, self.try_tcp(node, session, true, None)).await;
                    }
                }
            },
            async {
                if route.path == ConnectionPath::Relay
                    || matches!(
                        pref.strategy,
                        PathStrategy::Latency | PathStrategy::Bandwidth
                    )
                {
                    let _ = self
                        .client_path(node, session, ClientPath::Relay, Some(route.id))
                        .await;
                }
            },
        );
    }

    pub(super) async fn serve_routing(
        &self,
        node: &Node,
        session: &Session,
        provided: Option<&str>,
        (mut send, mut recv): (SendStream, RecvStream),
        request: ServiceRequest,
    ) {
        let mut response = Response::Ready;
        let echo = matches!(request, ServiceRequest::ProbePath { .. });
        let result = match (provided, request) {
            (_, ServiceRequest::ProbePath { path_id }) => {
                session.wait_for_client_path(&path_id).await;
                session.eligible(&path_id).and_then(|(id, _)| {
                    send.set_affinity(StreamAffinity::Sticky(id))
                        .map_err(peer_error)
                })
            }
            (_, ServiceRequest::OpenPath(request)) => self
                .accept_client_path(session, request)
                .await
                .map(|reply| response = reply),
            (_, ServiceRequest::PrepareTcp(request)) => {
                tokio::select! {
                    _ = send.stopped() => return,
                    result = self.accept_tcp_request(node, session, request) => result.map(|id| {
                        if request.plan.is_some() {
                            response = Response::OpenedPath(id.to_string());
                        }
                    })
                }
            }
            (None, ServiceRequest::Delivery { path_id }) if !self.measurement_busy() => session
                .delivery(&path_id)
                .map(|sample| response = Response::Delivered(sample)),
            (Some(_), ServiceRequest::ReviewPath { path_id, review }) => {
                if !self.measurement_busy()
                    && session.automatic_route().is_some_and(|(p, r)| {
                        r.id.to_string() == path_id && p.strategy.reviews(r.path, review)
                    })
                {
                    session.quality.lock().unwrap().request(review);
                    Ok(())
                } else {
                    Err(unavailable())
                }
            }
            (Some(_), ServiceRequest::JoinPath { primary, member }) => {
                session.wait_for_client_path(&member).await;
                session.join_port(&primary, &member, &self.infrastructure.tracker)
            }
            (Some(service), ServiceRequest::ChoosePath(choice)) => {
                self.change_path(node, session, service, choice, Some(recv.id().index()))
                    .await
            }
            (None, ServiceRequest::ApplyPath(update)) => {
                self.accept_selection(session, update.into_preference(), recv.id().index())
                    .await
            }
            _ => Err(excluded()),
        };
        let ready = result.is_ok();
        let response = result.map_or_else(Response::Error, |_| response);
        if send_control(node, &mut send, response).await.is_ok() && ready && echo {
            let _ = timeout(CONNECT_WAIT, measurement::echo(&mut send, &mut recv)).await;
        }
        let _ = send.finish();
    }
}
