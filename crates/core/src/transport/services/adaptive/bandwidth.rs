//! Compare one live transfer using receiving counters, never queued writes.
use super::{
    AdaptivePath, Demand, Duration, Instant, PathDecisionReason, PathStrategy, Quality, Result,
    Selection, ServiceRequest, Session, Window, unavailable,
};
use crate::protocol::{Delivery, PathReview, Response};

const MIN_RATE: u64 = 32 * 1024;
const SAMPLE: Duration = Duration::from_secs(4);

/// A sender can report pressure even when the receiver observes zero progress.
#[derive(Default)]
pub(super) struct Transfer {
    streak: u8,
    pub(super) requested: bool,
    tried: Option<u64>,
}

impl Transfer {
    pub(super) fn busy(&self) -> bool {
        self.streak > 0 || self.requested || self.tried.is_some()
    }

    pub(super) fn after_trial(tried: Option<u64>) -> Self {
        Self {
            tried,
            ..Self::default()
        }
    }

    pub(super) fn ready(&mut self, window: Window, demand: Demand, bandwidth: bool) -> bool {
        let requested = std::mem::take(&mut self.requested);
        if demand.realtime
            || demand.receiver_blocked
            || !(window.active || demand.blocked || requested)
        {
            *self = Self::default();
            return false;
        }
        // A sustained slowdown or a new transfer warrants another comparison.
        if self
            .tried
            .is_some_and(|rate| rate != 0 && window.bytes_per_second * 10 >= rate * 7)
        {
            self.streak = 0;
            return false;
        }
        if demand.blocked || (bandwidth && window.bytes_per_second >= MIN_RATE) {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 0;
        }
        requested || self.streak >= 2
    }
}

impl Quality {
    fn delivery(&self, received: u64, ports: usize, demand: Demand) -> Option<Delivery> {
        (demand.realtime || !demand.receiver_blocked).then_some(Delivery {
            received,
            blocked: demand.blocked,
            realtime: demand.realtime,
            ports,
            revision: self.delivery_revision,
        })
    }
}

impl Session {
    pub(in crate::transport::services) fn delivery(&self, path_id: &str) -> Result<Delivery> {
        self.with_automatic_route(|pref, route| {
            if route.id.to_string() != path_id
                || !pref.strategy.reviews(route.path, PathReview::Delivery)
            {
                return None;
            }
            let demand = self.demand();
            let quality = self.quality.lock().unwrap();
            quality.delivery(self.activity.totals().1, route.members.len(), demand)
        })
        .flatten()
        .ok_or_else(unavailable)
    }
}

struct Sample {
    at: Instant,
    ends: [Delivery; 2],
}

enum Trial {
    Faster(u64),
    NoGain,
    Realtime,
}

impl Sample {
    fn added_ports(&self, previous: &Self) -> bool {
        self.ends
            .iter()
            .zip(&previous.ends)
            .any(|(a, b)| a.ports > b.ports)
    }

    fn rates(&self, previous: &Self) -> Result<[u64; 2]> {
        let seconds = (self.at - previous.at).as_secs_f64();
        let mut rates = [0; 2];
        for (i, (a, b)) in previous.ends.iter().zip(&self.ends).enumerate() {
            if a.revision != b.revision || a.ports != b.ports {
                return Err(unavailable());
            }
            rates[i] = (b.received.saturating_sub(a.received) as f64 / seconds) as u64;
        }
        Ok(rates)
    }

    fn dominant(&self, before: &Self) -> Result<(usize, u64, bool)> {
        let rates = self.rates(before)?;
        // A stalled transfer can still carry requests in the reverse direction.
        // Prioritize the receiver opposite a persistently blocked writer.
        let pressured = |i: usize| self.ends[1 - i].blocked && before.ends[1 - i].blocked;
        let i = usize::from((pressured(1), rates[1]) > (pressured(0), rates[0]));
        Ok((i, rates[i], pressured(i)))
    }

    fn trial_rate(&self, before: &Self, direction: usize) -> Result<u64> {
        let (receiver, rate, blocked) = self.dominant(before)?;
        if receiver != direction || (rate == 0 && !blocked) {
            // The application changed direction or stopped sending.
            return Err(unavailable());
        }
        Ok(rate)
    }
}

impl Selection<'_> {
    // Either end can see interactive traffic before the first packet reaches
    // the other. Stop comparing without moving a live channel a second time.
    async fn sample(&self) -> Result<Option<Sample>> {
        let path_id = self.route.id.to_string();
        let request = ServiceRequest::Delivery {
            path_id: path_id.clone(),
        };
        let reply = self.session.exchange(self.node, request).await;
        let local = self.session.delivery(&path_id)?;
        if !self.valid() {
            return Err(unavailable());
        }
        // A missing reply must not force a rollback over local live traffic.
        if local.realtime {
            return Ok(None);
        }
        let Response::Delivered(peer) = reply? else {
            return Err(unavailable());
        };
        Ok((!peer.realtime).then_some(Sample {
            at: Instant::now(),
            ends: [local, peer],
        }))
    }

    async fn trial(&self, direction: usize, baseline: u64) -> Result<Trial> {
        // Require two consecutive windows. A late port can restart the
        // sample within the same trial, never extend it beyond four windows.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(mut start) = self.sample().await? else {
            return Ok(Trial::Realtime);
        };
        let mut mid = None;
        for _ in 0..4 {
            tokio::time::sleep(SAMPLE / 2).await;
            let Some(end) = self.sample().await? else {
                return Ok(Trial::Realtime);
            };
            let previous = mid.as_ref().unwrap_or(&start);
            if end.added_ports(previous) {
                start = end;
                mid = None;
                continue;
            }
            if end.trial_rate(previous, direction)? <= baseline {
                return Ok(Trial::NoGain);
            }
            if mid.is_some() {
                let rate = end.rates(&start)?[direction];
                return Ok(if rate >= baseline + baseline / 5 {
                    Trial::Faster(rate)
                } else {
                    Trial::NoGain
                });
            }
            mid = Some(end);
        }
        Err(unavailable())
    }

    pub(super) async fn review_delivery(&mut self) -> Result<()> {
        let revision = self.revision;
        let result = self.compare_bandwidth().await;
        if self.route.reason == PathDecisionReason::Trial {
            self.cancel_trial().await?;
        }
        let mut quality = self.session.quality.lock().unwrap();
        if quality.revision == revision && matches!(quality.review, super::Review::Delivering) {
            quality.review = super::Review::Idle;
        }
        result
    }

    // A disappeared original, a change of egress or a failed acknowledgement
    // can leave the trial as the last coordinated choice. Release just that
    // choice, under the same lock as a user's manual selection.
    async fn cancel_trial(&self) -> Result<()> {
        let _change = self.session.routing.changes.lock().await;
        let mut preference = self.session.routing.preference();
        if preference == self.previous {
            preference.adaptive = None;
            self.runtime
                .restore_selection(self.node, self.session, Some(preference))
                .await?;
        }
        Ok(())
    }

    async fn compare_bandwidth(&mut self) -> Result<()> {
        let candidate = self.alternative(PathReview::Delivery).await?.to_string();
        let bandwidth = self.previous.strategy == PathStrategy::Bandwidth;
        let Some(before) = self.sample().await? else {
            return Ok(());
        };
        tokio::time::sleep(SAMPLE).await;
        let Some(after) = self.sample().await? else {
            return Ok(());
        };
        let (direction, baseline, blocked) = after.dominant(&before)?;
        if !blocked && (!bandwidth || baseline < MIN_RATE) {
            return Ok(());
        }

        let original = self.route.id.to_string();
        self.switch(AdaptivePath::new(
            candidate.clone(),
            PathDecisionReason::Trial,
        ))
        .await?;
        let outcome = self.trial(direction, baseline).await;
        if self.runtime.measurement_busy() {
            drop(self.runtime.measurement_slot.acquire().await);
        }
        if !self.current() {
            return Ok(());
        }
        let revision = self.session.quality.lock().unwrap().revision;
        let (id, reason, compared_bytes_per_second) = match outcome {
            Ok(Trial::Realtime) => (candidate, PathDecisionReason::Realtime, None),
            Ok(Trial::Faster(rate)) if revision == self.revision => {
                let reason = if bandwidth {
                    PathDecisionReason::Bandwidth
                } else {
                    PathDecisionReason::Delivery
                };
                (candidate, reason, Some(rate))
            }
            Ok(Trial::NoGain) if revision == self.revision => {
                (original, PathDecisionReason::Restored, Some(baseline))
            }
            _ => (original, PathDecisionReason::Inconclusive, None),
        };
        // A speed test invalidates the sample but must not strand a trial.
        // switch checks the exact trial, preference and exit under the lock.
        self.revision = revision;
        self.switch(AdaptivePath {
            id,
            reason,
            compared_bytes_per_second,
        })
        .await
    }
}

#[test]
fn a_stalled_transfer_can_have_return_traffic_but_not_change_port_counts() {
    let at = Instant::now();
    let mut quality = Quality::default();
    let selection = quality.revision;
    // A port can join during warmup. Only changes inside the sample invalidate it.
    quality.invalidate_delivery();
    let end = |quality: &Quality, received, blocked| {
        quality
            .delivery(
                received,
                2,
                Demand {
                    blocked,
                    ..Demand::default()
                },
            )
            .unwrap()
    };
    let before = Sample {
        at,
        ends: [end(&quality, 0, true), end(&quality, 0, false)],
    };
    let mut after = Sample {
        at: at + SAMPLE,
        ends: [end(&quality, 400, true), end(&quality, 0, false)],
    };
    assert_eq!(after.dominant(&before).unwrap(), (1, 0, true));
    assert_eq!(after.trial_rate(&before, 1).unwrap(), 0);
    after.ends[0].blocked = false;
    assert!(after.trial_rate(&before, 1).is_err());
    after.ends[1].ports = 3;
    assert!(after.added_ports(&before));
    after.ends[1].ports = 1;
    assert!(!after.added_ports(&before));
    assert!(after.dominant(&before).is_err());
    // The peer lost and replaced one port before the second reading.
    quality.invalidate_delivery();
    quality.invalidate_delivery();
    after.ends[1] = end(&quality, 0, false);
    assert_eq!(quality.revision, selection);
    assert!(after.dominant(&before).is_err());
}
