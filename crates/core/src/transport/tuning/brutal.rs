//! Fixed-rate QUIC sending inspired by Hysteria's Brutal. noq handles pacing,
//! ACK processing, retransmission, and all flow-control limits.
use std::{
    any::Any,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use iroh::endpoint::RttEstimator;
use noq::congestion::{Controller, ControllerMetrics};

const SAMPLE_SECONDS: usize = 5;

#[derive(Debug, Default, Clone, Copy)]
struct Sample {
    second: u64,
    acked: u64,
    lost: u64,
}

#[derive(Debug, Clone)]
pub(super) struct Brutal {
    initial: u64,
    bytes_per_sec: u64,
    shares: Arc<AtomicU8>,
    compensate: bool,
    epoch: Instant,
    samples: [Sample; SAMPLE_SECONDS],
    gain: f64,
    rtt: Duration,
}

impl Brutal {
    pub(super) fn new(
        now: Instant,
        initial: u64,
        shares: Arc<AtomicU8>,
        mbps: u32,
        compensate: bool,
    ) -> Self {
        Self {
            initial,
            shares,
            bytes_per_sec: u64::from(mbps) * 125_000,
            compensate,
            epoch: now,
            samples: [Sample::default(); SAMPLE_SECONDS],
            gain: 1.0,
            rtt: Duration::ZERO,
        }
    }
    fn sample(&mut self, now: Instant) -> &mut Sample {
        let second = now.duration_since(self.epoch).as_secs();
        let sample = &mut self.samples[second as usize % SAMPLE_SECONDS];
        if sample.second != second {
            *sample = Sample {
                second,
                ..Sample::default()
            };
        }
        sample
    }

    fn update_gain(&mut self, now: Instant) {
        let second = now.duration_since(self.epoch).as_secs();
        let (mut acked, mut lost) = (0, 0);
        for sample in &self.samples {
            if second.saturating_sub(sample.second) < SAMPLE_SECONDS as u64 {
                acked += sample.acked;
                lost += sample.lost;
            }
        }
        let total = acked + lost;
        self.gain = if total < 50 {
            1.0
        } else {
            1.0 / (acked as f64 / total as f64).max(0.8)
        };
    }

    fn rate(&self) -> u64 {
        (self.bytes_per_sec as f64 * self.gain / f64::from(self.shares.load(Ordering::Relaxed)))
            as u64
    }
}
impl Controller for Brutal {
    fn on_ack(&mut self, now: Instant, _: Instant, _: u64, _: u64, _: bool, rtt: &RttEstimator) {
        self.rtt = rtt.get();
        if self.compensate {
            self.sample(now).acked += 1;
        }
    }
    fn on_packet_lost(&mut self, _: u16, _: u64, now: Instant) {
        if self.compensate {
            self.sample(now).lost += 1;
        }
    }
    fn on_end_acks(&mut self, now: Instant, _: u64, _: bool, _: Option<u64>) {
        if self.compensate {
            self.update_gain(now);
        }
    }
    fn on_congestion_event(&mut self, _: Instant, _: Instant, _: bool, _: bool, _: u64, _: u64) {}
    fn on_mtu_update(&mut self, _: u16) {}
    fn initial_window(&self) -> u64 {
        self.initial
    }
    fn window(&self) -> u64 {
        ((self.rate() as f64 * self.rtt.as_secs_f64() * 2.0) as u64).max(self.initial)
    }
    fn metrics(&self) -> ControllerMetrics {
        let mut metrics = ControllerMetrics::default();
        metrics.congestion_window = self.window();
        metrics.pacing_rate = Some(self.rate());
        metrics
    }
    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}
