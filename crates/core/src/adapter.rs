//! A package describes application channels. Only the Rust host owns sockets.
pub mod discovery;
mod script;

use crate::{CoreError, EndpointState, Result, ServiceEndpoint};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::LazyLock};
use utoipa::ToSchema;

pub(crate) fn ensure_scripts() -> Result<()> {
    if cfg!(feature = "restricted-adapters") {
        return Err(CoreError::new(
            "ADAPTER_UNSUPPORTED",
            "This build supports declarative adapters only",
        ));
    }
    Ok(())
}
pub(crate) fn validate_script(source: &str) -> Result<()> {
    ensure_scripts()?;
    script::validate(source)
}

#[derive(
    Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq, Hash, sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Interactive,
    #[default]
    Normal,
    Media,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub key: String,
    pub name: String,
    pub protocol: Protocol,
    #[serde(default)]
    pub offset: i32,
    #[serde(default)]
    pub priority: Priority,
    #[serde(default)]
    pub reliable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdapterPackage {
    pub api: u16,
    pub id: String,
    pub name: String,
    pub version: String,
    pub base_port: u16,
    pub discovery: Option<String>,
    pub channels: Vec<Channel>,
    pub provider_script: Option<String>,
    pub client_script: Option<String>,
}

/// Saved by the provider. Upgrading an installed package never mutates a binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AdapterBinding {
    pub digest: String,
    pub base_port: u16,
}

impl AdapterBinding {
    pub fn is_sunshine(&self) -> bool {
        self.digest == *SUNSHINE_DIGEST
    }
}

/// Only the public data needed for access goes into a peer's service directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RemoteAdapter {
    pub id: String,
    pub digest: String,
    pub discovery: Option<String>,
    pub client_digest: Option<String>,
    #[serde(default)]
    pub approved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct InstalledAdapter {
    pub digest: String,
    pub id: String,
    pub name: String,
    pub version: String,
    pub base_port: u16,
    pub channels: Vec<Channel>,
    pub discovery: Option<String>,
    pub provider_script: bool,
    pub client_script: bool,
    pub builtin: bool,
    pub services: Vec<String>,
}

pub(crate) static SUNSHINE: LazyLock<AdapterPackage> = LazyLock::new(|| {
    serde_json::from_str(include_str!("adapter/sunshine.json")).expect("built-in Sunshine template")
});

pub(crate) static SUNSHINE_DIGEST: LazyLock<String> = LazyLock::new(|| SUNSHINE.digest());

fn key(value: &str) -> bool {
    (1..=48).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

impl AdapterPackage {
    pub fn digest(&self) -> String {
        digest(&serde_json::to_vec(self).expect("adapter manifest contains JSON values"))
    }

    pub(crate) fn summary(&self, digest: String, services: Vec<String>) -> InstalledAdapter {
        InstalledAdapter {
            digest,
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            base_port: self.base_port,
            channels: self.channels.clone(),
            discovery: self.discovery.clone(),
            provider_script: self.provider_script.is_some(),
            client_script: self.client_script.is_some(),
            builtin: self.id == SUNSHINE.id,
            services,
        }
    }

    pub(crate) fn public(&self, digest: String) -> RemoteAdapter {
        RemoteAdapter {
            id: self.id.clone(),
            digest,
            discovery: self.discovery.clone(),
            client_digest: self
                .client_script
                .as_deref()
                .map(|s| self::digest(s.as_bytes())),
            approved: false,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.api != 1 {
            return Err(CoreError::new(
                "VERSION_UNSUPPORTED",
                "This adapter requires a different host API version",
            ));
        }
        if !key(&self.id)
            || !key(&self.version)
            || self.id == SUNSHINE.id && self.digest() != *SUNSHINE_DIGEST
        {
            return Err(CoreError::invalid(
                "Invalid adapter ID or version. The ID sunshine is reserved",
            ));
        }
        crate::node::valid_name(self.name.clone())?;
        self.resolve(self.base_port, &[])?;
        if let Some(kind) = &self.discovery {
            discovery::validate_kind(kind)?;
            let suffix = match self.channels[0].protocol {
                Protocol::Tcp => "._tcp.local.",
                Protocol::Udp => "._udp.local.",
            };
            if !kind.ends_with(suffix) {
                return Err(CoreError::invalid(
                    "The discovery protocol must match the first channel",
                ));
            }
        }
        for source in [&self.provider_script, &self.client_script]
            .into_iter()
            .flatten()
        {
            if !self.channels.iter().any(|c| c.protocol == Protocol::Udp) {
                return Err(CoreError::invalid(
                    "First-packet scripts require a UDP channel",
                ));
            }
            if source.len() > MAX_SCRIPT {
                return Err(CoreError::invalid(
                    "Each adapter script must be 256 KiB or smaller",
                ));
            }
            validate_script(source)?;
        }
        Ok(())
    }

    /// Channel identity survives a port change. Position only selects the primary address.
    pub(crate) fn resolve(
        &self,
        base: u16,
        previous: &[ServiceEndpoint],
    ) -> Result<Vec<ServiceEndpoint>> {
        if !(1..=32).contains(&self.channels.len()) || self.channels[0].offset != 0 {
            return Err(CoreError::invalid(
                "Define 1 to 32 channels and use the base port for the first channel",
            ));
        }
        let mut keys = HashSet::new();
        let mut targets = HashSet::new();
        self.channels
            .iter()
            .map(|c| {
                let port = i32::from(base)
                    .checked_add(c.offset)
                    .and_then(|p| u16::try_from(p).ok())
                    .filter(|p| *p != 0)
                    .ok_or_else(|| CoreError::invalid(format!("Port out of range: {}", c.name)))?;
                if !key(&c.key) || !keys.insert(&c.key) || !targets.insert((c.protocol, port)) {
                    return Err(CoreError::invalid(
                        "Check channel IDs and duplicate ports for the same protocol",
                    ));
                }
                if c.protocol == Protocol::Tcp && (c.reliable || c.priority != Priority::Normal) {
                    return Err(CoreError::invalid(
                        "Packet priority and reliable delivery apply to UDP channels only",
                    ));
                }
                let old = previous.iter().find(|p| p.channel.as_ref() == Some(&c.key));
                Ok(ServiceEndpoint {
                    id: old
                        .map(|p| p.id.clone())
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    channel: Some(c.key.clone()),
                    protocol: c.protocol,
                    name: Some(crate::node::valid_name(c.name.clone())?),
                    target: format!("127.0.0.1:{port}"),
                    web_url: None,
                    state: EndpointState::Ready,
                })
            })
            .collect()
    }
}

pub(crate) const MAX_SCRIPT: usize = 256 * 1024;

/// Execution is off the forwarding worker and limited to the first packet.
pub async fn accept_packet(source: String, channel: String, packet: bytes::Bytes) -> Result<()> {
    ensure_scripts()?;
    let accepted = tokio::task::spawn_blocking(move || script::accept(&source, &channel, &packet))
        .await
        .map_err(|_| CoreError::internal())??;
    if !accepted {
        return Err(CoreError::new(
            "ADAPTER_REJECTED",
            "The app policy rejected the first packet",
        ));
    }
    Ok(())
}
