use std::{
    future::Future,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use bytes::Bytes;
use tokio::sync::mpsc;

use super::QUEUED_PACKETS;
use crate::{TcpCarrierStats, TcpSocketStats};

/// Drain only packets already queued. Small requests never wait for a batch.
pub(super) const BATCH: usize = 8;

#[derive(Debug)]
pub(super) struct SendQueue {
    tx: mpsc::Sender<Bytes>,
    waiters: Mutex<Vec<Waker>>,
    blocked: Mutex<(Duration, Option<Instant>)>,
    dropped: AtomicU64,
}

impl SendQueue {
    pub fn channel() -> (Arc<Self>, mpsc::Receiver<Bytes>) {
        let (tx, rx) = mpsc::channel(QUEUED_PACKETS);
        (
            Arc::new(Self {
                tx,
                waiters: Mutex::default(),
                blocked: Mutex::default(),
                dropped: AtomicU64::default(),
            }),
            rx,
        )
    }

    // Shared carriers can have several service drivers. Leave room for concurrent
    // producers between the readiness check and the actual send.
    pub fn poll_writable(&self, cx: &mut Context<'_>) -> Poll<()> {
        if self.tx.capacity() > QUEUED_PACKETS - BATCH {
            return Poll::Ready(());
        }
        let mut waiters = self.waiters.lock().unwrap();
        if self.tx.capacity() > QUEUED_PACKETS - BATCH || self.tx.is_closed() {
            return Poll::Ready(());
        }
        if !waiters.iter().any(|w| w.will_wake(cx.waker())) {
            waiters.push(cx.waker().clone());
        }
        Poll::Pending
    }

    pub fn wake(&self) {
        let waiters = std::mem::take(&mut *self.waiters.lock().unwrap());
        for waiter in waiters {
            waiter.wake();
        }
    }

    pub fn send(&self, data: &[u8], segment: usize) -> io::Result<()> {
        let packets = data.chunks(segment);
        let slots = match self.tx.try_reserve_many(packets.len()) {
            Ok(slots) => slots,
            Err(mpsc::error::TrySendError::Closed(_)) => {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.dropped.fetch_add(packets.len() as u64, Relaxed);
                return Ok(());
            }
        };
        for (slot, packet) in slots.zip(packets) {
            slot.send(Bytes::copy_from_slice(packet));
        }
        Ok(())
    }

    pub async fn write(&self, write: impl Future<Output = io::Result<()>>) -> io::Result<()> {
        tokio::pin!(write);
        if let Poll::Ready(result) = futures_util::poll!(&mut write) {
            return result;
        }
        let since = Instant::now();
        self.blocked.lock().unwrap().1 = Some(since);
        let result = write.await;
        let mut blocked = self.blocked.lock().unwrap();
        blocked.0 += since.elapsed();
        blocked.1 = None;
        result
    }

    pub fn stats(&self, socket: Option<TcpSocketStats>) -> TcpCarrierStats {
        let (total, since) = *self.blocked.lock().unwrap();
        let delay = total + since.map_or(Duration::ZERO, |t| t.elapsed());
        TcpCarrierStats {
            queued_packets: self.tx.max_capacity() - self.tx.capacity(),
            blocked_ms: delay.as_millis() as u64,
            dropped_packets: self.dropped.load(Relaxed),
            socket,
        }
    }
}
