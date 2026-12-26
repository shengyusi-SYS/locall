use super::{BROWSE_WINDOW, Instances, unavailable};
use crate::Result;
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
};
use tokio::time::{Instant, timeout_at};

// The library owns a thread. Dropping its channel alone doesn't shut it down.
struct Daemon(ServiceDaemon);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

pub(super) async fn browse(kind: &str, local: &[IpAddr]) -> Result<Instances> {
    let daemon = Daemon(ServiceDaemon::new().map_err(unavailable)?);
    let events = daemon.0.browse(kind).map_err(unavailable)?;
    let deadline = Instant::now() + BROWSE_WINDOW;
    let mut found = BTreeMap::new();
    while let Ok(event) = timeout_at(deadline, events.recv_async()).await {
        match event.map_err(unavailable)? {
            ServiceEvent::ServiceResolved(service) => {
                if service.port != 0
                    && service
                        .addresses
                        .iter()
                        .any(|address| local.contains(&address.to_ip_addr()))
                    && let Some(name) = service
                        .fullname
                        .strip_suffix(kind)
                        .and_then(|s| s.strip_suffix('.'))
                {
                    found.insert(service.fullname.clone(), (service.port, name.to_owned()));
                }
            }
            ServiceEvent::ServiceRemoved(_, fullname) => {
                found.remove(&fullname);
            }
            _ => {}
        }
    }
    Ok(found.into_values().collect())
}

pub(super) struct Registration {
    daemon: Daemon,
    info: ServiceInfo,
    announced: Instant,
}

impl Registration {
    // Some clients join mDNS on LAN interfaces only. They can receive local
    // announcements but their queries never reach the loopback responder.
    pub(super) fn refresh(&mut self) {
        if self.announced.elapsed() >= std::time::Duration::from_secs(4)
            && self.daemon.0.register(self.info.clone()).is_ok()
        {
            self.announced = Instant::now();
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = self.daemon.0.unregister(self.info.get_fullname());
    }
}

pub(super) fn register(
    kind: &str,
    name: &str,
    host: &str,
    address: SocketAddr,
) -> mdns_sd::Result<Registration> {
    let interface = if address.is_ipv4() {
        IfKind::LoopbackV4
    } else {
        IfKind::LoopbackV6
    };
    // Isolate the responder from the provider's network-facing browser.
    // Filtering only the announced address would still allow LAN queries.
    let daemon = Daemon(ServiceDaemon::new()?);
    daemon.0.disable_interface(IfKind::All)?;
    daemon.0.enable_interface(interface.clone())?;
    let mut info = ServiceInfo::new(kind, name, host, address.ip(), address.port(), None)?;
    info.set_interfaces(vec![interface]);
    daemon.0.register(info.clone())?;
    Ok(Registration {
        daemon,
        info,
        announced: Instant::now(),
    })
}
