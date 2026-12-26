use std::{io, net::SocketAddr};

use mdns_sd::{IfKind, ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};

use super::{Announcement, SERVICE, TransportRuntime};

struct Browser<'a> {
    daemon: ServiceDaemon,
    announcements: &'a [Announcement],
}

impl Drop for Browser<'_> {
    fn drop(&mut self) {
        for item in self.announcements {
            let _ = self
                .daemon
                .unregister(&format!("{}.{}", item.name, SERVICE));
        }
        let _ = self.daemon.shutdown();
    }
}

impl Browser<'_> {
    fn publish(&self, open: bool) -> mdns_sd::Result<()> {
        let txt = [("open", if open { "1" } else { "0" })];
        for item in self.announcements {
            let address = item.address;
            let mut info = ServiceInfo::new(
                SERVICE,
                &item.name,
                &item.host,
                address.ip(),
                address.port(),
                &txt[..],
            )?;
            info.set_interfaces(vec![IfKind::Addr(address.ip())]);
            // The service instance and synthetic host include our unique NodeID.
            info.set_requires_probe(false);
            self.daemon.register(info)?;
        }
        Ok(())
    }
}

pub(super) async fn run(
    runtime: &TransportRuntime,
    announcements: &[Announcement],
) -> io::Result<()> {
    let browser = Browser {
        daemon: ServiceDaemon::new().map_err(io::Error::other)?,
        announcements,
    };
    let interfaces: Vec<_> = announcements
        .iter()
        .map(|item| IfKind::Addr(item.address.ip()))
        .collect();
    browser
        .daemon
        .disable_interface(IfKind::All)
        .map_err(io::Error::other)?;
    browser
        .daemon
        .enable_interface(interfaces)
        .map_err(io::Error::other)?;
    let events = browser.daemon.browse(SERVICE).map_err(io::Error::other)?;
    let mut window = runtime.window.view.subscribe();
    browser
        .publish(window.borrow_and_update().open())
        .map_err(io::Error::other)?;
    loop {
        tokio::select! {
            _ = window.changed() => {
                browser.publish(window.borrow_and_update().open()).map_err(io::Error::other)?;
            }
            event = events.recv_async() => match event.map_err(io::Error::other)? {
                ServiceEvent::ServiceResolved(info) => {
                    let Some((name,_)) = info.fullname.split_once('.') else {continue;};
                    let addresses = info.addresses.iter().map(|ip| {
                        let mut address = SocketAddr::new(ip.to_ip_addr(),info.port);
                        if let (SocketAddr::V6(v6),ScopedIp::V6(scoped)) = (&mut address,ip)
                            && v6.ip().is_unicast_link_local()
                        {
                            v6.set_scope_id(scoped.scope_id().index);
                        }
                        address
                    });
                    runtime.discovered(name,addresses,info.get_property_val_str("open")==Some("1")).await;
                }
                ServiceEvent::ServiceRemoved(_,fullname) => {
                    if let Some((name,_)) = fullname.split_once('.') {
                        runtime.discovered(name,[],false).await;
                    }
                }
                _ => {}
            }
        }
    }
}
