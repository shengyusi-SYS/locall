//! One datagram pump per service connection. A registration owns one local
//! source, its return channel and all queued work for that session ID.
mod wire;
pub(super) use wire::MAX_PAYLOAD;

use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::{Buf, Bytes};
use iroh::endpoint::{Connection, PathId};
use noq::StreamAffinity;
use tokio::{
    sync::{Notify, mpsc},
    time::{Instant, MissedTickBehavior, interval},
};

use super::{CoreError, Result, Session, peer_error};
use crate::{DatagramStats, Priority, transport::tuning::DATAGRAM_BUFFER};

const BATCH: usize = 32;
const QUEUE: usize = 64;
const MAX_AGE: Duration = Duration::from_millis(120);

#[derive(Default)]
pub(super) struct Datagrams {
    state: Mutex<State>,
    ready: Notify,
}

#[derive(Default)]
struct State {
    sessions: HashMap<u32, mpsc::Sender<Bytes>>,
    pending: [VecDeque<Packet>; 3],
    partial: wire::Reassembly,
    sequence: u32,
    routed: bool,
    closed: bool,
    stats: DatagramStats,
    sample: Option<(Instant, u64)>,
}

struct Packet {
    id: u32,
    payload: Bytes,
    at: Instant,
}

pub(super) struct Registration<'a> {
    pump: &'a Datagrams,
    id: u32,
    incoming: mpsc::Receiver<Bytes>,
}

impl Datagrams {
    pub(super) fn record_drop(&self) {
        self.state.lock().unwrap().stats.local_drops += 1;
    }

    pub(super) fn register(&self, id: u32) -> Result<Registration<'_>> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(peer_error("service connection closed"));
        }
        if id == 0 {
            return Err(CoreError::invalid("Invalid UDP session ID"));
        }
        let Entry::Vacant(slot) = state.sessions.entry(id) else {
            return Err(CoreError::invalid("UDP session already exists"));
        };
        let (sender, incoming) = mpsc::channel(QUEUE);
        slot.insert(sender);
        Ok(Registration {
            pump: self,
            id,
            incoming,
        })
    }

    /// Serialize route changes with dequeue and QUIC submission. The transport
    /// enforces the same decision when it later writes the actual packet.
    pub(super) fn set_path(&self, connection: &Connection, path: Option<PathId>) {
        let mut state = self.state.lock().unwrap();
        let affinity = path.map_or(StreamAffinity::Block, StreamAffinity::Sticky);
        state.stats.discarded_frames += connection.set_datagram_affinity(affinity) as u64;
        state.routed = path.is_some();
        state.stats.local_drops += state.pending.iter().map(VecDeque::len).sum::<usize>() as u64;
        state.pending.iter_mut().for_each(VecDeque::clear);
        state.partial = Default::default();
    }

    pub(super) fn stats(&self, connection: &Connection) -> Option<DatagramStats> {
        let mut state = self.state.lock().unwrap();
        let count = state.stats.sent_packets + state.stats.received_packets;
        if count == 0 && state.sessions.is_empty() && state.stats.local_drops == 0 {
            return None;
        }
        let now = Instant::now();
        let (previous, packets) = *state.sample.get_or_insert((now, count));
        let elapsed = now - previous;
        if elapsed >= Duration::from_secs(1) {
            state.stats.packets_per_second = (elapsed <= Duration::from_secs(10))
                .then(|| ((count - packets) as f64 / elapsed.as_secs_f64()) as u64);
            state.sample = Some((now, count));
        }
        state.stats.payload_limit = connection.max_datagram_size()?.saturating_sub(wire::HEADER);
        Some(state.stats.clone())
    }
}

impl Registration<'_> {
    pub(super) async fn recv(&mut self) -> Option<Bytes> {
        self.incoming.recv().await
    }

    pub(super) fn send(&self, payload: Bytes, priority: Priority) -> Result<()> {
        if payload.len() > wire::MAX_PAYLOAD {
            return Err(CoreError::invalid("UDP packet too large"));
        }
        let mut state = self.pump.state.lock().unwrap();
        if state.closed {
            return Err(peer_error("service connection closed"));
        }
        let index = match priority {
            Priority::Interactive => 0,
            Priority::Normal => 1,
            Priority::Media => 2,
        };
        if !state.routed {
            state.stats.local_drops += 1;
            return Ok(());
        }
        if state.pending.iter().map(VecDeque::len).sum::<usize>() == QUEUE {
            state.stats.local_drops += 1;
            // Evict the oldest packet in the lowest eligible priority class.
            if state.pending[index..]
                .iter_mut()
                .rev()
                .find_map(VecDeque::pop_front)
                .is_none()
            {
                return Ok(());
            }
        }
        state.pending[index].push_back(Packet {
            id: self.id,
            payload,
            at: Instant::now(),
        });
        drop(state);
        self.pump.ready.notify_one();
        Ok(())
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut state = self.pump.state.lock().unwrap();
        state.sessions.remove(&self.id);
        for queue in &mut state.pending {
            queue.retain(|p| p.id != self.id);
        }
        state.partial.unregister(self.id);
    }
}

impl State {
    fn receive(&mut self, frames: &mut [Bytes]) {
        for bytes in frames {
            let mut frame = std::mem::take(bytes);
            if frame.len() < wire::HEADER {
                continue;
            }
            let id = frame.get_u32();
            let Some(recipient) = self.sessions.get(&id) else {
                continue;
            };
            let count = frame.get_u8();
            let packet = if count == 1 {
                frame
            } else if let Some(packet) =
                self.partial
                    .insert(id, count, frame, &mut self.stats.local_drops)
            {
                packet
            } else {
                continue;
            };
            if recipient.try_send(packet).is_ok() {
                self.stats.received_packets += 1;
                self.stats.fragmented_packets += u64::from(count > 1);
            } else {
                self.stats.local_drops += 1;
            }
        }
    }

    fn transmit(
        &mut self,
        connection: &Connection,
        batch: &mut Vec<Bytes>,
        activity: &super::Activity,
    ) {
        let limit = connection.max_datagram_size().unwrap_or_default();
        let mut space = connection.datagram_send_buffer_space();
        let mut packets = 0;
        let mut sent_bytes = 0;
        let mut split = 0;
        let now = Instant::now();
        while batch.len() < BATCH {
            // QUIC sends queued frames FIFO. Stop adding media at one batch
            // of backlog so fresh control packets can still get through.
            let [interactive, normal, media] = &mut self.pending;
            if DATAGRAM_BUFFER.saturating_sub(space) >= BATCH * limit {
                self.stats.local_drops += media.len() as u64;
                media.clear();
            }
            let Some(packet) = interactive
                .pop_front()
                .or_else(|| normal.pop_front())
                .or_else(|| media.pop_front())
            else {
                break;
            };
            if now - packet.at <= MAX_AGE
                && let Some(fragmented) = wire::encode(
                    batch,
                    packet.id,
                    &packet.payload,
                    limit,
                    &mut space,
                    &mut self.sequence,
                )
            {
                packets += 1;
                sent_bytes += packet.payload.len();
                split += u64::from(fragmented);
            } else {
                self.stats.local_drops += 1;
            }
        }
        if !batch.is_empty() {
            if connection.send_many_datagrams(batch).is_ok() {
                activity.sent(sent_bytes);
                self.stats.sent_packets += packets;
                self.stats.fragmented_packets += split;
            } else {
                // An MTU change can invalidate a whole batch after sizing it.
                self.stats.local_drops += packets;
            }
            batch.clear();
        }
    }
}

impl Session {
    pub(super) async fn drive_datagrams(self: Arc<Self>) {
        let pump = &self.datagrams;
        let mut incoming = [const { Bytes::new() }; BATCH];
        let mut batch = Vec::with_capacity(BATCH);
        let mut sweep = interval(wire::EXPIRY);
        sweep.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut partial = false;
        loop {
            tokio::select! {
                result = self.connection.read_many_datagrams(&mut incoming) => {
                    let Ok(n) = result else { break };
                    let mut state = pump.state.lock().unwrap();
                    state.receive(&mut incoming[..n]);
                    partial = !state.partial.is_empty();
                }
                _ = pump.ready.notified() => {
                    let mut state = pump.state.lock().unwrap();
                    state.transmit(&self.connection, &mut batch, &self.activity);
                    if state.pending.iter().any(|queue| !queue.is_empty()) {
                        pump.ready.notify_one();
                    }
                }
                _ = sweep.tick(), if partial => {
                    let mut state = pump.state.lock().unwrap();
                    state.stats.reassembly_timeouts += state.partial.expire();
                    partial = !state.partial.is_empty();
                }
            }
        }
        let mut state = pump.state.lock().unwrap();
        state.closed = true;
        state.sessions.clear();
    }
}

#[test]
fn unordered_fragments_belong_to_one_live_registration() {
    let pump = Datagrams::default();
    let mut active = pump.register(1).unwrap();
    let other = pump.register(2).unwrap();
    let payload: Vec<u8> = (0..wire::MAX_PAYLOAD).map(|i| i as u8).collect();
    let mut batch = Vec::new();
    for id in [1, 2] {
        let mut space = 128 * 1024;
        assert_eq!(
            wire::encode(&mut batch, id, &payload, 1160, &mut space, &mut 0),
            Some(true)
        );
    }
    // Equal packet numbers across sessions, reversed delivery and a duplicate.
    batch.reverse();
    let mut state = pump.state.lock().unwrap();
    state.receive(&mut [batch[0].clone(), batch[batch.len() / 2].clone()]);
    drop(state);
    drop(other);
    let mut state = pump.state.lock().unwrap();
    state.receive(&mut batch);
    assert!(state.partial.is_empty());
    assert_eq!(state.stats.fragmented_packets, 1);
    assert_eq!(active.incoming.try_recv().unwrap(), payload);
}
