//! Merge an edit into the latest stored settings inside the node's control task.
use std::net::SocketAddr;

use sqlx::SqlitePool;

use super::{Node, is_unicast, valid_device_name};
use crate::{
    CoreError, NetworkInterfaces, Result, Settings, TcpSettings, UpdateSettings, UpdateTcp, store,
};

pub(super) async fn initialize(pool: &SqlitePool, name: String, device_id: &str) -> Result<()> {
    if store::metadata(pool, "settings").await?.is_some() {
        return Ok(());
    }
    let node_name = if name.trim().is_empty() {
        whoami::fallible::devicename()
            .ok()
            .filter(|name| {
                !name.trim().is_empty()
                    && !matches!(name.trim(), "localhost" | "localhost.localdomain")
            })
            .map(|name| name.trim().chars().take(64).collect())
            .unwrap_or_else(|| format!("Locall {}", &device_id[..6]))
    } else {
        name
    };
    save(
        pool,
        &Settings {
            node_name,
            ..Settings::default()
        },
    )
    .await
}

async fn save(pool: &SqlitePool, settings: &Settings) -> Result<()> {
    let value = serde_json::to_string(settings).map_err(|_| CoreError::internal())?;
    store::set_metadata(pool, "settings", &value).await
}

pub(super) async fn read_settings(pool: &SqlitePool) -> Result<Settings> {
    let value = store::metadata(pool, "settings")
        .await?
        .ok_or_else(CoreError::internal)?;
    serde_json::from_str(&value).map_err(|_| CoreError::new("STORAGE_FAILURE", "Invalid settings"))
}

impl Node {
    pub async fn settings(&self) -> Result<Settings> {
        self.execute(|state| Box::pin(read_settings(&state.pool)))
            .await
    }

    /// Check the whole edit before the host changes its startup registration.
    pub async fn validate_settings(&self, update: &UpdateSettings) -> Result<()> {
        let interfaces = update.interfaces(self).await;
        update
            .clone()
            .apply(&mut self.settings().await?, interfaces)
    }

    pub async fn update_settings(&self, update: UpdateSettings) -> Result<Settings> {
        let egress_updated = update.egress.is_some();
        let interfaces = update.interfaces(self).await;
        let updated = self.store_settings(update, interfaces).await?;
        if egress_updated && *self.inner.runtime_state.borrow() == crate::RuntimeState::Waiting {
            self.reconcile_runtime().await?;
        }
        Ok(updated)
    }

    pub(crate) async fn store_settings(
        &self,
        update: UpdateSettings,
        interfaces: Option<NetworkInterfaces>,
    ) -> Result<Settings> {
        let node = self.clone();
        self.execute(move |state| {
            Box::pin(async move {
                let previous = read_settings(&state.pool).await?;
                let mut settings = previous.clone();
                update.apply(&mut settings, interfaces)?;
                if settings != previous {
                    save(&state.pool, &settings).await?;
                }
                if settings.node_name != previous.node_name
                    && let Some(runtime) = &state.transport
                {
                    runtime.announce_change(node, None);
                }
                Ok(settings)
            })
        })
        .await
    }
}

impl UpdateSettings {
    pub(crate) async fn interfaces(&self, node: &Node) -> Option<NetworkInterfaces> {
        if self.egress.is_some() || self.tcp.is_some_and(|tcp| tcp.bind.flatten().is_some()) {
            Some(node.network_interfaces().await)
        } else {
            None
        }
    }

    fn apply(self, settings: &mut Settings, interfaces: Option<NetworkInterfaces>) -> Result<()> {
        if let Some(name) = self.node_name {
            settings.node_name = valid_device_name(name)?;
        }
        if let Some(listen) = self.management_listen {
            listen
                .parse::<SocketAddr>()
                .map_err(|_| CoreError::invalid("Invalid dashboard listen address"))?;
            settings.management_listen = listen;
        }
        let validate_relays =
            self.relay_urls.is_some() || self.infrastructure_mode.as_deref() == Some("hybrid");
        if let Some(mode) = self.infrastructure_mode {
            if !matches!(mode.as_str(), "default" | "hybrid" | "private") {
                return Err(CoreError::invalid(
                    "Infrastructure mode must be default, hybrid or private",
                ));
            }
            settings.infrastructure_mode = mode;
        }
        if let Some(urls) = self.relay_urls {
            settings.relay_urls = urls;
        }
        if validate_relays {
            // Switching modes can publish a previously private relay URL.
            settings.configured_relays()?;
        }
        if let Some(urls) = self.discovery_urls {
            for url in &urls {
                parse_discovery_url(url)?;
            }
            settings.discovery_urls = urls;
        }
        if let Some(url) = self.proxy_url {
            parse_proxy_url(url.trim())?;
            settings.proxy_url = url.trim().to_owned();
        }
        if let Some(probes) = self.address_probes {
            crate::transport::validate_probes(&probes)?;
            settings.address_probes = probes;
        }
        if let Some(tcp) = self.tcp {
            settings.tcp = tcp.apply(settings.tcp)?;
        }
        settings.direct_port = self.direct_port.unwrap_or(settings.direct_port);
        if settings.direct_port != 0
            && settings
                .tcp
                .bind
                .is_some_and(|bind| bind.port() == settings.direct_port)
        {
            return Err(CoreError::invalid(
                "Use separate ports for direct connections and TCP punching",
            ));
        }
        if let Some(egress) = self.egress {
            settings.egress = egress;
        }
        if let Some(interfaces) = interfaces {
            interfaces.validate(&settings.egress, settings.tcp.bind)?;
        }
        if let Some(patch) = self.transport {
            settings.transport.apply(patch);
        }
        settings.lan_discovery = self.lan_discovery.unwrap_or(settings.lan_discovery);
        settings.keep_running = self.keep_running.unwrap_or(settings.keep_running);
        settings.start_on_boot = self.start_on_boot.unwrap_or(settings.start_on_boot);
        Ok(())
    }
}

impl Settings {
    pub(crate) fn configured_relays(&self) -> Result<Vec<iroh::RelayUrl>> {
        self.relay_urls.iter().map(|value| {
            let url = parse_relay_url(value)?;
            // Pkarr publishes the complete URL, including any user info or query.
            if self.infrastructure_mode == "hybrid" && has_credentials_or_parameters(&url) {
                return Err(CoreError::invalid(
                    "Hybrid mode publishes relay URLs. Remove credentials, queries and fragments",
                ));
            }
            Ok(url)
        }).collect()
    }
}

pub(crate) fn parse_relay_url(value: &str) -> Result<iroh::RelayUrl> {
    value
        .parse::<iroh::RelayUrl>()
        .ok()
        .filter(|url| url.signature_canonical().is_some() && url.port() != Some(0))
        .ok_or_else(|| CoreError::invalid("Invalid relay URL"))
}

pub(crate) fn has_credentials_or_parameters(url: &url::Url) -> bool {
    !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
}

fn http_endpoint(value: &str) -> Option<url::Url> {
    value.parse::<url::Url>().ok().filter(|url| {
        matches!(url.scheme(), "https" | "http") && url.has_host() && url.port() != Some(0)
    })
}

pub(crate) fn parse_discovery_url(value: &str) -> Result<url::Url> {
    let mut url =
        http_endpoint(value).ok_or_else(|| CoreError::invalid("Invalid discovery URL"))?;
    // iroh appends the z-base-32 key as one path segment. Avoid /pkarr//key.
    if let Ok(mut segments) = url.path_segments_mut() {
        segments.pop_if_empty();
    }
    Ok(url)
}

pub(crate) fn parse_proxy_url(value: &str) -> Result<Option<url::Url>> {
    if value.is_empty() {
        return Ok(None);
    }
    // Settings are visible to dashboard clients and stored in plain text.
    http_endpoint(value)
        .filter(|url| url.path() == "/" && !has_credentials_or_parameters(url))
        .map(Some)
        .ok_or_else(|| {
            CoreError::invalid("Enter an HTTP or HTTPS proxy address without credentials or a path")
        })
}

impl UpdateTcp {
    fn apply(self, current: TcpSettings) -> Result<TcpSettings> {
        let tcp = TcpSettings {
            disable_port_mapping: self
                .disable_port_mapping
                .unwrap_or(current.disable_port_mapping),
            bind: self.bind.unwrap_or(current.bind),
            // Removing the source also removes its public address.
            candidate: self.candidate.unwrap_or(match self.bind {
                Some(None) => None,
                _ => current.candidate,
            }),
        };
        let Some(bind) = tcp.bind else {
            if tcp.candidate.is_some() {
                return Err(CoreError::invalid("Set the local TCP address first"));
            }
            return Ok(tcp);
        };
        if !is_unicast(bind) {
            return Err(CoreError::invalid(
                "Specify a unicast IP for the local TCP address",
            ));
        }
        if let Some(candidate) = tcp.candidate {
            if !is_unicast(candidate) || candidate.port() == 0 {
                return Err(CoreError::invalid(
                    "Specify a unicast IP and port for the advertised TCP address",
                ));
            }
            if bind.port() == 0 {
                return Err(CoreError::invalid(
                    "A fixed local port is required when advertising a TCP address",
                ));
            }
            if bind.is_ipv4() != candidate.is_ipv4()
                || bind.ip().is_loopback() != candidate.ip().is_loopback()
            {
                return Err(CoreError::invalid(
                    "Use the same IP version for both TCP addresses and pair loopback addresses together",
                ));
            }
        }
        Ok(tcp)
    }
}

#[cfg(test)]
#[tokio::test]
async fn waiting_for_network_respects_resume_and_pause() {
    use crate::{Egress, NodeConfig, RuntimeState};

    let directory = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(directory.path())).await.unwrap();
    // Simulate a saved interface that disappeared before startup.
    let mut settings = node.settings().await.unwrap();
    settings.keep_running = true;
    settings.infrastructure_mode = "private".into();
    settings.egress = Egress::Interface {
        interface_id: "absent".into(),
    };
    node.execute(move |state| Box::pin(async move { save(&state.pool, &settings).await }))
        .await
        .unwrap();
    node.reconcile_runtime().await.unwrap();
    node.network_changed().await;
    assert_eq!(
        node.snapshot().await.unwrap().runtime,
        RuntimeState::Waiting
    );
    assert_eq!(
        node.transport().await.err().unwrap().code,
        "EGRESS_UNAVAILABLE"
    );

    node.update_settings(UpdateSettings {
        egress: Some(Egress::System),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(
        node.snapshot().await.unwrap().runtime,
        RuntimeState::Running
    );
    // Disconnect after submitting the edit. The next callback must observe the pause.
    let mut pause = Box::pin(node.set_keep_running(false));
    assert!(futures_util::poll!(&mut pause).is_pending());
    drop(pause);
    node.network_changed().await;
    assert!(!node.settings().await.unwrap().keep_running);
    assert_eq!(
        node.snapshot().await.unwrap().runtime,
        RuntimeState::Stopped
    );
}
