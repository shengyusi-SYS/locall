//! System DNS-SD keeps Apple local-network permission checks with Bonjour.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::{IpAddr, SocketAddr},
};

use async_dnssd::{
    BrowseData, BrowseResult, BrowsedFlags, Interface, RegisterData, RegisterRecordData,
    RegisterRecordFlags, ResolvedHostFlags, TxtRecord, Type, browse_extended, connect,
    register_extended,
};
use futures_util::{TryStreamExt, stream};
use tokio_util::task::AbortOnDropHandle;

use super::{Announcement, SERVICE, TransportRuntime};

fn flag(open: bool) -> TxtRecord {
    let mut txt = TxtRecord::new();
    txt.set_value(b"open", if open { b"1" } else { b"0" })
        .expect("short TXT record");
    txt
}

async fn advertise(runtime: &TransportRuntime, announcements: &[Announcement]) -> io::Result<()> {
    let connection = connect()?;
    let mut window = runtime.window.view.subscribe();
    let txt = flag(window.borrow_and_update().open());
    // Use explicit interface-scoped address records so neither the device's
    // hostname nor unrelated addresses are added to its service announcement.
    let mut pending = Vec::with_capacity(announcements.len());
    for item in announcements {
        let interface = Interface::from_raw(item.index);
        let data = RegisterRecordData {
            interface,
            flags: RegisterRecordFlags::UNIQUE,
            ..Default::default()
        };
        let address = match item.address.ip() {
            IpAddr::V4(ip) => {
                connection.register_record_extended(&item.host, Type::A, &ip.octets(), data)?
            }
            IpAddr::V6(ip) => {
                connection.register_record_extended(&item.host, Type::AAAA, &ip.octets(), data)?
            }
        };
        let data = RegisterData {
            interface,
            name: Some(&item.name),
            host: Some(&item.host),
            domain: Some("local."),
            txt: txt.rdata(),
            ..Default::default()
        };
        let service = register_extended(
            SERVICE.trim_end_matches(".local."),
            item.address.port(),
            data,
        )?;
        pending.push(async move { tokio::try_join!(address, service) });
    }
    let registrations = futures_util::future::try_join_all(pending).await?;
    while window.changed().await.is_ok() {
        let txt = flag(window.borrow_and_update().open());
        for (_, (registration, _)) in &registrations {
            registration
                .get_default_txt_record()
                .update_record(txt.rdata(), 0)?;
        }
    }
    Ok(())
}

async fn monitor(runtime: &TransportRuntime, instance: BrowseResult, key: &str) -> io::Result<()> {
    let mut services = instance.resolve();
    let mut service = services.try_next().await?;
    while let Some(current) = service {
        let open = TxtRecord::parse(&current.txt)
            .is_some_and(|txt| txt.get(b"open") == Some(Some(&b"1"[..])));
        // SRV/TXT and A/AAAA change independently. Follow both streams until
        // Bonjour removes the service or the selected interface goes away.
        let mut addresses = BTreeSet::new();
        let mut hosts = current.resolve_socket_address();
        loop {
            tokio::select! {
                update = services.try_next() => {
                    service = update?;
                    break;
                }
                event = hosts.try_next() => {
                    let Some(host) = event? else { return Ok(()); };
                    let mut socket = SocketAddr::from(host.address);
                    if let SocketAddr::V6(v6) = &mut socket && !v6.ip().is_unicast_link_local() {
                        v6.set_scope_id(0);
                    }
                    if host.flags.contains(ResolvedHostFlags::ADD) {
                        addresses.insert(socket);
                    } else {
                        addresses.remove(&socket);
                    }
                    runtime.discovered(key, addresses.iter().copied(), open).await;
                }
            }
        }
    }
    Ok(())
}

async fn browse(runtime: &TransportRuntime, announcements: &[Announcement]) -> io::Result<()> {
    let interfaces: BTreeSet<_> = announcements.iter().map(|s| s.index).collect();
    let mut services = stream::select_all(interfaces.into_iter().map(|index| {
        let data = BrowseData {
            interface: Interface::from_raw(index),
            domain: Some("local."),
            ..Default::default()
        };
        browse_extended(SERVICE.trim_end_matches(".local."), data)
    }));
    let mut monitors = BTreeMap::new();
    while let Some(instance) = services.try_next().await? {
        let key = format!(
            "{}@{}",
            instance.service_name,
            instance.interface.scope_id()
        );
        if instance.flags.contains(BrowsedFlags::ADD) {
            let runtime = runtime.clone();
            let record = key.clone();
            let task = tokio::spawn(async move {
                if let Err(error) = monitor(&runtime, instance, &record).await {
                    tracing::debug!(%error,"Bonjour service resolution failed");
                }
                runtime.discovered(&record, [], false).await;
            });
            monitors.insert(key, AbortOnDropHandle::new(task));
        } else {
            monitors.remove(&key);
            runtime.discovered(&key, [], false).await;
        }
    }
    Ok(())
}

pub(super) async fn run(
    runtime: &TransportRuntime,
    announcements: &[Announcement],
) -> io::Result<()> {
    tokio::try_join!(
        advertise(runtime, announcements),
        browse(runtime, announcements)
    )?;
    Ok(())
}
