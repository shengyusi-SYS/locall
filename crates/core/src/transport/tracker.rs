//! In-memory infrastructure telemetry. No timers, extra probes or device IDs.
use std::{cell::RefCell, collections::BTreeMap, sync::Mutex, time::Duration};

use iroh::network_observation::{Activity, NetworkEvent, NetworkObserver, Outcome};
use tokio::time::{Instant, timeout_at};

use crate::{
    DiscoverySource, Station, StationKind as Kind, StationOrigin as Origin, StationResult,
    StationStatus as Status, model::now_ms,
};

type Key = (Kind, String);

// An address lookup polls its constituent streams in the calling task. Scope
// the collector to this single future: simultaneous local/remote lookups and
// background dials must never contribute to each other's results.
tokio::task_local! {
    static CHECK: Check;
}

pub(super) fn checking() -> bool {
    CHECK.try_with(|_| ()).is_ok()
}

struct Check {
    local: bool,
    deadline: Instant,
    results: RefCell<Vec<DiscoverySource>>,
}

pub(super) async fn collect(
    local: bool,
    query: impl Future<Output = ()>,
) -> (bool, Vec<DiscoverySource>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let check = Check {
        local,
        deadline,
        results: Default::default(),
    };
    CHECK
        .scope(check, async {
            let expired = timeout_at(deadline, query).await.is_err();
            let mut results = CHECK.with(|c| c.results.take());
            results.sort_by(|a, b| (&a.kind, &a.host).cmp(&(&b.kind, &b.host)));
            (expired, results)
        })
        .await
}

#[derive(Debug, Default)]
pub(super) struct Tracker(Mutex<BTreeMap<Key, Station>>);

fn new_station((kind, host): &Key, origin: Origin) -> Station {
    Station {
        kind: *kind,
        host: host.clone(),
        origin,
        status: Status::Untested,
        status_at: None,
        attempts: 0,
        in_flight: 0,
        successes: 0,
        failures: 0,
        cancelled: 0,
        last_attempt_at: None,
        last_result: None,
        last_failure: None,
        last_success_at: None,
        next_at: None,
        control_at: None,
        service_at: None,
    }
}

impl Tracker {
    pub(super) fn snapshot(&self) -> Vec<Station> {
        self.0.lock().unwrap().values().cloned().collect()
    }

    pub(super) fn register(&self, kind: Kind, host: String, origin: Origin) {
        self.0
            .lock()
            .unwrap()
            .entry((kind, host))
            .or_insert_with_key(|key| new_station(key, origin));
    }

    fn update(&self, key: &Key, f: impl FnOnce(&mut Station)) {
        let mut stations = self.0.lock().unwrap();
        if !stations.contains_key(key) {
            // Peers can introduce additional relay URLs. Bound only this
            // dynamic part; configured targets must never disappear.
            const MAX_DYNAMIC: usize = 32;
            if stations
                .values()
                .filter(|s| s.origin == Origin::Peer)
                .count()
                >= MAX_DYNAMIC
            {
                let oldest = stations
                    .iter()
                    .filter(|(_, s)| s.origin == Origin::Peer && s.in_flight == 0)
                    .min_by_key(|(_, s)| s.status_at.max(s.control_at).max(s.service_at))
                    .map(|(k, _)| k.clone());
                let Some(oldest) = oldest else { return };
                stations.remove(&oldest);
            }
            stations.insert(key.clone(), new_station(key, Origin::Peer));
        }
        f(stations.get_mut(key).unwrap());
    }

    pub(super) fn selected(&self, addr: &iroh::TransportAddr, service: bool) {
        if let Some(host) = super::links::relay_host(addr) {
            self.update(&(Kind::Relay, host), |s| {
                if service {
                    s.service_at = Some(now_ms())
                } else {
                    s.control_at = Some(now_ms())
                }
            });
        }
    }

    fn started(&self, key: &Key) {
        self.update(key, |s| {
            s.attempts += 1;
            s.in_flight += 1;
            s.last_attempt_at = Some(now_ms());
            s.next_at = None;
        });
    }

    pub(super) fn standby(&self, key: &Key, next: Duration) {
        self.transition(key, Status::Standby, Some(next));
    }

    pub(super) fn transition(&self, key: &Key, status: Status, next: Option<Duration>) {
        self.update(key, |s| {
            let now = now_ms();
            s.status = status;
            s.status_at = Some(now);
            s.next_at = next.map(|d| now + d.as_millis() as i64);
        });
    }

    fn completed(
        &self,
        key: &Key,
        status: Status,
        elapsed: Duration,
        http_status: Option<u16>,
        next: Option<Duration>,
    ) {
        let at = now_ms();
        let mut result = StationResult {
            local_record: None,
            at,
            status,
            elapsed_ms: elapsed.as_secs_f64() * 1000.0,
            http_status,
        };
        if matches!(key.0, Kind::PkarrLookup | Kind::DnsLookup) {
            let _ = CHECK.try_with(|c| {
                result.local_record = Some(c.local);
                if status == Status::Cancelled && Instant::now() >= c.deadline {
                    result.status = Status::TimedOut;
                }
                c.results.borrow_mut().push(DiscoverySource {
                    kind: key.0,
                    host: key.1.clone(),
                    result: result.clone(),
                });
            });
        }
        self.update(key, |s| {
            s.in_flight = s.in_flight.saturating_sub(1);
            match result.status {
                Status::Success | Status::NoAddress => {
                    s.successes += 1;
                    s.last_success_at = Some(at);
                }
                Status::Cancelled => {
                    s.cancelled += 1;
                    // Sibling attempts are dropped when a probe wins a race.
                    // Keep the last conclusive result visible.
                    if s.last_result
                        .as_ref()
                        .is_some_and(|r| r.status != Status::Cancelled)
                    {
                        return;
                    }
                }
                _ => {
                    s.failures += 1;
                    s.last_failure = Some(result.clone());
                }
            }
            s.next_at = next.map(|d| at + d.as_millis() as i64);
            s.status = result.status;
            s.status_at = Some(at);
            s.last_result = Some(result);
        });
    }

    pub(super) fn begin<'a>(&'a self, key: &'a Key) -> Probe<'a> {
        self.started(key);
        Probe {
            tracker: self,
            key,
            start: Instant::now(),
            pending: true,
        }
    }
}

// Local STUN and independent QAD are cancelled on network changes.
pub(super) struct Probe<'a> {
    tracker: &'a Tracker,
    key: &'a Key,
    start: Instant,
    pending: bool,
}

impl Probe<'_> {
    pub(super) fn finish(mut self, status: Status, next: Option<Duration>) {
        self.pending = false;
        self.tracker
            .completed(self.key, status, self.start.elapsed(), None, next);
    }
}

impl Drop for Probe<'_> {
    fn drop(&mut self) {
        if self.pending {
            self.tracker.completed(
                self.key,
                Status::Cancelled,
                self.start.elapsed(),
                None,
                None,
            );
        }
    }
}

impl NetworkObserver for Tracker {
    fn observe(&self, event: NetworkEvent) {
        let kind = match event.activity {
            Activity::Relay => Kind::Relay,
            Activity::Https => Kind::Https,
            Activity::QadV4 => Kind::QadV4,
            Activity::QadV6 => Kind::QadV6,
            Activity::PkarrPublish => Kind::PkarrPublish,
            Activity::PkarrLookup => Kind::PkarrLookup,
            Activity::DnsLookup => Kind::DnsLookup,
        };
        let key = (kind, event.host);
        let status = match event.outcome {
            Outcome::Configured => return self.register(kind, key.1, Origin::Builtin),
            Outcome::Started => return self.started(&key),
            Outcome::Closed => return self.transition(&key, Status::Closed, None),
            Outcome::Disconnected => return self.transition(&key, Status::Disconnected, None),
            Outcome::Succeeded => Status::Success,
            Outcome::NoAddress => Status::NoAddress,
            Outcome::Http(404) if kind == Kind::PkarrLookup => Status::Missing,
            Outcome::Http(401 | 403) => Status::Denied,
            Outcome::Http(_) | Outcome::Failed => Status::Failed,
            Outcome::ResolveFailed => Status::ResolveFailed,
            Outcome::Denied => Status::Denied,
            Outcome::Incompatible => Status::Incompatible,
            Outcome::InvalidRecord => Status::InvalidRecord,
            Outcome::TimedOut => Status::TimedOut,
            Outcome::Cancelled => Status::Cancelled,
        };
        let http = if let Outcome::Http(code) = event.outcome {
            Some(code)
        } else {
            None
        };
        self.completed(&key, status, event.elapsed, http, event.next_in);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_siblings_do_not_hide_success_or_invent_failures() {
        let tracker = Tracker::default();
        let key = (Kind::QadV4, String::from("probe.example:7842"));
        tracker.register(key.0, key.1.clone(), Origin::Builtin);
        assert_eq!(tracker.snapshot()[0].status, Status::Untested);
        let slower = tracker.begin(&key);
        tracker.begin(&key).finish(Status::Success, None);
        drop(slower);
        let station = tracker.snapshot().pop().unwrap();
        assert_eq!(
            (
                station.attempts,
                station.successes,
                station.cancelled,
                station.failures,
                station.in_flight
            ),
            (2, 1, 1, 0, 0)
        );
        assert_eq!(station.status, Status::Success);
        tracker
            .begin(&key)
            .finish(Status::TimedOut, Some(Duration::from_secs(10)));
        let failed = tracker.snapshot().pop().unwrap();
        assert_eq!(failed.status, Status::TimedOut);
        assert_eq!(failed.last_success_at, station.last_success_at);
        assert!(failed.next_at > failed.last_attempt_at);
        tracker.standby(&key, Duration::from_secs(25));
        let idle = tracker.snapshot().pop().unwrap();
        assert_eq!((idle.status, idle.attempts), (Status::Standby, 3));
        assert_eq!(idle.last_failure.unwrap().status, Status::TimedOut);
    }

    #[test]
    fn selected_roles_are_independent_of_login_and_redact_urls() {
        let tracker = Tracker::default();
        let relay = iroh::TransportAddr::Relay(
            "https://relay.example/hidden?token=redacted"
                .parse()
                .unwrap(),
        );
        for outcome in [Outcome::Started, Outcome::Succeeded] {
            tracker.observe(NetworkEvent {
                activity: Activity::Relay,
                host: "relay.example".into(),
                outcome,
                elapsed: Duration::ZERO,
                next_in: None,
            });
        }
        assert!(tracker.snapshot()[0].control_at.is_none());
        tracker.selected(&relay, false);
        assert!(tracker.snapshot()[0].service_at.is_none());
        tracker.selected(&relay, true);
        let rows = tracker.snapshot();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host, "relay.example");
        assert!(rows[0].control_at.is_some() && rows[0].service_at.is_some());
        assert_eq!(rows[0].successes, 1);
    }
}
