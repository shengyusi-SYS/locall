//! The primary socket is shared. A failed service validation or an incompatible
//! family request belongs only to that service, never to the shared carrier.
use super::{CONNECT_WAIT, Origin, SocketPath, TcpPeer, progress::Progress, tcp_link_unavailable};
use crate::{
    ConnectionPath, CoreError, LinkHistory, TcpAttempt, TcpCarrierState, TcpSource, TcpStage,
    model::now_ms, network::Network,
};
use futures_util::FutureExt;
use iroh::{TransportAddr, endpoint::PathId};
use std::sync::Mutex;
use tokio::{
    sync::watch,
    time::{Instant, timeout},
};

pub(super) fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

pub(in crate::transport) fn signal_timeout() -> CoreError {
    CoreError::new("TCP_SIGNAL_TIMEOUT", "TCP signaling timed out")
}

pub(super) fn version(ipv6: bool) -> u8 {
    if ipv6 { 6 } else { 4 }
}

impl TcpStage {
    pub(super) fn failure(self) -> CoreError {
        let (code, message) = match self {
            Self::Skipped => (
                "TCP_FAMILY_BUSY",
                "A TCP link is already active on the other IP version",
            ),
            Self::Resolve => ("TCP_NO_ADDRESS", "No matching TCP address"),
            Self::Bind => ("TCP_BIND_FAILED", "Cannot bind the TCP socket"),
            Self::Dial => ("TCP_DIAL_FAILED", "TCP dial failed"),
            Self::Accept => ("TCP_ACCEPT_FAILED", "Cannot accept the TCP connection"),
            Self::Handshake | Self::Connected => ("TCP_HANDSHAKE_FAILED", "TCP negotiation failed"),
            Self::Validate => ("TCP_VALIDATION_FAILED", "TCP path validation failed"),
            Self::Ready | Self::Validated => return tcp_link_unavailable(),
        };
        CoreError::new(code, message)
    }
}

impl TcpAttempt {
    pub(super) fn new(source: TcpSource, ipv6: Option<bool>, stage: TcpStage) -> Self {
        Self {
            at: now_ms(),
            ip_version: ipv6.map(version),
            source,
            stage,
            local_egress: None,
            error: None,
            timings: Default::default(),
            families: Vec::new(),
        }
    }

    pub(in crate::transport) fn ready(path: &SocketPath) -> Self {
        let source = match path.origin {
            Origin::Dial => TcpSource::Fixed,
            Origin::Listener => TcpSource::Listener,
            Origin::Punch | Origin::Parallel => TcpSource::Negotiated,
        };
        Self::new(source, Some(path.peer_addr.is_ipv6()), TcpStage::Ready)
    }

    pub(in crate::transport) fn validation(mut self, start: Instant, ok: bool) -> Self {
        self.stage = if ok {
            TcpStage::Validated
        } else {
            TcpStage::Validate
        };
        self.error = (!ok).then(|| TcpStage::Validate.failure());
        self.timings.validate_ms = Some(elapsed_ms(start));
        self.at = now_ms();
        self
    }
}

impl TcpPeer {
    pub(in crate::transport) fn describe(&self, network: &Network, history: &mut LinkHistory) {
        let attempt = self.progress.borrow().as_ref().map(Progress::snapshot);
        let route = self.route.borrow().clone();
        let since = history.now - super::super::links::WINDOW_MS;
        let attempt = attempt.filter(|a| a.error.is_none() || a.at >= since);
        history.tcp_carrier = if route.is_some() {
            TcpCarrierState::Ready
        } else if self.attempt.try_lock().is_err() || self.bootstrap.try_lock().is_err() {
            TcpCarrierState::Connecting
        } else if attempt.as_ref().is_some_and(|a| a.error.is_some()) {
            TcpCarrierState::Failed
        } else {
            TcpCarrierState::Idle
        };
        let service = history
            .tcp_attempt
            .take()
            .filter(|a| a.error.is_none() || a.at >= since);
        let Some(mut attempt) = attempt else { return };
        if let Some(route) = route {
            let validated = history.routing.is_some()
                && history
                    .open_paths
                    .iter()
                    .any(|p| p.route.path == ConnectionPath::Tcp);
            if let Some(service) = service.filter(|s| {
                s.at >= attempt.at
                    && match s.stage {
                        TcpStage::Skipped => true,
                        TcpStage::Validate => !validated,
                        TcpStage::Validated => validated,
                        _ => false,
                    }
            }) {
                if service.error.is_some() {
                    attempt.stage = service.stage;
                    attempt.ip_version = service.ip_version;
                    attempt.error = service.error;
                }
                attempt.at = service.at;
                attempt.timings.validate_ms = service.timings.validate_ms;
            }
            if validated && attempt.stage != TcpStage::Skipped {
                attempt.stage = TcpStage::Validated;
            }
            if attempt.stage != TcpStage::Skipped {
                attempt.local_egress = Some(network.local_egress(
                    Some(route.local_addr.ip()),
                    &TransportAddr::Ip(route.peer_addr),
                ));
            }
        }
        history.tcp_attempt = Some(attempt);
    }

    pub(in crate::transport) fn validate<'a>(
        &self,
        ipv6: Option<bool>,
        issue: &'a Mutex<Option<TcpAttempt>>,
    ) -> crate::Result<Validation<'a>> {
        let mut previous = issue.lock().unwrap();
        if previous
            .as_ref()
            .is_some_and(|a| a.stage != TcpStage::Validated)
        {
            previous.take();
        }
        drop(previous);
        let check = Validation {
            updates: self.progress.subscribe(),
            requested: ipv6.map(version),
            issue,
        };
        check.family()?;
        Ok(check)
    }
}

pub(in crate::transport) struct Validation<'a> {
    updates: watch::Receiver<Option<Progress>>,
    requested: Option<u8>,
    issue: &'a Mutex<Option<TcpAttempt>>,
}

impl Validation<'_> {
    fn problem(&self, attempt: &TcpAttempt, stage: TcpStage) -> CoreError {
        let error = stage.failure();
        *self.issue.lock().unwrap() = Some(TcpAttempt {
            at: now_ms(),
            stage,
            ip_version: self.requested.or(attempt.ip_version),
            error: Some(error.clone()),
            ..attempt.clone()
        });
        error
    }

    fn family(&self) -> crate::Result<()> {
        if let Some(a) = self.updates.borrow().as_ref().map(|p| &p.report)
            && a.stage == TcpStage::Ready
            && self.requested.is_some()
            && a.ip_version != self.requested
        {
            return Err(self.problem(a, TcpStage::Skipped));
        }
        Ok(())
    }

    // A failed fixed address can still be followed by a coordinated offer.
    async fn carrier(&mut self) -> crate::Result<TcpAttempt> {
        let mut first = true;
        loop {
            {
                let update = self.updates.borrow_and_update();
                // An error preceding this request belongs to the last round.
                let fresh = !first || update.has_changed();
                match update.as_ref().map(|p| &p.report) {
                    Some(a) if a.stage == TcpStage::Ready => return Ok(a.clone()),
                    Some(a) if fresh && a.source == TcpSource::Negotiated => {
                        if let Some(error) = &a.error {
                            return Err(error.clone());
                        }
                    }
                    None if fresh => return Err(tcp_link_unavailable()),
                    _ => {}
                }
            }
            first = false;
            self.updates
                .changed()
                .await
                .map_err(|_| tcp_link_unavailable())?;
        }
    }

    pub(in crate::transport) async fn wait(
        mut self,
        path: impl Future<Output = crate::Result<PathId>>,
    ) -> crate::Result<PathId> {
        let ready = timeout(super::PREPARE_WAIT, self.carrier())
            .await
            .map_err(|_| {
                self.updates
                    .borrow()
                    .as_ref()
                    .and_then(|p| p.report.error.clone())
                    .unwrap_or_else(signal_timeout)
            })??;
        self.family()?;
        tokio::pin!(path);
        // A previously validated path has no new validation duration.
        if let Some(result) = path.as_mut().now_or_never() {
            return result;
        }
        let start = Instant::now();
        let since = now_ms();
        let result = tokio::select! {
            _ = self.updates.wait_for(|p| p.as_ref().is_none_or(|p| p.report.stage != TcpStage::Ready)) =>
                return Err(tcp_link_unavailable()),
            checked = timeout(CONNECT_WAIT, path) => checked
                .unwrap_or_else(|_| Err(TcpStage::Validate.failure())),
        };
        // The QUIC client records the actual open_custom_path call. The
        // server can time only its wait for the peer's new path to appear.
        let mut validation = self.issue.lock().unwrap();
        if validation.as_ref().is_none_or(|v| v.at < since) {
            *validation = Some(ready.validation(start, result.is_ok()));
        }
        result
    }
}

#[tokio::test]
async fn failed_same_port_bind_reaches_the_pending_request_and_expires_on_network_change() {
    let peer = TcpPeer::default();
    let issue = Mutex::default();
    let validation = peer.validate(Some(true), &issue).unwrap();
    super::Attempt::begin(&peer, TcpSource::Negotiated, Some(true)).stage(TcpStage::Bind);
    peer.failed();
    let error = validation.wait(std::future::pending()).await.unwrap_err();
    assert_eq!(error.code, "TCP_BIND_FAILED");
    peer.invalidate();
    assert!(peer.progress.borrow().is_none());
}
