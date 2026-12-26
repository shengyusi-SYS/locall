//! One order for initial selection, revalidation and explicit optimization.
//! Only compare measurements within a tier. A preferred transport returning
//! from an outage can displace a fallback even when its RTT is higher.
use crate::{ConnectionPath, PathDecisionReason, PathStrategy, protocol::PathReview};
use iroh::endpoint::PathId;

impl PathStrategy {
    pub(super) fn selection_reason(self) -> PathDecisionReason {
        match self {
            Self::Latency => PathDecisionReason::Latency,
            Self::Bandwidth => PathDecisionReason::Bandwidth,
            Self::Direct | Self::Relay | Self::Tcp => PathDecisionReason::Quality,
        }
    }

    pub(super) fn tier(self, path: ConnectionPath) -> u8 {
        use ConnectionPath::{Direct, Relay, Tcp};
        match self {
            Self::Tcp => match path {
                Tcp => 0,
                Relay => 1,
                Direct => 2,
            },
            Self::Relay => u8::from(path != Relay),
            Self::Direct => u8::from(path == Relay),
            Self::Latency | Self::Bandwidth => 0,
        }
    }

    /// Start on a direct path when the preference has no measurements yet.
    pub(super) fn priority(self, path: ConnectionPath) -> (u8, u8) {
        let initial = match path {
            ConnectionPath::Direct => 0,
            ConnectionPath::Tcp => 1,
            ConnectionPath::Relay => 2,
        };
        (self.tier(path), initial)
    }

    pub(super) fn consider(self, current: ConnectionPath, candidate: ConnectionPath) -> bool {
        self.tier(candidate) <= self.tier(current)
    }

    pub(super) fn reviews(self, current: ConnectionPath, review: PathReview) -> bool {
        // Every automatic preference can compare relay stations within its
        // relay tier. Bandwidth still needs evidence from a live transfer.
        if current == ConnectionPath::Relay {
            return review == PathReview::Delivery || self != Self::Bandwidth;
        }
        match review {
            PathReview::Latency => {
                self == Self::Latency
                    || (current == ConnectionPath::Direct
                        && matches!(self, Self::Direct | Self::Relay))
            }
            PathReview::Delivery => matches!(self, Self::Latency | Self::Bandwidth | Self::Direct),
        }
    }

    pub(super) fn probes(
        self,
        current: ConnectionPath,
        candidate: ConnectionPath,
        selected: bool,
        review: PathReview,
    ) -> bool {
        match review {
            PathReview::Latency => self.consider(current, candidate),
            // A transfer trial needs another transport or another relay.
            // A higher tier returning already takes over without a trial.
            PathReview::Delivery => {
                !selected
                    && self.tier(current) == self.tier(candidate)
                    && (current != candidate || current == ConnectionPath::Relay)
            }
        }
    }

    pub(super) fn lowest_latency(
        self,
        paths: impl Iterator<Item = (PathId, ConnectionPath, f64)>,
        previous: Option<PathId>,
    ) -> Option<PathId> {
        let mut current = None;
        let mut count = 0;
        let (best, tier, rtt) = paths
            .map(|(id, path, ms)| (id, self.tier(path), ms))
            .inspect(|&(id, tier, ms)| {
                count += 1;
                if previous == Some(id) {
                    current = Some((tier, ms));
                }
            })
            .min_by(|a, b| a.1.cmp(&b.1).then(a.2.total_cmp(&b.2)).then(a.0.cmp(&b.0)))?;
        if count < 2 && current.is_some() {
            return None;
        }
        if let Some((old_tier, old)) = current
            && old_tier == tier
            && old - rtt < (old * 0.1).max(1.)
        {
            return previous;
        }
        Some(best)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConnectionPath::{Direct, Relay, Tcp};

    #[test]
    fn a_relay_trial_can_use_another_station_without_changing_tiers() {
        let trial = |strategy: PathStrategy, path, selected| {
            strategy.probes(Relay, path, selected, PathReview::Delivery)
        };
        assert!(!trial(PathStrategy::Direct, Relay, true));
        assert!(trial(PathStrategy::Direct, Relay, false));
        assert!(trial(PathStrategy::Relay, Relay, false));
        assert!(!trial(PathStrategy::Relay, Direct, false));
        assert!(!trial(PathStrategy::Tcp, Direct, false));
        assert!(trial(PathStrategy::Latency, Direct, false));
    }

    #[test]
    fn probes_respect_the_same_preference_and_margin_as_live_rtt() {
        let choose = |strategy: PathStrategy, kind, ms| {
            strategy.lowest_latency(
                [(PathId::ZERO, Direct, 40.), (PathId::from(1u32), kind, ms)].into_iter(),
                Some(PathId::ZERO),
            )
        };
        let stay = Some(PathId::ZERO);
        let change = Some(PathId::from(1u32));
        assert_eq!(choose(PathStrategy::Direct, Tcp, 38.), stay);
        assert_eq!(choose(PathStrategy::Direct, Tcp, 36.), change);
        assert_eq!(choose(PathStrategy::Direct, Relay, 5.), stay);
        assert_eq!(choose(PathStrategy::Latency, Relay, 5.), change);
        assert_eq!(choose(PathStrategy::Tcp, Relay, 65.), change);
        assert_eq!(choose(PathStrategy::Tcp, Tcp, 70.), change);
        assert!(PathStrategy::Bandwidth.consider(Direct, Relay));
        assert!(!PathStrategy::Tcp.consider(Tcp, Relay));
    }
}
