//! Evidence belongs to one service session. The provider compares paths, even
//! when only the consumer can see the loss on its outgoing packets.
mod bandwidth;

use std::{collections::VecDeque, sync::Arc, time::Duration};

use iroh::endpoint::PathId;
use tokio::time::Instant;

pub(super) use super::super::links::SampleWindow as Window;
use super::{
    Node, Result, ServiceDirection, ServiceRequest, Session, TransportRuntime, demand::Demand,
    links::Route, routing::unavailable,
};
use crate::{
    AdaptivePath, ConnectionPath, PathDecisionReason, PathPreference, PathStrategy,
    protocol::PathReview,
};

const RECHECK: Duration = Duration::from_secs(30);

enum Action {
    Notify(PathReview),
    Compare(PathReview),
    Select(PathId),
}

#[derive(Default)]
enum Review {
    #[default]
    Idle,
    Requested,
    Checking(Option<PathId>),
    Confirm(PathId),
    Delivering,
}

#[derive(Clone, Copy)]
struct Observation {
    window: Window,
    provider: bool,
    strategy: PathStrategy,
    path: ConnectionPath,
    demand: Demand,
    recovering: bool,
    faster: Option<PathId>,
}

#[derive(Default)]
pub(super) struct Quality {
    transfer: bandwidth::Transfer,
    fastest: Option<PathId>,
    healthy: VecDeque<f64>,
    streak: u8,
    measuring: bool,
    review: Review,
    next_check: Option<Instant>,
    pub(super) revision: u64,
    // A sample also depends on every port active between its two readings.
    delivery_revision: u64,
}

impl Quality {
    pub(super) fn invalidate_delivery(&mut self) {
        self.delivery_revision += 1;
    }

    pub(super) fn pause(&mut self) {
        self.revision += 1;
        self.invalidate_delivery();
        self.transfer = Default::default();
        self.fastest = None;
        self.streak = 0;
        self.review = Review::Idle;
    }

    pub(super) fn measuring(&mut self) {
        self.pause();
        self.measuring = true;
    }

    pub(super) fn reset(&mut self, tcp: bool) {
        self.pause();
        self.healthy.clear();
        self.next_check = tcp.then(|| Instant::now() + RECHECK);
    }

    pub(super) fn request(&mut self, review: PathReview) {
        match review {
            PathReview::Delivery if !matches!(self.review, Review::Delivering) => {
                self.transfer.requested = true
            }
            PathReview::Latency if matches!(self.review, Review::Idle) => {
                self.review = Review::Requested
            }
            _ => {}
        }
    }

    pub(super) fn recheck(&mut self) {
        self.pause();
        self.next_check = None;
    }

    // Both ends apply the same cooldown. Only a comparable transfer can
    // suppress another review after that cooldown.
    pub(super) fn selected(&mut self, choice: &AdaptivePath) {
        if choice.compared_bytes_per_second.is_none()
            && !matches!(
                choice.reason,
                PathDecisionReason::Inconclusive | PathDecisionReason::Realtime
            )
        {
            return;
        }
        self.streak = 0;
        self.review = Review::Idle;
        self.transfer = bandwidth::Transfer::after_trial(choice.compared_bytes_per_second);
        self.next_check = Some(Instant::now() + RECHECK);
    }

    fn degraded(&mut self, window: Window) -> bool {
        let loss = window.sent >= 100 && window.lost * 100 >= window.sent * 3;
        let mut baseline = self.healthy.iter().copied().collect::<Vec<_>>();
        let delay = if baseline.len() >= 3 {
            baseline.sort_unstable_by(f64::total_cmp);
            let n = baseline.len();
            let median = (baseline[(n - 1) / 2] + baseline[n / 2]) / 2.;
            window.rtt_ms >= median * 1.5 && window.rtt_ms >= median + 20.
        } else {
            false
        };
        if loss || delay {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 0;
            if self.healthy.len() == 6 {
                self.healthy.pop_front();
            }
            self.healthy.push_back(window.rtt_ms);
        }
        self.streak >= 2
    }

    fn observe(&mut self, sample: Observation, now: Instant) -> Option<Action> {
        let Observation {
            window,
            provider,
            strategy,
            path,
            recovering,
            demand,
            faster,
        } = sample;
        let waiting = self.next_check.is_some_and(|at| at > now);
        let previous_fastest = self.fastest.take();
        if std::mem::take(&mut self.measuring) || matches!(self.review, Review::Delivering) {
            return None;
        }
        if !window.continuous {
            self.pause();
            return None;
        }

        if strategy.reviews(path, PathReview::Delivery)
            && self.transfer.ready(
                window,
                demand,
                provider && strategy == PathStrategy::Bandwidth,
            )
            && !waiting
            && !matches!(self.review, Review::Checking(_))
        {
            self.next_check = Some(now + RECHECK);
            if !provider {
                return Some(Action::Notify(PathReview::Delivery));
            }
            self.review = Review::Delivering;
            return Some(Action::Compare(PathReview::Delivery));
        }
        if !window.active || strategy == PathStrategy::Bandwidth {
            self.review = Review::Idle;
            self.streak = 0;
            return None;
        }

        if strategy.reviews(path, PathReview::Latency) && self.degraded(window) {
            if provider && !waiting {
                self.request(PathReview::Latency);
            } else if !provider && self.streak == 2 {
                return Some(Action::Notify(PathReview::Latency));
            }
        }
        if !provider {
            return None;
        }
        let previous = match self.review {
            // A slow relay probe can span several active windows. Keep the
            // first win until the second probe finishes or sampling breaks.
            Review::Checking(_) => return None,
            Review::Confirm(id) => Some(id),
            _ if !waiting && (recovering || matches!(self.review, Review::Requested)) => {
                self.next_check = Some(now + RECHECK);
                None
            }
            _ => {
                // Do not undo a measured improvement just because the path
                // that stalled the transfer still has a shorter RTT.
                if !waiting && !self.transfer.busy() {
                    self.fastest = faster;
                    if let Some(id) = faster
                        && previous_fastest == Some(id)
                    {
                        return Some(Action::Select(id));
                    }
                }
                return None;
            }
        };
        self.review = Review::Checking(previous);
        Some(Action::Compare(PathReview::Latency))
    }

    fn finish(&mut self, revision: u64, faster: Option<PathId>) -> bool {
        if revision != self.revision {
            return false;
        }
        let Review::Checking(previous) = self.review else {
            return false;
        };
        self.review = Review::Idle;
        if let Some(id) = faster {
            if previous == Some(id) {
                return true;
            }
            self.review = Review::Confirm(id);
        }
        false
    }
}

/// A review is scoped to a single connection, primary path and local network.
/// Port counts must also stay stable within each delivery sample.
struct Selection<'a> {
    runtime: &'a TransportRuntime,
    node: &'a Node,
    session: &'a Session,
    previous: PathPreference,
    route: Route,
    revision: u64,
}

impl TransportRuntime {
    pub(super) fn refresh_quality(
        &self,
        node: &Node,
        session: &Arc<Session>,
        direction: ServiceDirection,
        window: Window,
    ) {
        if self.measurement_busy() {
            session.quality.lock().unwrap().measuring();
            return;
        }
        let Some((previous, route)) = session.automatic_route() else {
            return;
        };
        if window.path != route.id || route.reason == PathDecisionReason::Trial {
            return;
        }
        let provider = direction == ServiceDirection::Incoming;
        let sample = Observation {
            window,
            provider,
            strategy: previous.strategy,
            path: route.path,
            demand: session.demand(),
            recovering: provider
                && route.path == ConnectionPath::Tcp
                && route.reason == PathDecisionReason::Quality
                && session.has_path(ConnectionPath::Direct),
            faster: provider
                .then(|| session.latency_path(&previous, false))
                .flatten()
                .filter(|id| *id != route.id),
        };
        let (revision, action) = {
            let mut quality = session.quality.lock().unwrap();
            let Some(action) = quality.observe(sample, Instant::now()) else {
                return;
            };
            (quality.revision, action)
        };
        let (session, node, runtime) = (session.clone(), node.clone(), self.clone());
        self.spawn(async move {
            let mut selection = Selection {
                runtime: &runtime,
                node: &node,
                session: &session,
                previous,
                route,
                revision,
            };
            let result = match action {
                Action::Select(id) => {
                    selection
                        .switch(AdaptivePath::new(
                            id.to_string(),
                            PathDecisionReason::Latency,
                        ))
                        .await
                }
                Action::Notify(review) => {
                    session
                        .request(
                            &node,
                            ServiceRequest::ReviewPath {
                                review,
                                path_id: selection.route.id.to_string(),
                            },
                        )
                        .await
                }
                Action::Compare(PathReview::Latency) => selection.compare_latency().await,
                Action::Compare(PathReview::Delivery) => selection.review_delivery().await,
            };
            if let Err(error) = result {
                tracing::debug!(%error, "Path review ended without a new selection");
            }
        });
    }
}

impl Selection<'_> {
    fn current(&self) -> bool {
        self.session.connection.close_reason().is_none()
            && self
                .session
                .automatic_route()
                .is_some_and(|(p, r)| p == self.previous && r.same_primary(&self.route))
    }

    fn valid(&self) -> bool {
        self.current() && self.session.quality.lock().unwrap().revision == self.revision
    }

    // Negotiation and sampling never hold up a manual selection.
    async fn switch(&mut self, choice: AdaptivePath) -> Result<()> {
        let _change = self.session.routing.changes.lock().await;
        if self.runtime.measurement_busy() || !self.valid() {
            return Err(unavailable());
        }
        self.session.eligible(&choice.id)?;
        let preference = PathPreference {
            adaptive: Some(choice),
            ..self.previous.clone()
        };
        self.runtime
            .commit_selection(self.node, self.session, preference, Some(self.revision))
            .await?;
        (self.previous, self.route) = self.session.automatic_route().ok_or_else(unavailable)?;
        self.revision = self.session.quality.lock().unwrap().revision;
        Ok(())
    }

    // For throughput trials use RTT only to choose one validated alternative.
    // The receiving application's actual progress decides whether to keep it.
    async fn alternative(&self, review: PathReview) -> Result<PathId> {
        self.runtime
            .prepare_candidates(self.node, self.session)
            .await;
        if !self.valid() {
            return Err(unavailable());
        }
        let strategy = self.previous.strategy;
        let current = self.route.path;
        let probes = self
            .session
            .probe_paths(self.node, |kind, selected| {
                strategy.probes(current, kind, selected, review)
            })
            .await?;
        if review == PathReview::Latency {
            let id = self.route.id.to_string();
            if !probes
                .iter()
                .any(|p| p.path_id == id && p.comparable(current))
            {
                return Err(unavailable());
            }
        }
        self.session
            .best_probe(strategy, &probes)
            .ok_or_else(unavailable)
    }

    async fn compare_latency(&mut self) -> Result<()> {
        let winner = self.alternative(PathReview::Latency).await.ok();
        let confirmed = self
            .session
            .quality
            .lock()
            .unwrap()
            .finish(self.revision, winner);
        if let Some(id) = winner
            && confirmed
        {
            self.switch(AdaptivePath::new(
                id.to_string(),
                self.previous.strategy.selection_reason(),
            ))
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEALTHY: Window = Window {
        path: PathId::ZERO,
        continuous: true,
        active: true,
        bytes_per_second: 100_000,
        sent: 100,
        lost: 0,
        rtt_ms: 40.,
    };

    const OBSERVATION: Observation = Observation {
        window: HEALTHY,
        provider: true,
        strategy: PathStrategy::Latency,
        path: ConnectionPath::Direct,
        demand: Demand {
            blocked: false,
            receiver_blocked: false,
            realtime: false,
        },
        recovering: false,
        faster: None,
    };

    #[test]
    fn an_incomplete_trial_allows_the_same_stalled_transfer_to_retry_after_cooldown() {
        let mut quality = Quality::default();
        let mut sample = OBSERVATION;
        sample.demand.blocked = true;
        let now = Instant::now();
        for reason in [
            PathDecisionReason::Inconclusive,
            PathDecisionReason::Realtime,
        ] {
            quality.selected(&AdaptivePath::new("0".into(), reason));
            for _ in 0..2 {
                assert!(quality.observe(sample, now).is_none());
            }
            assert!(matches!(
                quality.observe(sample, now + RECHECK * 2),
                Some(Action::Compare(PathReview::Delivery))
            ));
        }

        let mut choice = AdaptivePath::new("0".into(), PathDecisionReason::Restored);
        choice.compared_bytes_per_second = Some(sample.window.bytes_per_second);
        quality.selected(&choice);
        for _ in 0..2 {
            assert!(quality.observe(sample, now + RECHECK * 2).is_none());
        }
    }

    #[test]
    fn a_steady_transfer_is_not_repeatedly_moved_between_transports() {
        let mut transfer = bandwidth::Transfer::default();
        let sample = |t: &mut bandwidth::Transfer, rate| {
            t.ready(
                Window {
                    bytes_per_second: rate,
                    ..HEALTHY
                },
                Demand::default(),
                true,
            )
        };
        for rate in [100_000, 100, 100_000] {
            assert!(!sample(&mut transfer, rate));
        }
        assert!(sample(&mut transfer, 100_000));
        transfer = bandwidth::Transfer::after_trial(Some(100_000));
        for rate in [100_000, 92_000, 80_000, 62_000] {
            assert!(!sample(&mut transfer, rate));
        }
        assert!(sample(&mut transfer, 60_000));
    }

    #[test]
    fn low_rates_need_sustained_pressure_and_interactive_traffic_takes_priority() {
        let mut q = Quality::default();
        let mut sample = Observation {
            strategy: PathStrategy::Direct,
            path: ConnectionPath::Relay,
            ..OBSERVATION
        };
        sample.window.bytes_per_second = 900;
        let now = Instant::now();
        for _ in 0..3 {
            assert!(q.observe(sample, now).is_none());
        }
        sample.demand.blocked = true;
        sample.demand.realtime = true;
        for _ in 0..2 {
            assert!(q.observe(sample, now).is_none());
        }
        sample.demand.realtime = false;
        sample.window.active = false;
        sample.window.bytes_per_second = 0;
        assert!(q.observe(sample, now).is_none());
        assert!(matches!(
            q.observe(sample, now),
            Some(Action::Compare(PathReview::Delivery))
        ));
    }

    #[test]
    fn a_slow_fallback_can_confirm_a_backup_across_long_probes() {
        let mut q = Quality::default();
        let mut sample = Observation {
            strategy: PathStrategy::Direct,
            path: ConnectionPath::Relay,
            ..OBSERVATION
        };
        let mut now = Instant::now();
        let mut tick = |q: &mut Quality, sample| {
            now += Duration::from_secs(5);
            q.observe(sample, now)
        };
        for _ in 0..3 {
            assert!(tick(&mut q, sample).is_none());
        }
        sample.window.rtt_ms = 4_500.;
        assert!(tick(&mut q, sample).is_none());
        for confirmed in [false, true] {
            assert!(matches!(
                tick(&mut q, sample),
                Some(Action::Compare(PathReview::Latency))
            ));
            assert!(tick(&mut q, sample).is_none());
            assert_eq!(q.finish(q.revision, Some(PathId::MAX)), confirmed);
        }
    }

    #[test]
    fn remote_pressure_is_consumed_once_even_when_the_transfer_stops() {
        let mut q = Quality::default();
        q.request(PathReview::Delivery);
        let idle = Observation {
            window: Window {
                active: false,
                bytes_per_second: 0,
                ..HEALTHY
            },
            ..OBSERVATION
        };
        let now = Instant::now();
        assert!(matches!(
            q.observe(idle, now),
            Some(Action::Compare(PathReview::Delivery))
        ));
        q.review = Review::Idle;
        assert!(q.observe(idle, now + RECHECK).is_none());
    }

    #[test]
    fn an_rtt_win_needs_confirmation_and_cannot_undo_a_delivery_win() {
        let mut q = Quality::default();
        let now = Instant::now();
        let sample = Observation {
            faster: Some(PathId::MAX),
            ..OBSERVATION
        };
        assert!(q.observe(sample, now).is_none());
        assert!(matches!(
            q.observe(sample, now),
            Some(Action::Select(PathId::MAX))
        ));
        q.selected(&AdaptivePath {
            id: "0".into(),
            reason: PathDecisionReason::Delivery,
            compared_bytes_per_second: Some(100_000),
        });
        for _ in 0..3 {
            assert!(q.observe(sample, now + RECHECK * 2).is_none());
        }
    }

    #[test]
    fn consumer_reports_once_per_active_episode_and_discards_old_baseline() {
        let mut quality = Quality::default();
        let mut notify = |window| {
            matches!(
                quality.observe(
                    Observation {
                        window,
                        provider: false,
                        strategy: PathStrategy::Direct,
                        ..OBSERVATION
                    },
                    Instant::now()
                ),
                Some(Action::Notify(PathReview::Latency))
            )
        };
        for _ in 0..3 {
            assert!(!notify(HEALTHY));
        }
        let delay = Window {
            rtt_ms: 60.,
            ..HEALTHY
        };
        let lossy = Window { lost: 3, ..HEALTHY };
        assert!(!notify(delay));
        assert!(!notify(Window {
            active: false,
            ..HEALTHY
        }));
        assert!(!notify(lossy));
        assert!(notify(delay));
        assert!(!notify(lossy));
        quality.reset(false);
        assert!(!quality.degraded(delay));
        assert!(!quality.degraded(delay));
    }

    #[test]
    fn recovery_needs_business_traffic_and_two_wins_on_the_same_path() {
        let mut quality = Quality::default();
        quality.reset(true);
        let now = Instant::now();
        let check = |q: &mut Quality, seconds, active| {
            matches!(
                q.observe(
                    Observation {
                        window: Window { active, ..HEALTHY },
                        strategy: PathStrategy::Direct,
                        path: ConnectionPath::Tcp,
                        recovering: true,
                        ..OBSERVATION
                    },
                    now + Duration::from_secs(seconds)
                ),
                Some(Action::Compare(PathReview::Latency))
            )
        };
        assert!(!check(&mut quality, 25, true));
        assert!(!check(&mut quality, 30, false));
        assert!(check(&mut quality, 35, true));
        assert!(!quality.finish(quality.revision, Some(PathId::ZERO)));
        assert!(check(&mut quality, 40, true));
        assert!(!quality.finish(quality.revision, Some(PathId::MAX)));
        assert!(check(&mut quality, 45, true));
        assert!(quality.finish(quality.revision, Some(PathId::MAX)));
    }
}
