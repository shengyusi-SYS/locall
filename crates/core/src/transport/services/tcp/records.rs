//! The latest attempt owns both its diagnostics and any early retry.
//! Gateway observations may arrive before the driver starts waiting.
use std::{collections::BTreeSet, net::Ipv6Addr};
use tokio::sync::watch;

use super::Pending;
use crate::{CoreError, TcpAttempt};

#[derive(Default)]
pub(in crate::transport::services) struct ServiceTcp(watch::Sender<Records>);

#[derive(Default)]
struct Records {
    active: Option<Active>,
    last: Option<TcpAttempt>,
    recovery: Recovery,
}

struct Active {
    pending: watch::Receiver<Pending>,
    automatic: bool,
    changed: BTreeSet<Ipv6Addr>,
}

#[derive(Default, PartialEq)]
enum Recovery {
    #[default]
    Idle,
    Waiting,
    Retry,
}

impl Records {
    fn take_retry(&mut self) -> bool {
        if self.recovery != Recovery::Retry {
            return false;
        }
        self.recovery = Recovery::Waiting;
        true
    }

    fn active(&self) -> Option<&Active> {
        self.active.as_ref().filter(|a| !a.pending.is_closed())
    }

    fn gateway_changed(&mut self, changed: &BTreeSet<Ipv6Addr>) -> bool {
        if self.recovery != Recovery::Waiting {
            return false;
        }
        let Some(last) = &self.last else { return false };
        let mut matching = last
            .ipv6_targets
            .iter()
            .map(|t| t.peer)
            .filter(|ip| changed.contains(ip));
        if let Some(active) = self.active.as_mut().filter(|a| !a.pending.is_closed()) {
            if active.automatic {
                active.changed.extend(matching);
            }
            return false;
        }
        if matching.next().is_none() {
            return false;
        }
        self.recovery = Recovery::Retry;
        true
    }
}

impl ServiceTcp {
    pub(super) fn watch_targets(&self, targets: &mut BTreeSet<Ipv6Addr>) {
        let records = self.0.borrow();
        if records.recovery != Recovery::Idle
            && records.active().is_none_or(|a| a.automatic)
            && let Some(last) = &records.last
        {
            targets.extend(last.ipv6_targets.iter().map(|t| t.peer));
        }
    }

    pub(super) fn gateway_changed(&self, changed: &BTreeSet<Ipv6Addr>) {
        self.0.send_if_modified(|r| r.gateway_changed(changed));
    }

    pub(super) async fn wait_for_retry(&self) {
        let mut changes = self.0.subscribe();
        while !self.0.send_if_modified(Records::take_retry) {
            changes.changed().await.expect("service owns the sender");
        }
    }

    pub(in crate::transport::services) fn clear(&self) {
        self.0.send_replace(Records::default());
    }

    pub(in crate::transport::services) fn new_session(&self) {
        self.0.send_modify(|records| {
            records.active = None;
            records.recovery = Recovery::Idle;
        });
    }

    pub(in crate::transport::services) fn snapshot(&self, since: i64) -> Option<TcpAttempt> {
        let records = self.0.borrow();
        let last = records.last.as_ref().filter(|a| a.at >= since);
        // Keep the previous failure visible during automatic recovery.
        if let Some(active) = records.active()
            && !(active.automatic && last.is_some_and(|a| a.error.is_some()))
        {
            return Some(active.pending.borrow().snapshot());
        }
        last.cloned()
    }

    pub(super) fn begin(&self, ipv6: Option<bool>, automatic: bool) -> watch::Sender<Pending> {
        let (tx, pending) = watch::channel(Pending::waiting(ipv6, false));
        self.0.send_modify(|records| {
            records.take_retry();
            records.active = Some(Active {
                pending,
                automatic,
                changed: BTreeSet::new(),
            });
        });
        tx
    }

    pub(super) fn finish(&self, pending: &watch::Sender<Pending>, error: Option<&CoreError>) {
        self.0.send_if_modified(|records| {
            // Replacement or a network change drops the only receiver.
            if pending.is_closed() {
                return false;
            }
            let active = records
                .active
                .take()
                .expect("active attempt owns the receiver");
            let mut report = pending.borrow().snapshot();
            if let Some(error) = error {
                report.failed(error.clone());
            }
            records.recovery =
                if !active.automatic || error.is_none() || report.ipv6_targets.is_empty() {
                    Recovery::Idle
                } else if report
                    .ipv6_targets
                    .iter()
                    .any(|target| active.changed.contains(&target.peer))
                {
                    Recovery::Retry
                } else {
                    Recovery::Waiting
                };
            records.last = Some(report);
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TcpStage, network::Ipv6Target};
    use futures_util::FutureExt;

    const A: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 1, 0, 0, 0, 0, 1);
    const B: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 2, 0, 0, 0, 0, 1);

    fn start(tcp: &ServiceTcp, automatic: bool, peer: Ipv6Addr) -> watch::Sender<Pending> {
        let tx = tcp.begin(Some(true), automatic);
        tx.send_modify(|p| {
            p.report
                .ipv6_targets
                .extend(Ipv6Target::new(peer.into(), None))
        });
        tx
    }

    fn waiting() -> ServiceTcp {
        let tcp = ServiceTcp::default();
        tcp.finish(&start(&tcp, true, A), Some(&TcpStage::Dial.failure()));
        tcp
    }

    #[test]
    fn gateway_change_during_recovery_shortens_only_one_backoff() {
        let tcp = waiting();
        let pending = start(&tcp, true, A);
        let mut targets = BTreeSet::new();
        tcp.watch_targets(&mut targets);
        assert_eq!(targets, [A].into());
        tcp.gateway_changed(&targets);
        tcp.gateway_changed(&targets);
        assert!(tcp.wait_for_retry().now_or_never().is_none());
        tcp.finish(&pending, Some(&TcpStage::Dial.failure()));
        // A driver only starts waiting after its own attempt has returned.
        assert!(tcp.wait_for_retry().now_or_never().is_some());
        assert!(tcp.wait_for_retry().now_or_never().is_none());
    }

    #[test]
    fn gateway_retry_follows_the_failed_destination_and_expires_on_success() {
        let tcp = waiting();
        let pending = start(&tcp, true, B);
        tcp.gateway_changed(&[A, B].into());
        tcp.finish(&pending, Some(&TcpStage::Dial.failure()));
        tcp.gateway_changed(&[A].into());
        assert!(tcp.wait_for_retry().now_or_never().is_none());
        tcp.gateway_changed(&[B].into());
        assert!(tcp.wait_for_retry().now_or_never().is_some());

        let pending = start(&tcp, true, B);
        tcp.gateway_changed(&[B].into());
        tcp.finish(&pending, None);
        assert!(tcp.wait_for_retry().now_or_never().is_none());
    }

    #[test]
    fn cancelled_and_manual_checks_do_not_schedule_gateway_retries() {
        let tcp = waiting();
        let pending = start(&tcp, true, A);
        tcp.gateway_changed(&[A].into());
        drop(pending);
        assert!(tcp.wait_for_retry().now_or_never().is_none());
        let manual = start(&tcp, false, A);
        tcp.gateway_changed(&[A].into());
        tcp.finish(&manual, Some(&TcpStage::Probe.failure()));
        tcp.gateway_changed(&[A].into());
        assert!(tcp.wait_for_retry().now_or_never().is_none());
        assert_eq!(tcp.snapshot(0).unwrap().stage, TcpStage::Probe);
    }
}
