//! Provider-side instance selection and access-side, host-only DNS-SD.
//! Addresses in announcements are evidence of locality, never forwarding targets.

use crate::{CoreError, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::SocketAddr, time::Duration};
use utoipa::ToSchema;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod desktop;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(crate) use desktop::sunshine_ports;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use desktop::verify_sunshine;

#[cfg_attr(target_vendor = "apple", path = "discovery/bonjour.rs")]
#[cfg_attr(not(target_vendor = "apple"), path = "discovery/multicast.rs")]
mod backend;

pub const SUNSHINE: &str = "_nvstream._tcp.local.";
const BROWSE_WINDOW: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ServiceInstance {
    pub name: String,
    pub port: u16,
}

/// One concrete service type, excluding DNS-SD enumeration and subdomains.
pub fn validate_kind(kind: &str) -> Result<()> {
    if let Some((name, "_tcp.local." | "_udp.local.")) =
        kind.strip_prefix('_').and_then(|s| s.split_once('.'))
        && (1..=15).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && name.bytes().any(|b| b.is_ascii_alphabetic())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
    {
        return Ok(());
    }
    Err(CoreError::invalid("Specify a single DNS-SD service type"))
}

fn unavailable(error: impl std::fmt::Display) -> CoreError {
    tracing::debug!(%error, "local service discovery unavailable");
    CoreError::new(
        "DISCOVERY_UNAVAILABLE",
        "Discovery unavailable. Enter the address manually",
    )
}

type Instances = BTreeMap<u16, String>;

/// One user-initiated search. Only the selected instance enters the service directory.
pub async fn browse(kind: &str) -> Result<Vec<ServiceInstance>> {
    validate_kind(kind)?;
    let local = if_addrs::get_if_addrs()
        .map_err(unavailable)?
        .into_iter()
        .map(|interface| interface.ip())
        .collect::<Vec<_>>();
    let instances = backend::browse(kind, &local).await;
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    let instances = desktop::listening(kind, instances).await;
    Ok(instances?
        .into_iter()
        .map(|(port, name)| ServiceInstance { name, port })
        .collect())
}

/// Kept by the active group. Dropping it withdraws both service and address records.
pub struct Publication {
    registration: backend::Registration,
}

impl Publication {
    pub(crate) fn active(&self) -> bool {
        #[cfg(target_vendor = "apple")]
        return !self.registration.task.is_finished();
        #[cfg(not(target_vendor = "apple"))]
        true
    }

    pub(crate) fn refresh(&mut self) {
        #[cfg(not(target_vendor = "apple"))]
        self.registration.refresh();
    }

    pub fn new(kind: &str, name: &str, address: SocketAddr) -> Result<Self> {
        validate_kind(kind)?;
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err(CoreError::invalid(
                "Only bound local entries can be advertised",
            ));
        }
        let name = &name[..name.floor_char_boundary(63)];
        let host = format!("locall-{}.local.", uuid::Uuid::new_v4().simple());
        Ok(Self {
            registration: backend::register(kind, name, &host, address).map_err(unavailable)?,
        })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub async fn verify_sunshine(_: u16, _: SocketAddr, _: bool) -> Result<()> {
    Err(CoreError::new(
        "PROGRAM_UNSUPPORTED",
        "Share this service from the computer running Sunshine",
    ))
}
