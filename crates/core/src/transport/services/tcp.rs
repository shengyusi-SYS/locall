//! One authenticated prepare exchange per service. The device owns sockets,
//! the QUIC client opens paths, and the service alone decides when to switch.
mod records;

use iroh::{
    TransportAddr,
    endpoint::{PathId, Side, transports::PathError},
};
use std::{collections::BTreeSet, sync::Arc};
use tokio::{
    sync::watch,
    time::{Instant, timeout},
};

use super::super::{
    peers::{Peer, backoff},
    tcp::{self, Acquisition, Channel, PREPARE_WAIT},
};
use super::{
    CONNECT_WAIT, ConnectionPath, CoreError, Node, Response, Result, ServiceRequest, Session,
    TransportRuntime,
    routing::{excluded, unavailable},
};
use crate::{
    PathProbe, PathStrategy, TcpAttempt, TcpStage,
    model::now_ms,
    network::RouteWatch,
    protocol::{TcpPlan, TcpRequest},
};

pub(super) use records::ServiceTcp;

struct Pending {
    opening: Option<tcp::Opening>,
    report: TcpAttempt,
}

impl Pending {
    fn waiting(ipv6: Option<bool>, retried: bool) -> Self {
        Self {
            opening: None,
            report: TcpAttempt {
                retried,
                ..TcpAttempt::negotiating(ipv6)
            },
        }
    }

    fn snapshot(&self) -> TcpAttempt {
        let Some(mut report) = self.opening.as_ref().and_then(tcp::Opening::snapshot) else {
            return self.report.clone();
        };
        report.retried = self.report.retried;
        report
    }

    // The two socket deadlines start half an RTT apart. A peer timeout must
    // not cancel our own socket observations before the local deadline.
    fn wait_for_local(&self, error: &CoreError) -> bool {
        matches!(
            error.code.as_str(),
            "TCP_DIAL_TIMEOUT" | "TCP_HANDSHAKE_TIMEOUT"
        ) && self
            .opening
            .as_ref()
            .and_then(tcp::Opening::snapshot)
            .is_some_and(|a| !a.families.is_empty() && a.stage != TcpStage::Ready)
    }
}

impl Session {
    // A disconnected service can recover over either family. Once connected,
    // only the missing pinned family needs an extra attempt.
    fn tcp_family(&self, state: &super::links::Decision) -> Option<bool> {
        self.path
            .borrow()
            .as_ref()
            .and_then(|_| state.missing_tcp_pin())
    }

    fn needs_ipv6_recovery(&self) -> bool {
        let state = self.routing.state.borrow();
        state.needs_tcp(self.link.mode) && self.tcp_family(&state) != Some(false)
    }

    async fn wait_for_gateway_retry(&self) {
        loop {
            self.activity.tcp.wait_for_retry().await;
            if self.needs_ipv6_recovery() {
                return;
            }
        }
    }

    async fn validate_tcp(&self, channel: &Channel) -> Result<PathId> {
        let _lease = channel.hold();
        let remote = TransportAddr::Custom(channel.path.remote.clone());
        let mut state = self.routing.state.subscribe();
        let validate = async {
            let client = if self.connection.side() == Side::Client {
                Some(
                    channel
                        .path
                        .open(&self.connection)
                        .await
                        .map_err(|e| match e {
                            PathError::MaxPathIdReached => CoreError::new(
                                "TCP_PATH_LIMIT",
                                "No free path on this service connection",
                            ),
                            PathError::RemoteCidsExhausted => CoreError::new(
                                "TCP_PATH_PENDING",
                                "Waiting for peer connection IDs",
                            ),
                            _ => TcpStage::Validate.failure(),
                        })?,
                )
            } else {
                None
            };
            loop {
                {
                    let decision = state.borrow_and_update();
                    if let Some(id) = decision.tcp.iter().copied().find(|&id| {
                        client.is_none_or(|v| v == id)
                            && self
                                .connection
                                .paths()
                                .get(id)
                                .is_some_and(|p| p.remote_addr() == &remote)
                    }) {
                        return Ok(id);
                    }
                }
                state.changed().await.map_err(|_| unavailable())?;
            }
        };
        timeout(CONNECT_WAIT, validate)
            .await
            .map_err(|_| TcpStage::Validate.failure())?
    }
}

impl TransportRuntime {
    /// The interface and source address can stay the same while the OS switches
    /// routers. Share one lookup per destination across waiting services only.
    pub(in crate::transport) async fn check_tcp_routes(&self, watch: &mut RouteWatch) {
        let mut targets = BTreeSet::new();
        self.services.for_each_live(|s| {
            if s.needs_ipv6_recovery() {
                s.activity.tcp.watch_targets(&mut targets);
            }
        });
        let changed = watch.changes(&self.network, targets).await;
        if !changed.is_empty() {
            self.services.for_each_live(|s| {
                if s.needs_ipv6_recovery() {
                    s.activity.tcp.gateway_changed(&changed);
                }
            });
        }
    }

    /// Only the client runs the retry timer. A gateway change on the other
    /// end can trigger one prepare through the same authenticated exchange.
    pub(super) async fn restore_tcp(&self, node: &Node, session: &Session) {
        let driver = session.connection.side() == Side::Client || !session.routing.tcp_plan;
        let mut state = session.routing.state.subscribe();
        let needed = |d: &super::links::Decision| d.needs_tcp(session.link.mode);
        let peer = self
            .peers
            .get(&session.connection.remote_id().to_string())
            .await;
        let mut changed = peer.tcp.changes();
        loop {
            if driver {
                if state.wait_for(needed).await.is_err() {
                    return;
                }
            } else {
                session.wait_for_gateway_retry().await;
            }
            for delay in backoff() {
                let ipv6 = session.tcp_family(&state.borrow());
                if self.try_tcp(node, session, true, ipv6).await.is_ok() || !driver {
                    break;
                }
                tokio::select! {
                    _ = state.wait_for(|d| !needed(d)) => break,
                    _ = changed.changed() => break,
                    _ = session.wait_for_gateway_retry() => break,
                    _ = tokio::time::sleep(delay) => (),
                }
            }
        }
    }

    pub(super) async fn test_tcp(
        &self,
        node: &Node,
        session: &Session,
        ipv6: Option<bool>,
    ) -> Result<PathProbe> {
        self.try_tcp(node, session, false, ipv6)
            .await?
            .ok_or_else(unavailable)
    }

    pub(super) async fn try_tcp(
        &self,
        node: &Node,
        session: &Session,
        automatic: bool,
        ipv6: Option<bool>,
    ) -> Result<Option<PathProbe>> {
        let check = Check::begin(self, node, session, ipv6, automatic).await?;
        check
            .run(async {
                let reserve = |stale| {
                    check
                        .peer
                        .tcp
                        .reserve(ipv6, automatic, session.routing.tcp_plan, stale)
                };
                let acquisition = reserve(None).await;
                let request = acquisition.request;
                let result = check.exchange(acquisition).await;
                if let Some(TcpPlan::Reuse(stale)) = request.plan
                    && result.as_ref().is_err_and(|e| {
                        matches!(
                            e.code.as_str(),
                            "TCP_CHANNEL_GONE"
                                | "TCP_VALIDATION_FAILED"
                                | "PATH_PROBE_TIMEOUT"
                                | "PATH_RETIRED"
                        )
                    })
                {
                    check.pending.send_replace(Pending::waiting(ipv6, true));
                    return check.exchange(reserve(Some(stale)).await).await;
                }
                result
            })
            .await
    }

    pub(super) async fn accept_tcp_request(
        &self,
        node: &Node,
        session: &Session,
        request: TcpRequest,
    ) -> Result<PathId> {
        let check = Check::begin(self, node, session, request.ipv6, request.automatic).await?;
        check
            .run(check.prepare(check.peer.tcp.accept(request)))
            .await
    }
}

struct Check<'a> {
    runtime: &'a TransportRuntime,
    node: &'a Node,
    session: &'a Session,
    peer: Arc<Peer>,
    pending: watch::Sender<Pending>,
}

impl<'a> Check<'a> {
    async fn begin(
        runtime: &'a TransportRuntime,
        node: &'a Node,
        session: &'a Session,
        ipv6: Option<bool>,
        automatic: bool,
    ) -> Result<Self> {
        if !session.link.mode.allows(ConnectionPath::Tcp) {
            return Err(excluded());
        }
        let peer = runtime
            .peers
            .get(&session.connection.remote_id().to_string())
            .await;
        Ok(Self {
            runtime,
            node,
            session,
            peer,
            pending: session.activity.tcp.begin(ipv6, automatic),
        })
    }

    async fn run<T>(&self, task: impl Future<Output = Result<T>>) -> Result<T> {
        let result = tokio::select! {
            _ = self.session.connection.closed() => Err(unavailable()),
            result = timeout(PREPARE_WAIT, task) => result.unwrap_or_else(|_| Err(tcp::signal_timeout())),
        };
        self.session
            .activity
            .tcp
            .finish(&self.pending, result.as_ref().err());
        result
    }

    async fn exchange(&self, acquisition: Acquisition<'_>) -> Result<Option<PathProbe>> {
        let request = acquisition.request;
        let remote = async {
            let reply = self
                .session
                .exchange(self.node, ServiceRequest::PrepareTcp(request))
                .await;
            match reply {
                Err(e) if self.pending.borrow().wait_for_local(&e) => Ok(Response::Error(e)),
                other => other,
            }
        };
        let (id, reply) = tokio::try_join!(self.prepare(acquisition), remote)?;
        match reply {
            Response::Error(error) => return Err(error),
            Response::Ready if request.plan.is_none() => (),
            Response::OpenedPath(path) if path == id.to_string() => (),
            _ => return Err(tcp::retired()),
        }
        if request.automatic {
            return Ok(None);
        }
        self.pending
            .send_modify(|p| p.report.stage = TcpStage::Probe);
        let probe = self.session.probe(self.node, id.to_string()).await?;
        self.pending.send_modify(|Pending { report: r, .. }| {
            r.at = now_ms();
            r.stage = TcpStage::Probed;
        });
        Ok(Some(probe))
    }

    async fn prepare(&self, acquisition: Acquisition<'_>) -> Result<PathId> {
        if !acquisition.request.automatic
            || matches!(
                self.session.routing.preference().strategy,
                PathStrategy::Latency | PathStrategy::Bandwidth
            )
        {
            self.session.preserve_route(ConnectionPath::Tcp);
        }
        self.pending
            .send_modify(|p| p.opening = acquisition.opening());
        let (channel, mut report) = acquisition
            .open(self.runtime, self.node, self.session.connection.remote_id())
            .await;
        if channel.is_ok() {
            report.stage = TcpStage::Validate;
            report.at = now_ms();
        }
        self.pending.send_modify(|p| {
            report.retried = p.report.retried;
            p.opening = None;
            p.report = report;
        });
        let channel = channel?;
        let start = Instant::now();
        let validated = self.session.validate_tcp(&channel).await;
        self.pending.send_modify(|Pending { report: r, .. }| {
            r.at = now_ms();
            r.timings.validate_ms = Some(tcp::elapsed_ms(start));
            if validated.is_ok() {
                r.stage = TcpStage::Validated
            }
        });
        validated
    }
}
