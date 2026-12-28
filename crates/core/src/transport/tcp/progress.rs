//! One TCP dial round owns the socket race and its monotonic clocks.
//! The public snapshot contains only phase durations and one row per family.
use super::super::links::ip_version;
use super::{
    CONNECT_WAIT, Origin, TcpPeer,
    attempt::{elapsed_ms, signal_timeout},
};
use crate::{CoreError, TcpAttempt, TcpFamilyResult, TcpSource, TcpStage, model::now_ms};
use std::{io, net::SocketAddr};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

/// Keep clock origins local. A competing socket may still win after the
/// first failure in its family, including an inbound simultaneous open.
struct Family {
    started: Instant,
    dials: Dials,
    result: TcpFamilyResult,
}

/// A listening socket can keep a race alive after every outbound SYN has
/// been refused. Record dial outcomes separately, and still accept inbound.
#[derive(Default)]
struct Dials {
    started: usize,
    bind_failures: usize,
    in_scope: bool,
    failed: usize,
    refused: usize,
}

impl Dials {
    fn failure(&self, stage: TcpStage) -> CoreError {
        if self.started > 0 && self.bind_failures == self.started {
            TcpStage::Bind.failure()
        } else if self.refused > 0 && self.refused + self.bind_failures == self.started {
            CoreError::new("TCP_DIAL_REFUSED", "TCP connection refused")
        } else if self.started > 0 && !self.in_scope {
            CoreError::new("TCP_NO_PUBLIC_CANDIDATE", "No public TCP address to try")
        } else if self.failed < self.started {
            CoreError::new("TCP_DIAL_TIMEOUT", "TCP connection timed out")
        } else {
            stage.failure()
        }
    }
}

pub(super) struct Progress {
    pub(super) report: TcpAttempt,
    pub(super) nonce: Option<[u8; 16]>,
    families: Vec<Family>,
}

impl Progress {
    fn new(report: TcpAttempt) -> Self {
        Self {
            nonce: None,
            report,
            families: Vec::new(),
        }
    }

    fn connect_failure(&self) -> CoreError {
        let stage = self.report.stage;
        if !matches!(stage, TcpStage::Dial | TcpStage::Accept) {
            return stage.failure();
        }
        let mut total = Dials::default();
        for family in &self.families {
            total.started += family.dials.started;
            total.bind_failures += family.dials.bind_failures;
            total.in_scope |= family.dials.in_scope;
            total.failed += family.dials.failed;
            total.refused += family.dials.refused;
        }
        total.failure(stage)
    }

    fn running(&self) -> bool {
        self.report.stage != TcpStage::Ready && self.report.error.is_none()
    }

    pub(super) fn snapshot(&self) -> TcpAttempt {
        let mut report = self.report.clone();
        let running = self.running();
        report.families = self
            .families
            .iter()
            .map(|family| {
                let mut result = family.result.clone();
                result.bind_failures = family.dials.bind_failures;
                result.dial_count = family.dials.started - result.bind_failures;
                result.refused_count = family.dials.refused;
                if running && result.stage != TcpStage::Connected {
                    result.elapsed_ms = elapsed_ms(family.started);
                }
                result
            })
            .collect();
        report
    }

    fn finish(&mut self, winner: Option<u8>) {
        for family in &mut self.families {
            let f = &mut family.result;
            if f.stage != TcpStage::Connected {
                f.elapsed_ms = elapsed_ms(family.started);
            } else if Some(f.ip_version) == winner.or(self.report.ip_version) {
                // A failed handshake keeps the first connected socket's family.
                self.report.timings.connect_ms = Some(f.elapsed_ms);
                self.report.timings.handshake_ms = Some(elapsed_ms(family.started) - f.elapsed_ms);
            }
            if Some(f.ip_version) == winner {
                f.stage = TcpStage::Ready;
                f.error = None;
            } else if winner.is_some() {
                f.superseded = true;
            } else if f.stage != TcpStage::Connected {
                f.error = Some(family.dials.failure(f.stage));
            }
        }
        if self.report.timings.connect_ms.is_none() {
            self.report.timings.connect_ms = self
                .families
                .iter()
                .map(|f| f.result.elapsed_ms)
                .max_by(f64::total_cmp);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Exchange,
    Sync,
    Connect,
    Ready,
}

/// Additional aggregation sockets must not overwrite the primary attempt.
#[derive(Clone, Copy, Default)]
pub(super) struct Attempt<'a> {
    progress: Option<&'a watch::Sender<Option<Progress>>>,
    pub(super) ipv6: Option<bool>,
    deadline: Option<Instant>,
}

/// A dial is serialized by the peer. If its owning future is cancelled,
/// restore the last complete observation, never an invalidated network.
pub(super) struct Round<'a> {
    peer: &'a TcpPeer,
    nonce: [u8; 16],
    ipv6: Option<bool>,
    previous: Option<Progress>,
    _turn: tokio::sync::MutexGuard<'a, ()>,
}

impl<'a> Round<'a> {
    pub(super) async fn begin(peer: &'a TcpPeer, nonce: [u8; 16], ipv6: Option<bool>) -> Self {
        let turn = peer.dial.lock().await;
        let mut progress = Progress::new(TcpAttempt::negotiating(ipv6));
        progress.nonce = Some(nonce);
        Self {
            peer,
            nonce,
            ipv6,
            previous: peer.progress.send_replace(Some(progress)),
            _turn: turn,
        }
    }

    // Capture the outcome under the dial lock, before another request can
    // publish to the same peer. The service never reads "the latest" to finish.
    pub(super) fn failed(&self, error: &io::Error) -> (CoreError, Option<Box<TcpAttempt>>) {
        let reason = self.attempt().error(error);
        let mut report = None;
        self.peer.progress.send_if_modified(|state| {
            let Some(p) = state.as_mut().filter(|p| p.nonce == Some(self.nonce)) else {
                return false;
            };
            p.finish(None);
            p.report.failed(reason.clone());
            report = Some(Box::new(p.snapshot()));
            true
        });
        (reason, report)
    }

    pub(super) fn attempt(&self) -> Attempt<'_> {
        Attempt {
            progress: Some(&self.peer.progress),
            ipv6: self.ipv6,
            deadline: None,
        }
    }
}

impl Drop for Round<'_> {
    fn drop(&mut self) {
        self.peer.progress.send_if_modified(|state| {
            if state
                .as_ref()
                .is_some_and(|p| p.nonce == Some(self.nonce) && p.running())
            {
                *state = self.previous.take();
                return true;
            }
            false
        });
    }
}

impl<'a> Attempt<'a> {
    pub(super) fn fixed(progress: &'a watch::Sender<Option<Progress>>) -> Self {
        let ipv6 = None;
        progress.send_replace(Some(Progress::new(TcpAttempt::new(
            TcpSource::Fixed,
            ipv6,
            TcpStage::Resolve,
        ))));
        Self {
            progress: Some(progress),
            ipv6,
            deadline: None,
        }
    }

    pub(super) fn parallel() -> Self {
        Self {
            deadline: Some(Instant::now() + CONNECT_WAIT),
            ..Self::default()
        }
    }

    fn update(self, change: impl FnOnce(&mut Progress)) {
        if let Some(progress) = self.progress {
            progress.send_if_modified(|state| {
                let Some(p) = state else { return false };
                if !p.running() {
                    return false;
                }
                change(p);
                p.report.at = now_ms();
                true
            });
        }
    }

    pub(super) fn error(self, error: &io::Error) -> CoreError {
        if let Some(detail) = error.get_ref().and_then(|e| e.downcast_ref::<CoreError>()) {
            return detail.clone();
        }
        self.progress
            .and_then(|tx| {
                tx.borrow().as_ref().map(|p| {
                    p.report
                        .error
                        .clone()
                        .unwrap_or_else(|| p.connect_failure())
                })
            })
            .unwrap_or_else(super::tcp_link_unavailable)
    }

    pub(super) fn inferred_port(self) {
        self.update(|p| p.report.inferred_port = true);
    }

    pub(super) fn stage(self, stage: TcpStage) {
        self.update(|p| p.report.stage = stage);
    }

    pub(super) async fn timed<T>(
        self,
        phase: Phase,
        operation: impl Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        let start = Instant::now();
        let budget = match phase {
            Phase::Exchange | Phase::Connect => CONNECT_WAIT,
            Phase::Sync | Phase::Ready => CONNECT_WAIT / 2,
        };
        let result = timeout_at(self.deadline.unwrap_or(start + budget), operation).await;
        self.update(|p| {
            let a = &mut p.report;
            match phase {
                Phase::Exchange => a.timings.exchange_ms = Some(elapsed_ms(start)),
                Phase::Sync => a.timings.sync_ms = Some(elapsed_ms(start)),
                Phase::Connect | Phase::Ready => {}
            }
            if result.is_err() {
                match phase {
                    Phase::Connect if a.stage == TcpStage::Connected => {
                        a.error = Some(CoreError::new(
                            "TCP_HANDSHAKE_TIMEOUT",
                            "TCP connected but the Locall handshake timed out",
                        ));
                    }
                    Phase::Connect => {}
                    Phase::Ready => a.error = Some(signal_timeout()),
                    Phase::Exchange | Phase::Sync => {
                        a.stage = TcpStage::Handshake;
                        a.error = Some(signal_timeout());
                    }
                }
            }
        });
        result?
    }

    /// A second destination can use another gateway on the very same NIC.
    pub(super) fn target(self, address: SocketAddr) {
        if let Some(target) = crate::network::Ipv6Target::new(address.ip(), None) {
            self.update(|p| {
                let targets = &mut p.report.ipv6_targets;
                if !targets.contains(&target) {
                    targets.push(target);
                }
            });
        }
    }

    pub(super) fn start_sockets(self, ipv6: bool, dials: usize, in_scope: bool) {
        let stage = if dials == 0 {
            TcpStage::Accept
        } else {
            TcpStage::Dial
        };
        self.update(|p| {
            if p.report.stage != TcpStage::Connected && p.report.stage != TcpStage::Dial {
                p.report.stage = stage;
            }
            let ip_version = ip_version(ipv6);
            if let Some(f) = p
                .families
                .iter_mut()
                .find(|f| f.result.ip_version == ip_version)
            {
                f.dials.started += dials;
                f.dials.in_scope |= in_scope;
                if f.result.stage != TcpStage::Connected && stage == TcpStage::Dial {
                    f.result.stage = stage;
                    f.result.error = None;
                }
            } else {
                p.families.push(Family {
                    started: Instant::now(),
                    dials: Dials {
                        started: dials,
                        in_scope,
                        ..Default::default()
                    },
                    result: TcpFamilyResult {
                        ip_version,
                        stage,
                        dial_count: 0,
                        refused_count: 0,
                        bind_failures: 0,
                        superseded: false,
                        elapsed_ms: 0.,
                        error: None,
                    },
                });
            }
        });
    }

    pub(super) fn socket_failed(self, ipv6: bool, stage: TcpStage, error: &io::Error) {
        tracing::debug!(ipv6, ?stage, %error, "TCP candidate failed");
        self.update(|p| {
            if stage != TcpStage::Accept
                && let Some(f) = p
                    .families
                    .iter_mut()
                    .find(|f| f.result.ip_version == ip_version(ipv6))
            {
                f.dials.failed += 1;
                if stage == TcpStage::Bind {
                    f.dials.bind_failures += 1;
                } else if error.kind() == io::ErrorKind::ConnectionRefused {
                    f.dials.refused += 1;
                }
            }
        });
    }

    pub(super) fn connected(self, origin: Origin, address: SocketAddr) {
        let ipv6 = address.is_ipv6();
        self.update(|p| {
            let Some(f) = p
                .families
                .iter_mut()
                .find(|f| f.result.ip_version == ip_version(ipv6))
            else {
                return;
            };
            if f.result.stage == TcpStage::Connected {
                return;
            }
            if p.report.stage != TcpStage::Connected {
                p.report.socket(origin, address);
                p.report.stage = TcpStage::Connected;
            }
            f.result.stage = TcpStage::Connected;
            f.result.elapsed_ms = elapsed_ms(f.started);
            p.report
                .timings
                .connect_ms
                .get_or_insert(f.result.elapsed_ms);
        });
    }
}

impl TcpPeer {
    pub(super) fn record_bootstrap(&self, report: TcpAttempt) {
        self.progress.send_if_modified(|state| {
            if state
                .as_ref()
                .is_some_and(|p| p.nonce.is_some() && p.running())
            {
                return false;
            }
            *state = Some(Progress::new(report));
            true
        });
    }

    // A fixed dial racing UDP is speculative. Publish its observations only
    // when the dial finished and won, or there is no other primary attempt.
    pub(super) fn finish_fixed_race(&self, mut race: Progress) {
        if race.families.is_empty() {
            return;
        }
        self.progress.send_if_modified(|state| {
            if let Some(current) = state {
                if current.report.stage != TcpStage::Ready
                    || current.report.source != TcpSource::Fixed
                    || !current.families.is_empty()
                {
                    return false;
                }
                race.report = current.report.clone();
                race.finish(race.report.ip_version);
            } else {
                race.finish(None);
                race.report.error = Some(race.connect_failure());
            }
            *state = Some(race);
            true
        });
    }

    pub(super) fn complete_round(&self, mut ready: TcpAttempt, nonce: [u8; 16]) -> TcpAttempt {
        self.progress.send_modify(|state| {
            if let Some(p) = state.as_mut()
                && p.nonce == Some(nonce)
                && p.running()
            {
                p.finish(ready.ip_version);
                ready.requested_ip_version = p.report.requested_ip_version;
                ready.inferred_port = p.report.inferred_port;
                ready.timings = p.report.timings;
                p.report = ready.clone();
                ready = p.snapshot();
            }
        });
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::super::SocketPath;
    use super::*;
    use iroh::endpoint::transports::CustomAddr;

    #[tokio::test]
    async fn a_winner_keeps_the_exchange_and_does_not_fail_a_pending_listener() {
        let peer = TcpPeer::default();
        let network = crate::network::Network::test_subnets(&["2001:db8:a::1/64"]);
        let round = Round::begin(&peer, [1; 16], None).await;
        let attempt = round.attempt();
        attempt
            .timed(Phase::Exchange, async { Ok(()) })
            .await
            .unwrap();
        attempt.start_sockets(false, 1, true);
        attempt.start_sockets(true, 1, true);
        attempt.socket_failed(
            false,
            TcpStage::Dial,
            &io::ErrorKind::ConnectionRefused.into(),
        );
        let local_addr: SocketAddr = "[2001:db8:a::1]:1234".parse().unwrap();
        let peer_addr = "[2001:db8:b::2]:2345".parse().unwrap();
        attempt.target(peer_addr);
        attempt.connected(Origin::Punch, peer_addr);
        let connected = peer.snapshot().unwrap();
        assert!(!connected.families[0].superseded);
        peer.publish(
            &network,
            SocketPath {
                local: CustomAddr::from_parts(1, &[1]),
                remote: CustomAddr::from_parts(1, &[2]),
                local_addr,
                peer_addr,
                origin: Origin::Punch,
            },
            [1; 16],
        );
        let report = peer.snapshot().unwrap();
        assert_eq!(
            report.ipv6_targets,
            [crate::network::Ipv6Target::new(peer_addr.ip(), Some(local_addr.ip())).unwrap()]
        );
        assert!(report.timings.exchange_ms.is_some() && report.timings.connect_ms.is_some());
        assert_eq!(report.families[1].stage, TcpStage::Ready);
        assert_eq!(
            report.timings.connect_ms,
            Some(connected.families[1].elapsed_ms)
        );
        assert!(report.families[0].superseded && report.families[0].error.is_none());
        assert!(!report.families[1].superseded);
    }

    #[tokio::test]
    async fn a_retired_attempt_keeps_its_own_exit_while_another_ipv6_carrier_is_live() {
        let network =
            crate::network::Network::test_subnets(&["2001:db8:1::1/64", "2001:db8:2::1/64"]);
        let peer = TcpPeer::default();
        for n in 1..=2u8 {
            let _round = Round::begin(&peer, [n; 16], Some(true)).await;
            let path = SocketPath {
                local: CustomAddr::from_parts(1, &[n]),
                remote: CustomAddr::from_parts(1, &[n + 2]),
                local_addr: format!("[2001:db8:{n}::1]:1234").parse().unwrap(),
                peer_addr: format!("[2001:db8:3::1]:500{n}").parse().unwrap(),
                origin: Origin::Dial,
            };
            peer.publish(&network, path, [n; 16]);
        }
        peer.routes.send_modify(|routes| routes.truncate(1));
        let mut history = crate::transport::links::History::default().snapshot();
        peer.describe(&mut history);
        let report = history.tcp_attempt.unwrap();
        assert_eq!(report.listener_port, Some(5002));
        assert_eq!(
            report.local_egress.unwrap().interface_id.as_deref(),
            Some("2")
        );
    }

    #[tokio::test]
    async fn refusal_requires_every_outbound_dial_to_have_been_refused() {
        let peer = TcpPeer::default();
        let round = Round::begin(&peer, [1; 16], None).await;
        let attempt = round.attempt();
        attempt.target("[fd00::1]:1234".parse().unwrap());
        attempt.start_sockets(true, 1, false);
        assert_eq!(
            attempt.error(&io::ErrorKind::TimedOut.into()).code,
            "TCP_NO_PUBLIC_CANDIDATE"
        );
        // A fixed address can resolve after the first private candidate.
        attempt.target("[2001:db8::2]:443".parse().unwrap());
        attempt.target("[2001:db8::2]:13132".parse().unwrap());
        attempt.start_sockets(true, 1, true);
        let refusal = io::ErrorKind::ConnectionRefused.into();
        attempt.socket_failed(true, TcpStage::Dial, &refusal);
        let report = peer.snapshot().unwrap();
        assert_eq!(report.ipv6_targets.len(), 2);
        let family = &report.families[0];
        assert_eq!((family.dial_count, family.refused_count), (2, 1));
        assert_eq!(
            attempt.error(&io::ErrorKind::TimedOut.into()).code,
            "TCP_DIAL_TIMEOUT"
        );
        attempt.socket_failed(true, TcpStage::Dial, &refusal);
        assert_eq!(
            round.failed(&io::ErrorKind::NotConnected.into()).0.code,
            "TCP_DIAL_REFUSED"
        );
    }

    #[tokio::test]
    async fn cancelled_dial_releases_the_peer_diagnostics() {
        let peer = TcpPeer::default();
        {
            let round = Round::begin(&peer, [1; 16], None).await;
            let attempt = round.attempt();
            attempt.start_sockets(false, 1, true);
        }
        assert!(peer.snapshot().is_none());
        let last = TcpAttempt::new(TcpSource::Fixed, None, TcpStage::Ready);
        let at = last.at;
        peer.record_bootstrap(last);
        {
            let round = Round::begin(&peer, [2; 16], None).await;
            round.attempt().start_sockets(true, 1, true);
        }
        assert_eq!(peer.snapshot().unwrap().at, at);
        assert_eq!(peer.snapshot().unwrap().source, TcpSource::Fixed);
        let round = Round::begin(&peer, [3; 16], None).await;
        peer.invalidate();
        drop(round);
        assert!(peer.snapshot().is_none());
    }

    #[tokio::test]
    async fn a_silent_listener_is_a_handshake_timeout_even_with_pending_dials() {
        let peer = TcpPeer::default();
        let round = Round::begin(&peer, [1; 16], Some(true)).await;
        let mut attempt = round.attempt();
        attempt.start_sockets(true, 1, true);
        attempt.socket_failed(true, TcpStage::Bind, &io::ErrorKind::AddrInUse.into());
        assert_eq!(
            attempt.error(&io::ErrorKind::NotConnected.into()).code,
            "TCP_BIND_FAILED"
        );
        attempt.start_sockets(true, 2, true);
        attempt.connected(Origin::Advertised, "[::1]:13132".parse().unwrap());
        attempt.deadline = Some(Instant::now());
        let err = attempt
            .timed::<()>(Phase::Connect, std::future::pending())
            .await
            .unwrap_err();
        let (error, report) = round.failed(&err);
        let report = report.unwrap();
        assert_eq!(error.code, "TCP_HANDSHAKE_TIMEOUT");
        assert_eq!(report.source, TcpSource::Advertised);
        assert_eq!(report.listener_port, Some(13132));
        assert_eq!(report.families[0].dial_count, 2);
        assert_eq!(report.families[0].bind_failures, 1);
        assert_eq!(report.stage, TcpStage::Connected);
        assert!(report.timings.handshake_ms.is_some());
    }

    #[tokio::test]
    async fn a_sync_timeout_has_no_socket_result() {
        let peer = TcpPeer::default();
        let round = Round::begin(&peer, [1; 16], None).await;
        let mut attempt = round.attempt();
        attempt.deadline = Some(Instant::now());
        let _ = attempt
            .timed::<()>(Phase::Sync, std::future::pending())
            .await;
        round.failed(&io::ErrorKind::TimedOut.into());
        let report = peer.snapshot().unwrap();
        assert_eq!(report.error.unwrap().code, "TCP_SIGNAL_TIMEOUT");
        assert!(report.timings.sync_ms.is_some() && report.families.is_empty());
    }
}
