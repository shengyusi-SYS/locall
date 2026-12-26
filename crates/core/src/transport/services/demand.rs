//! Business I/O only. Unlike cumulative traffic, pressure belongs to the
//! current session and reading it never consumes an observation.
use std::{
    io,
    pin::Pin,
    sync::Mutex,
    task::{Context, Poll},
    time::Duration,
};

use tokio::{io::AsyncWrite, time::Instant};

use super::Session;
use crate::Priority;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Demand {
    pub(super) blocked: bool,
    pub(super) receiver_blocked: bool,
    pub(super) realtime: bool,
}

#[derive(Default)]
pub(super) struct Pressure {
    pub(super) sender: Wait,
    pub(super) receiver: Wait,
    realtime: Mutex<Option<Instant>>,
}

impl Session {
    pub(super) fn demand(&self) -> Demand {
        if self.usage.lock().unwrap().active_flows == 0 {
            return Demand::default();
        }
        let now = Instant::now();
        Demand {
            blocked: self.pressure.sender.blocked(now),
            receiver_blocked: self.pressure.receiver.blocked(now),
            realtime: self
                .pressure
                .realtime
                .lock()
                .unwrap()
                .is_some_and(|at| now - at < Duration::from_secs(5)),
        }
    }

    pub(super) fn udp_activity(&self, priority: Priority) {
        if priority != Priority::Normal {
            *self.pressure.realtime.lock().unwrap() = Some(Instant::now());
        }
    }
}

#[derive(Default)]
pub(super) struct Wait(Mutex<Waiting>);

// Account for overlapping waits once. Repeated short write stalls can
// accumulate, but a single scheduling yield has no lasting effect.
#[derive(Default)]
struct Waiting {
    writers: usize,
    changed: Option<Instant>,
    duration: Duration,
}

impl Waiting {
    fn duration(&self, now: Instant) -> Duration {
        let elapsed = now - self.changed.unwrap_or(now);
        if self.writers == 0 {
            self.duration.saturating_sub(elapsed)
        } else {
            (self.duration + elapsed).min(Duration::from_secs(2))
        }
    }

    fn change(&mut self, pending: bool, now: Instant) {
        self.duration = self.duration(now);
        self.changed = Some(now);
        if pending {
            self.writers += 1;
        } else {
            self.writers -= 1;
        }
    }
}

impl Wait {
    fn blocked(&self, now: Instant) -> bool {
        self.0.lock().unwrap().duration(now) >= Duration::from_millis(250)
    }

    pub(super) fn writer<W>(&self, inner: W) -> Writer<'_, W> {
        Writer {
            inner,
            wait: self,
            pending: false,
        }
    }
}

pub(super) struct Writer<'a, W> {
    pub(super) inner: W,
    wait: &'a Wait,
    pending: bool,
}

impl<W> Writer<'_, W> {
    fn pending(&mut self, value: bool) {
        if self.pending != value {
            self.pending = value;
            self.wait.0.lock().unwrap().change(value, Instant::now());
        }
    }
}

impl<W> Drop for Writer<'_, W> {
    fn drop(&mut self) {
        self.pending(false);
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for Writer<'_, W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, bytes);
        self.pending(result.is_pending() && !bytes.is_empty());
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[test]
fn a_cancelled_writer_releases_pressure_without_consuming_samples() {
    use std::task::Waker;

    let wait = Wait::default();
    let (tx, _rx) = tokio::io::duplex(1);
    let mut writer = wait.writer(tx);
    let mut cx = Context::from_waker(Waker::noop());
    let mut send = || Pin::new(&mut writer).poll_write(&mut cx, b"x");
    assert!(send().is_ready());
    assert!(send().is_pending());
    assert!(send().is_pending());
    let sample = Instant::now() + Duration::from_secs(1);
    assert!(wait.blocked(sample));
    assert!(wait.blocked(sample));
    drop(writer);
    assert!(!wait.blocked(sample + Duration::from_secs(2)));
}
