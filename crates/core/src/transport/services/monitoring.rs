use std::{
    sync::{
        Mutex,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::time::Instant;

use super::{History, Session, adaptive::Window};
use crate::{
    CoreError, LinkEnd, ServiceAttempt, ServiceTraffic, ServiceTrafficRate, model::now_ms,
};

/// Observations for one device, service and direction in this forwarding run.
#[derive(Default)]
pub(super) struct Activity {
    pub(super) tcp: super::tcp::ServiceTcp,
    sent: AtomicU64,
    received: AtomicU64,
    last_received_at: AtomicI64,
    progress: Mutex<Progress>,
}

#[derive(Default)]
struct Progress {
    history: History,
    last_attempt: Option<ServiceAttempt>,
    sample: Option<TrafficSample>,
    rate: Option<ServiceTrafficRate>,
}

#[derive(Clone, Copy)]
struct TrafficSample {
    at: Instant,
    sent: u64,
    received: u64,
}

impl Activity {
    pub(super) fn sent(&self, bytes: usize) {
        self.sent.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub(super) fn received(&self, bytes: usize) {
        self.received.fetch_add(bytes as u64, Ordering::Relaxed);
        let now = now_ms();
        let previous = self.last_received_at.swap(now, Ordering::Relaxed);
        // Keep normal reads lock-free. Only whole-second gaps spanning a
        // recorded path loss belong in the timeline.
        if previous != 0 && now - previous >= 1000 {
            self.progress
                .lock()
                .unwrap()
                .history
                .received_after_gap(previous, now);
        }
    }

    pub(super) fn idle(&self) {
        self.last_received_at.store(0, Ordering::Relaxed);
    }

    pub(super) fn attempt(&self, endpoint_id: &str, error: Option<CoreError>) {
        self.progress.lock().unwrap().last_attempt = Some(ServiceAttempt {
            at: now_ms(),
            endpoint_id: endpoint_id.to_owned(),
            error,
        });
    }

    pub(super) fn totals(&self) -> (u64, u64) {
        (
            self.sent.load(Ordering::Relaxed),
            self.received.load(Ordering::Relaxed),
        )
    }

    pub(super) fn history(&self) -> crate::LinkHistory {
        let mut snapshot = self.progress.lock().unwrap().history.snapshot();
        let since = snapshot.now - crate::transport::links::WINDOW_MS;
        snapshot.tcp_attempt = self.tcp.snapshot(since);
        snapshot
    }

    pub(super) fn reset_counters(&self) {
        let mut progress = self.progress.lock().unwrap();
        progress.sample = None;
        progress.rate = None;
    }

    // Sample on route changes and maintenance ticks. A failed access to the
    // target remains a timestamped ServiceAttempt, not a standing path error.
    pub(super) fn observe(
        &self,
        session: Option<&Session>,
        ended: Option<LinkEnd>,
    ) -> (bool, Option<Window>) {
        let mut progress = self.progress.lock().unwrap();
        let now = now_ms();
        let window = if session.is_none_or(|s| s.connection.close_reason().is_none()) {
            progress
                .history
                .record(now, session.and_then(Session::reading), None, ended)
        } else {
            None
        };
        (
            progress.last_attempt.is_some() || progress.history.is_recent(now),
            window,
        )
    }

    pub(super) fn snapshot(&self, connected: bool) -> (ServiceTraffic, Option<ServiceAttempt>) {
        let mut progress = self.progress.lock().unwrap();
        let (sent, received) = self.totals();
        let current = TrafficSample {
            at: Instant::now(),
            sent,
            received,
        };
        if connected {
            progress.sample(current);
        } else {
            progress.sample = None;
            progress.rate = None;
        }
        (
            ServiceTraffic {
                sent_bytes: current.sent,
                received_bytes: current.received,
                rate: progress.rate,
            },
            progress.last_attempt.clone(),
        )
    }
}

impl Progress {
    fn sample(&mut self, current: TrafficSample) {
        if let Some(previous) = &self.sample {
            let elapsed = current.at - previous.at;
            if elapsed < Duration::from_secs(1) {
                return;
            }
            // A client returning after a long gap needs a fresh rate sample.
            self.rate = (elapsed <= Duration::from_secs(10)).then(|| ServiceTrafficRate {
                sent_bytes_per_second: rate(current.sent, previous.sent, elapsed),
                received_bytes_per_second: rate(current.received, previous.received, elapsed),
            });
        }
        self.sample = Some(current);
    }
}

fn rate(current: u64, previous: u64, elapsed: Duration) -> u64 {
    (current.saturating_sub(previous) as f64 / elapsed.as_secs_f64()) as u64
}
