//! A socket, a QUIC path and an explicit latency check have different lifetimes.
use super::super::links::{DirectPath, ip_version};
use super::{Origin, SocketPath, TcpPeer, progress::Progress, tcp_link_unavailable};
use crate::{
    CoreError, LinkHistory, TcpAttempt, TcpCarrierState, TcpSource, TcpStage, model::now_ms,
    network::Network,
};
use tokio::time::Instant;

pub(in crate::transport) fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

pub(in crate::transport) fn signal_timeout() -> CoreError {
    CoreError::new("TCP_SIGNAL_TIMEOUT", "TCP signaling timed out")
}

pub(in crate::transport) fn retired() -> CoreError {
    CoreError::new(
        "TCP_CHANNEL_GONE",
        "The TCP connection is no longer available",
    )
}

impl TcpStage {
    pub(in crate::transport) fn failure(self) -> CoreError {
        let (code, message) = match self {
            Self::Resolve => ("TCP_NO_ADDRESS", "No matching TCP address"),
            Self::Bind => ("TCP_BIND_FAILED", "Cannot bind the TCP socket"),
            Self::Dial => ("TCP_DIAL_FAILED", "TCP dial failed"),
            Self::Accept => ("TCP_ACCEPT_FAILED", "Cannot accept the TCP connection"),
            Self::Handshake => ("TCP_HANDSHAKE_FAILED", "TCP negotiation failed"),
            Self::Connected => (
                "TCP_HANDSHAKE_FAILED",
                "TCP connected but the Locall handshake failed",
            ),
            Self::Validate => ("TCP_VALIDATION_FAILED", "TCP path validation failed"),
            Self::Probe => ("PATH_PROBE_TIMEOUT", "Path latency probe timed out"),
            Self::Ready | Self::Validated | Self::Probed => return tcp_link_unavailable(),
        };
        CoreError::new(code, message)
    }
}

impl TcpAttempt {
    pub(in crate::transport) fn negotiating(ipv6: Option<bool>) -> Self {
        Self::new(TcpSource::Negotiated, ipv6, TcpStage::Handshake)
    }

    pub(super) fn new(source: TcpSource, ipv6: Option<bool>, stage: TcpStage) -> Self {
        Self {
            ipv6_targets: Vec::new(),
            at: now_ms(),
            requested_ip_version: ipv6.map(ip_version),
            ip_version: None,
            reused: false,
            retried: false,
            inferred_port: false,
            source,
            listener_port: None,
            stage,
            local_egress: None,
            error: None,
            timings: Default::default(),
            families: Vec::new(),
        }
    }

    pub(super) fn socket(&mut self, origin: Origin, address: std::net::SocketAddr) {
        self.source = match origin {
            Origin::Dial => TcpSource::Fixed,
            Origin::Advertised => TcpSource::Advertised,
            Origin::Listener => TcpSource::Listener,
            Origin::Punch | Origin::Parallel => TcpSource::Negotiated,
        };
        self.listener_port = (self.source != TcpSource::Negotiated).then_some(address.port());
        self.ip_version = Some(ip_version(address.is_ipv6()));
    }

    pub(super) fn ready(path: &SocketPath, network: &Network) -> Self {
        let mut report = Self::new(TcpSource::Negotiated, None, TcpStage::Ready);
        let addr = if path.origin == Origin::Listener {
            path.local_addr
        } else {
            path.peer_addr
        };
        report.socket(path.origin, addr);
        // The carrier can retire while its attempt is still in history.
        // Capture the exit before a different socket can take its place.
        let direct = DirectPath::socket(path.local_addr, path.peer_addr);
        report.local_egress = Some(direct.exit(network));
        report.ipv6_targets.extend(direct.ipv6_target());
        report
    }

    pub(in crate::transport) fn failed(&mut self, error: CoreError) {
        self.stage = match error.code.as_str() {
            "TCP_BIND_FAILED" => TcpStage::Bind,
            "TCP_NO_ADDRESS" | "TCP_NO_PUBLIC_CANDIDATE" => TcpStage::Resolve,
            "TCP_DIAL_FAILED" | "TCP_DIAL_TIMEOUT" | "TCP_DIAL_REFUSED" => TcpStage::Dial,
            "TCP_ACCEPT_FAILED" => TcpStage::Accept,
            "TCP_VALIDATION_FAILED" | "TCP_PATH_LIMIT" | "TCP_PATH_PENDING" => TcpStage::Validate,
            "PATH_PROBE_TIMEOUT" => TcpStage::Probe,
            _ => self.stage,
        };
        self.at = now_ms();
        self.error = Some(error);
    }
}

impl TcpPeer {
    pub(in crate::transport) fn snapshot(&self) -> Option<TcpAttempt> {
        self.progress.borrow().as_ref().map(Progress::snapshot)
    }

    pub(in crate::transport) fn state(&self, now: i64) -> TcpCarrierState {
        if self.active() {
            TcpCarrierState::Ready
        } else if self.dial.try_lock().is_err() || self.bootstrap.try_lock().is_err() {
            TcpCarrierState::Connecting
        } else if self.progress.borrow().as_ref().is_some_and(|p| {
            p.report.error.is_some() && p.report.at >= now - super::super::links::WINDOW_MS
        }) {
            TcpCarrierState::Failed
        } else {
            TcpCarrierState::Idle
        }
    }

    pub(in crate::transport) fn describe(&self, history: &mut LinkHistory) {
        history.tcp_carrier = self.state(history.now);
        let since = history.now - super::super::links::WINDOW_MS;
        let attempt = self.snapshot().filter(|a| a.at >= since);
        history.tcp_attempt = attempt.or_else(|| self.latest(None).map(|c| c.report.clone()));
    }
}
