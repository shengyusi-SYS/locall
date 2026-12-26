//! One TCP dial round owns the socket race and its monotonic clocks.
//! The public snapshot contains only phase durations and one row per family.
use super::{
    CONNECT_WAIT, SocketPath, TcpPeer,
    attempt::{elapsed_ms, signal_timeout, version},
};
use crate::{TcpAttempt, TcpFamilyResult, TcpSource, TcpStage, model::now_ms};
use std::io;
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

/// Keep clock origins local. A competing socket may still win after the
/// first failure in its family, including an inbound simultaneous open.
struct Family {
    started: Instant,
    pending: usize,
    result: TcpFamilyResult,
}

pub(super) struct Progress {
    pub(super) report: TcpAttempt,
    families: Vec<Family>,
}

impl Progress {
    fn new(report: TcpAttempt) -> Self {
        Self {
            report,
            families: Vec::new(),
        }
    }

    pub(super) fn snapshot(&self) -> TcpAttempt {
        let mut report = self.report.clone();
        let running = report.stage != TcpStage::Ready && report.error.is_none();
        report.families = self
            .families
            .iter()
            .map(|family| {
                let mut result = family.result.clone();
                if running && result.stage != TcpStage::Connected && family.pending > 0 {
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
            if f.stage != TcpStage::Connected && family.pending > 0 {
                f.elapsed_ms = elapsed_ms(family.started);
            }
            if Some(f.ip_version) == winner {
                f.stage = TcpStage::Ready;
                f.error = None;
                self.report.timings.connect_ms = Some(f.elapsed_ms);
            } else if winner.is_none() && f.stage != TcpStage::Connected {
                f.error.get_or_insert_with(|| f.stage.failure());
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

impl<'a> Attempt<'a> {
    pub(super) fn begin(tcp: &'a TcpPeer, source: TcpSource, ipv6: Option<bool>) -> Self {
        Self::track(&tcp.progress, source, ipv6)
    }

    pub(super) fn track(
        progress: &'a watch::Sender<Option<Progress>>,
        source: TcpSource,
        ipv6: Option<bool>,
    ) -> Self {
        let stage = if source == TcpSource::Fixed {
            TcpStage::Resolve
        } else {
            TcpStage::Handshake
        };
        progress.send_modify(|last| {
            if !matches!(last, Some(p) if p.report.stage == TcpStage::Ready) {
                *last = Some(Progress::new(TcpAttempt::new(source, ipv6, stage)));
            }
        });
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
                if p.report.stage == TcpStage::Ready || p.report.error.is_some() {
                    return false;
                }
                change(p);
                p.report.at = now_ms();
                true
            });
        }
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
            if result.is_err() && !matches!(phase, Phase::Connect) {
                if !matches!(phase, Phase::Ready) {
                    a.stage = TcpStage::Handshake;
                }
                a.error = Some(signal_timeout());
            }
        });
        result?
    }

    pub(super) fn start_sockets(self, ipv6: bool, dials: usize, listening: bool) {
        let stage = if dials == 0 {
            TcpStage::Accept
        } else {
            TcpStage::Dial
        };
        let pending = dials + usize::from(listening);
        self.update(|p| {
            if p.report.stage != TcpStage::Connected && p.report.stage != TcpStage::Dial {
                p.report.stage = stage;
            }
            let ip_version = version(ipv6);
            if let Some(f) = p
                .families
                .iter_mut()
                .find(|f| f.result.ip_version == ip_version)
            {
                f.pending += pending;
                if f.result.stage != TcpStage::Connected && stage == TcpStage::Dial {
                    f.result.stage = stage;
                    f.result.error = None;
                }
            } else {
                p.families.push(Family {
                    started: Instant::now(),
                    pending,
                    result: TcpFamilyResult {
                        ip_version,
                        stage,
                        elapsed_ms: 0.,
                        error: None,
                    },
                });
            }
        });
    }

    pub(super) fn socket_result(self, ipv6: bool, stage: TcpStage) {
        self.update(|p| {
            let Some(f) = p
                .families
                .iter_mut()
                .find(|f| f.result.ip_version == version(ipv6))
            else {
                return;
            };
            if stage == TcpStage::Connected {
                p.report.stage = stage;
                p.report
                    .timings
                    .connect_ms
                    .get_or_insert_with(|| elapsed_ms(f.started));
                f.result.error = None;
            } else {
                f.pending -= 1;
                if f.pending > 0 || f.result.stage == TcpStage::Connected {
                    return;
                }
                f.result.error = Some(stage.failure());
            }
            f.result.stage = stage;
            f.result.elapsed_ms = elapsed_ms(f.started);
        });
    }
}

impl TcpPeer {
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
                race.report.error = Some(race.report.stage.failure());
            }
            *state = Some(race);
            true
        });
    }

    pub(in crate::transport) fn invalidate(&self) {
        self.changed.send_replace(());
        self.retry_now();
        self.progress.send_if_modified(|state| {
            if matches!(state, Some(p) if p.report.stage != TcpStage::Ready) {
                *state = None;
                return true;
            }
            false
        });
    }

    pub(super) fn failed(&self) {
        self.progress.send_if_modified(|state| {
            let Some(p) = state else { return false };
            if p.report.stage == TcpStage::Ready {
                return false;
            }
            p.finish(None);
            let a = &mut p.report;
            a.at = now_ms();
            a.error.get_or_insert_with(|| a.stage.failure());
            true
        });
    }

    pub(super) fn ready(&self, path: &SocketPath) {
        let mut ready = TcpAttempt::ready(path);
        self.progress.send_modify(|state| {
            if let Some(p) = state.as_mut()
                && p.report.source == ready.source
                && p.report.error.is_none()
            {
                p.finish(ready.ip_version);
                ready.timings = p.report.timings;
                p.report = ready;
            } else {
                *state = Some(Progress::new(ready));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::carrier::Origin;
    use iroh::endpoint::transports::CustomAddr;

    #[tokio::test]
    async fn a_winner_keeps_the_exchange_and_does_not_fail_a_pending_listener() {
        let peer = TcpPeer::default();
        let service = std::sync::Mutex::default();
        let validation = peer.validate(Some(true), &service).unwrap();
        let attempt = Attempt::begin(&peer, TcpSource::Negotiated, None);
        attempt
            .timed(Phase::Exchange, async { Ok(()) })
            .await
            .unwrap();
        attempt.start_sockets(false, 1, true);
        attempt.start_sockets(true, 1, true);
        attempt.socket_result(false, TcpStage::Dial);
        attempt.socket_result(true, TcpStage::Connected);
        let connected = peer.progress.borrow().as_ref().unwrap().snapshot();
        peer.publish(SocketPath {
            local: CustomAddr::from_parts(1, &[1]),
            remote: CustomAddr::from_parts(1, &[2]),
            local_addr: "[::1]:1234".parse().unwrap(),
            peer_addr: "[::1]:2345".parse().unwrap(),
            origin: Origin::Punch,
        });
        // Ready arrived after subscription, before the path wait was polled.
        validation
            .wait(async {
                tokio::task::yield_now().await;
                Ok(iroh::endpoint::PathId::ZERO)
            })
            .await
            .unwrap();
        let report = peer.progress.borrow().as_ref().unwrap().snapshot();
        assert!(report.timings.exchange_ms.is_some() && report.timings.connect_ms.is_some());
        assert_eq!(report.families[1].stage, TcpStage::Ready);
        assert_eq!(
            report.timings.connect_ms,
            Some(connected.families[1].elapsed_ms)
        );
        assert!(report.families[0].error.is_none());
    }

    #[tokio::test]
    async fn a_sync_timeout_has_no_socket_result() {
        let peer = TcpPeer::default();
        let mut attempt = Attempt::begin(&peer, TcpSource::Negotiated, None);
        attempt.deadline = Some(Instant::now());
        let _ = attempt
            .timed::<()>(Phase::Sync, std::future::pending())
            .await;
        peer.failed();
        let report = peer.progress.borrow().as_ref().unwrap().snapshot();
        assert_eq!(report.error.unwrap().code, "TCP_SIGNAL_TIMEOUT");
        assert!(report.timings.sync_ms.is_some() && report.families.is_empty());
    }
}
