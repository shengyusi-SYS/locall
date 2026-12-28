use std::{
    any::Any,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use iroh::endpoint::{Connection, PathId, QuicTransportConfig, RttEstimator, VarInt};
use noq::congestion::{Bbr3Config, Controller, ControllerFactory, ControllerMetrics, CubicConfig};

use crate::{ConnectionPath, SendProfile, SenderProfiles, TransportSettings};

mod brutal;

// Even a maximum-sized UDP packet must fit with all fragment headers.
pub(super) const DATAGRAM_BUFFER: usize = 128 * 1024;

pub(super) fn quic_config(settings: TransportSettings) -> QuicTransportConfig {
    let bytes = |mib: u32| u64::from(mib) << 20;
    let window = |mib| VarInt::from_u64(bytes(mib)).expect("u32 MiB fits a QUIC varint");
    QuicTransportConfig::builder()
        .stream_receive_window(window(settings.stream_window_mib))
        .receive_window(window(settings.receive_window_mib))
        .send_window(bytes(settings.send_window_mib))
        .datagram_send_buffer_size(DATAGRAM_BUFFER)
        .congestion_controller_factory(Arc::new(Factory(settings.negotiate(0).udp)))
        .build()
}

impl SenderProfiles {
    pub(super) fn activate(
        self,
        connection: &Connection,
        members: &[PathId],
        path: ConnectionPath,
    ) -> Option<SendProfile> {
        let sender = match path {
            ConnectionPath::Tcp => self.tcp,
            ConnectionPath::Relay => self.relay,
            ConnectionPath::Direct => self.udp,
        };
        for &id in members {
            let state = connection
                .congestion_state(id)?
                .into_any()
                .downcast::<PathController>()
                .ok()?;
            state.shares.store(members.len() as u8, Ordering::Relaxed);
            state.selected.get_or_init(|| sender);
        }
        Some(sender)
    }
}

// The profile is fixed at bind time. Membership changes only update the share
// of the service rate budget. The controller retains its ACK and loss history.
struct Factory(SendProfile);
impl ControllerFactory for Factory {
    fn build(self: Arc<Self>, now: Instant, mtu: u16) -> Box<dyn Controller> {
        let initial = match self.0 {
            SendProfile::Bbr3 => SendProfile::Bbr3,
            _ => SendProfile::Cubic,
        };
        let shares = Arc::new(AtomicU8::new(1));
        Box::new(PathController {
            inner: initial.build(now, mtu, &shares),
            shares,
            initial,
            mtu,
            selected: Arc::default(),
            bound: false,
            ack_frequency: None,
        })
    }
}

impl SendProfile {
    fn build(self, now: Instant, mtu: u16, shares: &Arc<AtomicU8>) -> Box<dyn Controller> {
        match self {
            Self::Bbr3 => Arc::new(Bbr3Config::default()).build(now, mtu),
            Self::Cubic => Arc::new(CubicConfig::default()).build(now, mtu),
            Self::Brutal {
                target_mbps,
                loss_compensation,
            } => Box::new(brutal::Brutal::new(
                now,
                Self::Cubic.build(now, mtu, shares).initial_window(),
                shares.clone(),
                target_mbps,
                loss_compensation,
            )),
        }
    }
}

#[derive(Debug)]
struct PathController {
    inner: Box<dyn Controller>,
    initial: SendProfile,
    mtu: u16,
    selected: Arc<OnceLock<SendProfile>>,
    shares: Arc<AtomicU8>,
    bound: bool,
    ack_frequency: Option<(u64, Duration)>,
}
impl Controller for PathController {
    fn on_packet_sent(&mut self, now: Instant, bytes: u16, pn: u64) {
        if !self.bound
            && let Some(&profile) = self.selected.get()
        {
            self.bound = true;
            if profile != self.initial {
                self.inner = profile.build(now, self.mtu, &self.shares);
                if let Some((threshold, delay)) = self.ack_frequency {
                    self.inner.on_ack_frequency_update(threshold, delay);
                }
            }
        }
        self.inner.on_packet_sent(now, bytes, pn);
    }
    fn on_sent(&mut self, now: Instant, bytes: u64, pn: u64) {
        self.inner.on_sent(now, bytes, pn)
    }
    fn on_cwnd_limited(&mut self) {
        self.inner.on_cwnd_limited()
    }
    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        pn: u64,
        limited: bool,
        rtt: &RttEstimator,
    ) {
        self.inner.on_ack(now, sent, bytes, pn, limited, rtt)
    }
    fn on_end_acks(&mut self, now: Instant, flight: u64, limited: bool, pn: Option<u64>) {
        self.inner.on_end_acks(now, flight, limited, pn)
    }
    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        persistent: bool,
        ecn: bool,
        lost: u64,
        pn: u64,
    ) {
        self.inner
            .on_congestion_event(now, sent, persistent, ecn, lost, pn)
    }
    fn on_packet_lost(&mut self, bytes: u16, pn: u64, now: Instant) {
        self.inner.on_packet_lost(bytes, pn, now)
    }
    fn on_spurious_congestion_event(&mut self) {
        self.inner.on_spurious_congestion_event()
    }
    fn on_mtu_update(&mut self, mtu: u16) {
        self.mtu = mtu;
        self.inner.on_mtu_update(mtu)
    }
    fn on_ack_frequency_update(&mut self, threshold: u64, delay: Duration) {
        self.ack_frequency = Some((threshold, delay));
        self.inner.on_ack_frequency_update(threshold, delay)
    }
    fn initial_window(&self) -> u64 {
        self.inner.initial_window()
    }
    fn window(&self) -> u64 {
        self.inner.window()
    }
    fn metrics(&self) -> ControllerMetrics {
        self.inner.metrics()
    }
    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self {
            inner: self.inner.clone_box(),
            selected: self.selected.clone(),
            shares: self.shares.clone(),
            ..*self
        })
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}
