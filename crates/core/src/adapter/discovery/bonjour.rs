use super::{BROWSE_WINDOW, Instances, unavailable};
use crate::Result;
use async_dnssd::{
    BrowseData, BrowsedFlags, Interface, RegisterData, RegisterRecordData, RegisterRecordFlags,
    Type, browse_extended, connect, register_extended,
};
use futures_util::{StreamExt, TryStreamExt};
use std::{
    io,
    net::{IpAddr, SocketAddr},
};
use tokio::time::{Instant, timeout_at};
use tokio_util::task::AbortOnDropHandle;

pub(super) async fn browse(kind: &str, local: &[IpAddr]) -> Result<Instances> {
    let data = BrowseData {
        domain: Some("local."),
        ..Default::default()
    };
    let browse = browse_extended(kind.trim_end_matches(".local."), data);
    let mut services = browse
        .map_ok(|instance| async move {
            if instance.flags.contains(BrowsedFlags::ADD)
                && let Some(Ok(service)) = instance.resolve().next().await
            {
                let mut hosts = service.resolve_socket_address();
                while let Some(Ok(host)) = hosts.next().await {
                    let address = SocketAddr::from(host.address);
                    if local.contains(&address.ip()) && address.port() != 0 {
                        return Ok(Some((address.port(), instance.service_name)));
                    }
                }
            }
            Ok(None)
        })
        .try_buffer_unordered(8);
    let mut found = Instances::new();
    let deadline = Instant::now() + BROWSE_WINDOW;
    while let Ok(Some(item)) = timeout_at(deadline, services.next()).await {
        if let Some((port, name)) = item.map_err(unavailable)? {
            found.insert(port, name);
        }
    }
    Ok(found)
}

pub(super) struct Registration {
    pub(super) task: AbortOnDropHandle<()>,
}

pub(super) fn register(
    kind: &str,
    name: &str,
    host: &str,
    address: SocketAddr,
) -> io::Result<Registration> {
    // Publish the address explicitly. The default Bonjour hostname would
    // resolve to the host's LAN addresses instead of this loopback alias.
    let record_data = RegisterRecordData {
        interface: Interface::LocalOnly,
        flags: RegisterRecordFlags::UNIQUE,
        ..Default::default()
    };
    let connection = connect()?;
    let record = match address.ip() {
        IpAddr::V4(ip) => {
            connection.register_record_extended(host, Type::A, &ip.octets(), record_data)?
        }
        IpAddr::V6(ip) => {
            connection.register_record_extended(host, Type::AAAA, &ip.octets(), record_data)?
        }
    };
    let data = RegisterData {
        interface: Interface::LocalOnly,
        name: Some(name),
        host: Some(host),
        domain: Some("local."),
        ..Default::default()
    };
    let service = register_extended(kind.trim_end_matches(".local."), address.port(), data)?;
    let task = tokio::spawn(async move {
        match tokio::try_join!(record, service) {
            Ok(_handles) => std::future::pending().await,
            Err(error) => tracing::debug!(%error, "Bonjour registration failed"),
        }
    });
    Ok(Registration {
        task: AbortOnDropHandle::new(task),
    })
}
