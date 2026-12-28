//! Resolve the infrastructure policy once per forwarding session. Only hybrid
//! adds user services to n0, and only private constrains remote relay hints.
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex},
};

use futures_util::{StreamExt, stream::BoxStream};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, TransportAddr, Watcher,
    address_lookup::{
        self, AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, PkarrPublisher,
        PkarrResolver,
    },
    endpoint::{Builder, NetReportConfig, RelayPingError, default_relay_mode, presets},
};
use url::Url;

use super::{TransportRuntime, links::host, tracker::Tracker};
use crate::{
    AddressProbes, CoreError, LinkReport, RelayChange, RelayHealth, RelayObservation, RelayProbe,
    Result, Settings, StationKind as Kind, StationOrigin as Origin, StationStatus, model::now_ms,
    node::settings,
};

pub(super) fn changed(saved: &Settings, active: &Settings) -> bool {
    saved.lan_discovery != active.lan_discovery
        || saved.infrastructure_mode != active.infrastructure_mode
        || saved.proxy_url != active.proxy_url
        || saved.address_probes != active.address_probes
        || (saved.infrastructure_mode != "default"
            && (saved.relay_urls != active.relay_urls
                || saved.discovery_urls != active.discovery_urls))
}

#[derive(Clone)]
pub(super) struct Infrastructure {
    public: bool,
    pub(super) tracker: Arc<Tracker>,
    rejected: Arc<Mutex<BTreeMap<iroh::RelayUrl, RelayHealth>>>,
    changes: Arc<Mutex<VecDeque<RelayChange>>>,
    relays: RelayMap,
    discovery: BTreeSet<Url>,
    pub(super) proxy: Option<Url>,
    pub(super) probes: BTreeSet<super::probes::Server>,
}

impl Infrastructure {
    pub(super) fn new(settings: &Settings) -> Result<Self> {
        let (public, custom) = match settings.infrastructure_mode.as_str() {
            "default" => (true, false),
            "hybrid" => (true, true),
            "private" => (false, true),
            _ => {
                return Err(CoreError::invalid(
                    "Infrastructure mode must be default, hybrid or private",
                ));
            }
        };
        let relays = if public {
            default_relay_mode().relay_map()
        } else {
            RelayMap::empty()
        };
        let mut discovery = BTreeSet::new();
        let tracker = Arc::new(Tracker::default());
        let mut custom_relays = Vec::new();
        if custom {
            custom_relays = settings.configured_relays()?;
            for url in custom_relays.iter().cloned() {
                if !relays.contains(&url) {
                    relays.insert(url.clone(), Arc::new(RelayConfig::from(url)));
                }
            }
            for value in &settings.discovery_urls {
                let url = settings::parse_discovery_url(value)?;
                tracker.register(Kind::PkarrPublish, host(&url), Origin::Custom);
                tracker.register(Kind::PkarrLookup, host(&url), Origin::Custom);
                discovery.insert(url);
            }
        }
        // A relay with no QAD service is still usable via HTTPS/WSS. Never use
        // independent probe servers as relay candidates.
        for config in relays.relays::<Vec<_>>() {
            let origin = if custom_relays.contains(&config.url) {
                Origin::Custom
            } else {
                Origin::Builtin
            };
            tracker.register(Kind::Relay, host(&config.url), origin);
            tracker.register(Kind::Https, host(&config.url), origin);
            if !matches!(settings.address_probes, AddressProbes::Auto)
                || config
                    .url
                    .host_str()
                    .is_some_and(|host| host.trim_end_matches('.').ends_with(".workers.dev"))
            {
                let mut config = (*config).clone();
                config.quic = None;
                relays.insert(config.url.clone(), Arc::new(config));
            } else if let Some(quic) = &config.quic {
                let port = if quic.port == 0 { 7842 } else { quic.port };
                let name = config
                    .url
                    .host_str()
                    .unwrap_or_default()
                    .trim_end_matches('.');
                for kind in [Kind::QadV4, Kind::QadV6] {
                    tracker.register(kind, format!("{name}:{port}"), origin);
                }
            }
        }
        let probes = super::probes::servers(settings)?;
        for server in &probes {
            let origin = if matches!(settings.address_probes, AddressProbes::Auto) {
                Origin::Fallback
            } else {
                Origin::Custom
            };
            for v4 in [true, false] {
                if !server.supports(v4) {
                    continue;
                }
                let (kind, host) = server.key(v4);
                tracker.register(kind, host, origin);
            }
        }
        Ok(Self {
            tracker,
            rejected: Default::default(),
            changes: Default::default(),
            public,
            relays,
            discovery,
            proxy: settings::parse_proxy_url(&settings.proxy_url)?,
            probes,
        })
    }

    pub(super) fn has_discovery(&self) -> bool {
        self.public || !self.discovery.is_empty()
    }

    pub(super) fn has_relay(&self) -> bool {
        !self.relays.is_empty()
    }

    /// A peer may advertise a relay via a different address source.
    pub(super) fn permits_relay(&self, url: &iroh::RelayUrl) -> bool {
        (self.public || self.relays.contains(url))
            && !self.rejected.lock().unwrap().contains_key(url)
    }

    pub(super) fn builder(&self) -> Builder {
        let mut builder = if self.public {
            Endpoint::builder(presets::N0)
        } else {
            Endpoint::builder(presets::Minimal)
        };
        let mut config = NetReportConfig::default();
        config.observer = Some(self.tracker.clone());
        builder = builder.net_report_config(config);
        if self.has_relay() {
            builder = builder.relay_mode(RelayMode::Custom(self.relays.clone()));
        }
        for url in &self.discovery {
            builder = builder.address_lookup(PkarrPublisher::builder(url.clone()));
            builder = if self.public {
                builder.address_lookup(PkarrResolver::builder(url.clone()))
            } else {
                builder.address_lookup(PrivateResolverBuilder(url.clone(), self.relays.clone()))
            };
        }
        if let Some(proxy) = &self.proxy {
            builder = builder.proxy_url(proxy.clone());
        }
        builder
    }

    pub(super) fn history(&self, address: EndpointAddr) -> EndpointAddr {
        private_address(address, &self.relays)
    }

    pub(super) fn filter(&self, mut address: EndpointAddr) -> EndpointAddr {
        if self.public {
            // IP-only LAN links are scoped to active interfaces in filter_hint.
            address.addrs.retain(
                |addr| matches!(addr, TransportAddr::Relay(url) if self.relays.contains(url)),
            );
            address
        } else {
            private_address(address, &self.relays)
        }
    }
}

fn private_address(mut address: EndpointAddr, relays: &RelayMap) -> EndpointAddr {
    address.addrs.retain(|addr| match addr {
        TransportAddr::Relay(url) => relays.contains(url),
        TransportAddr::Ip(_) => true,
        _ => false,
    });
    address
}

// A RelayMap controls home relay selection. By itself it doesn't constrain the
// relay a peer advertises in its signed discovery record.
#[derive(Debug)]
struct ScopedResolver<T>(T, RelayMap);

#[derive(Debug)]
struct PrivateResolverBuilder(Url, RelayMap);

impl AddressLookupBuilder for PrivateResolverBuilder {
    fn into_address_lookup(
        self,
        endpoint: &Endpoint,
    ) -> std::result::Result<impl AddressLookup, AddressLookupBuilderError> {
        Ok(ScopedResolver(
            PkarrResolver::builder(self.0).into_address_lookup(endpoint)?,
            self.1,
        ))
    }
}

impl<T: AddressLookup> AddressLookup for ScopedResolver<T> {
    fn resolve(
        &self,
        id: EndpointId,
    ) -> Option<BoxStream<'static, std::result::Result<address_lookup::Item, address_lookup::Error>>>
    {
        let relays = self.1.clone();
        Some(
            self.0
                .resolve(id)?
                .map(move |result| {
                    result.map(|item| {
                        let addr = private_address(item.to_endpoint_addr(), &relays);
                        let info = address_lookup::EndpointInfo::from(addr)
                            .with_user_data(item.user_data());
                        address_lookup::Item::new(info, item.provenance(), item.last_updated())
                    })
                })
                .boxed(),
        )
    }
}

impl crate::Node {
    pub async fn probe_relay(&self, name: &str) -> Result<RelayProbe> {
        let runtime = self.transport().await?;
        let _permit = runtime.check_slot()?;
        let infra = &runtime.infrastructure;
        let url = infra
            .relays
            .urls::<Vec<_>>()
            .into_iter()
            .chain(infra.rejected.lock().unwrap().keys().cloned())
            .find(|url| host(url) == name)
            .ok_or_else(|| CoreError::invalid("Choose a configured relay"))?;
        let (status, rtt_ms) = match runtime.endpoint.ping_relay(url).await {
            Ok(rtt) => (StationStatus::Success, Some(rtt.as_secs_f64() * 1000.0)),
            Err(RelayPingError::Denied) => (StationStatus::Denied, None),
            Err(RelayPingError::Incompatible) => (StationStatus::Incompatible, None),
            Err(RelayPingError::TimedOut) => (StationStatus::TimedOut, None),
            Err(_) => (StationStatus::Failed, None),
        };
        Ok(RelayProbe {
            host: name.into(),
            status,
            rtt_ms,
        })
    }
}

impl TransportRuntime {
    pub(super) fn link_report(&self) -> LinkReport {
        let net = self.endpoint.net_report().get();
        let homes = self.endpoint.home_relay_status().get();
        let infra = &self.infrastructure;
        let rejected = infra.rejected.lock().unwrap().clone();
        let mut urls = infra.relays.urls::<BTreeSet<_>>();
        urls.extend(rejected.keys().cloned());
        let mut relays = Vec::new();
        for url in urls {
            let health = match homes.iter().find(|relay| relay.url() == &url) {
                Some(r) if r.is_connected() => RelayHealth::Connected,
                Some(r) if r.auth_denied_reason().is_some() => RelayHealth::Denied,
                Some(r) if r.is_protocol_incompatible() => RelayHealth::Incompatible,
                Some(r) if r.last_error().is_some() => RelayHealth::Unreachable,
                Some(_) => RelayHealth::Connecting,
                None => rejected
                    .get(&url)
                    .copied()
                    .unwrap_or(RelayHealth::Candidate),
            };
            let latency_ms = net
                .as_ref()
                .and_then(|report| {
                    report
                        .relay_latency
                        .iter()
                        .filter(|(_, relay, _)| *relay == &url)
                        .map(|(_, _, duration)| duration)
                        .min()
                })
                .map(|duration| duration.as_secs_f64() * 1000.0);
            relays.push(RelayObservation {
                host: host(&url),
                health,
                latency_ms,
            });
        }
        let (v4, v6) = self.observations.mapped_families();
        let (tcp, tcp_listen_error) = self.tcp_listener_status();
        LinkReport {
            udp_listen_addresses: self
                .network
                .listen_addresses(&self.endpoint.bound_sockets()),
            tcp_listen_addresses: self
                .network
                .tcp_addresses(&tcp)
                .into_iter()
                .map(|addr| addr.to_string())
                .collect(),
            tcp_listen_error,
            lan: self.discovery.status(),
            now: now_ms(),
            stations: infra.tracker.snapshot(),
            started_at: self.started_at,
            relay_changes: infra
                .changes
                .lock()
                .unwrap()
                .iter()
                .rev()
                .cloned()
                .collect(),
            infrastructure_mode: self.settings.infrastructure_mode.clone(),
            proxy_host: infra.proxy.as_ref().map(host),
            relays,
            discovery_hosts: infra.discovery.iter().map(host).collect(),
            probes_enabled: !matches!(self.settings.address_probes, AddressProbes::Disabled),
            mapped_v4: v4 || net.as_ref().is_some_and(|r| r.global_v4.is_some()),
            mapped_v6: v6 || net.as_ref().is_some_and(|r| r.global_v6.is_some()),
            mapping_varies: net.as_ref().and_then(|r| r.mapping_varies_by_dest()),
        }
    }

    // A manual retry can recover after the user fixes a remote allowlist. Keep
    // automatic network changes from repeatedly contacting denied relays.
    pub(super) async fn retry_rejected_relays(&self) -> Result<()> {
        if self.infrastructure.rejected.lock().unwrap().is_empty() {
            return Ok(());
        }
        let configured = Infrastructure::new(&self.settings)?;
        let rejected = std::mem::take(&mut *self.infrastructure.rejected.lock().unwrap());
        for (url, _) in rejected {
            if let Some(config) = configured.relays.get(&url) {
                self.endpoint.insert_relay(url, config).await;
            }
        }
        Ok(())
    }

    pub(super) fn watch_relay_access(&self) {
        if !self.infrastructure.has_relay() {
            return;
        }
        let may_remove = self.settings.infrastructure_mode != "default";
        let changes = self.infrastructure.changes.clone();
        // A relay can win the latency probe but reject the WebSocket handshake.
        // iroh retries the same credentials indefinitely. Let it pick another
        // home for this session, without rewriting saved settings on disk.
        let rejected = self.infrastructure.rejected.clone();
        let ep = self.endpoint.clone();
        let relays = self.infrastructure.relays.clone();
        self.spawn(async move {
            let mut status = ep.home_relay_status();
            loop {
                let homes = status.get();
                let mut connected: Vec<_> = homes
                    .iter()
                    .filter(|r| r.is_connected())
                    .map(|r| host(r.url()))
                    .collect();
                connected.sort();
                {
                    let mut events = changes.lock().unwrap();
                    if events.back().is_none_or(|e| e.connected != connected) {
                        if events.len() >= 32 {
                            events.pop_front();
                        }
                        events.push_back(RelayChange {
                            at: now_ms(),
                            connected,
                        });
                    }
                }
                for relay in homes {
                    if may_remove
                        && relays.len() > 1
                        && relays.contains(relay.url())
                        && (relay.auth_denied_reason().is_some()
                            || relay.is_protocol_incompatible())
                    {
                        tracing::warn!("Relay refused the handshake, trying another home relay");
                        let reason = if relay.auth_denied_reason().is_some() {
                            RelayHealth::Denied
                        } else {
                            RelayHealth::Incompatible
                        };
                        rejected.lock().unwrap().insert(relay.url().clone(), reason);
                        ep.remove_relay(relay.url()).await;
                    }
                }
                if status.updated().await.is_err() {
                    break;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UpdateSettings;

    fn settings(mode: &str) -> Settings {
        Settings {
            infrastructure_mode: mode.into(),
            relay_urls: vec!["https://relay.example.workers.dev".into()],
            discovery_urls: vec![
                "https://relay.example.workers.dev/pkarr/".into(),
                "https://relay.example.workers.dev/pkarr".into(),
            ],
            ..Settings::default()
        }
    }

    #[test]
    fn only_hybrid_extends_public_services_and_adds_stun() {
        let default = Infrastructure::new(&settings("default")).unwrap();
        assert_eq!(default.relays, default_relay_mode().relay_map());
        assert!(default.discovery.is_empty());
        assert!(default.probes.is_empty());
        assert!(!changed(&settings("default"), &Settings::default()));

        let hybrid = Infrastructure::new(&settings("hybrid")).unwrap();
        let url = settings("hybrid").relay_urls[0].parse().unwrap();
        assert_eq!(hybrid.relays.len(), default.relays.len() + 1);
        for public in default.relays.urls::<Vec<_>>() {
            assert_eq!(hybrid.relays.get(&public), default.relays.get(&public));
        }
        assert!(hybrid.relays.get(&url).unwrap().quic.is_none());
        assert_eq!(hybrid.discovery.len(), 1);
        assert_eq!(hybrid.discovery.first().unwrap().path(), "/pkarr");
        assert_eq!(hybrid.probes.len(), 1);

        let private = Infrastructure::new(&settings("private")).unwrap();
        assert!(!private.public);
        assert!(private.probes.is_empty());
        assert_eq!(private.relays.urls::<Vec<_>>(), [url]);
    }

    #[tokio::test]
    async fn invitation_and_discovery_cannot_add_a_public_relay_to_private_mode() {
        let private = Infrastructure::new(&settings("private")).unwrap();
        let allowed = private.relays.urls::<Vec<_>>().pop().unwrap();
        let id = iroh::SecretKey::generate().public();
        let expected = EndpointAddr::new(id)
            .with_relay_url(allowed.clone())
            .with_ip_addr("192.0.2.1:1234".parse().unwrap());
        let peer = expected
            .clone()
            .with_relay_url("https://unlisted.example".parse().unwrap());
        assert_eq!(private.filter(peer.clone()), expected);
        let lookup = ScopedResolver(
            address_lookup::MemoryLookup::from_endpoint_info([peer.clone()]),
            private.relays,
        );
        let item = lookup.resolve(id).unwrap().next().await.unwrap().unwrap();
        assert_eq!(item.to_endpoint_addr(), expected);

        let hybrid = Infrastructure::new(&settings("hybrid")).unwrap();
        assert_eq!(
            hybrid.filter(peer),
            EndpointAddr::new(id).with_relay_url(allowed)
        );
    }

    #[test]
    fn probe_override_replaces_native_qad_without_changing_relays() {
        let mut saved = settings("hybrid");
        let before = Infrastructure::new(&saved).unwrap().relays.urls::<Vec<_>>();
        for mode in [
            AddressProbes::Custom {
                urls: vec!["quic://qad.example".into(), "stun://stun.example".into()],
            },
            AddressProbes::Disabled,
        ] {
            saved.address_probes = mode;
            let infra = Infrastructure::new(&saved).unwrap();
            assert_eq!(infra.relays.urls::<Vec<_>>(), before);
            assert!(
                infra
                    .relays
                    .relays::<Vec<_>>()
                    .iter()
                    .all(|relay| relay.quic.is_none())
            );
            assert_eq!(
                infra.probes.len(),
                if saved.address_probes == AddressProbes::Disabled {
                    0
                } else {
                    2
                }
            );
            assert!(changed(&saved, &settings("hybrid")));
        }
    }

    #[tokio::test]
    async fn switching_to_hybrid_cannot_publish_saved_relay_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let node = crate::Node::open(crate::NodeConfig::new(dir.path()))
            .await
            .unwrap();
        let private = node
            .update_settings(UpdateSettings {
                infrastructure_mode: Some("private".into()),
                relay_urls: Some(vec!["https://relay.example/?token=private".into()]),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            node.update_settings(UpdateSettings {
                infrastructure_mode: Some("hybrid".into()),
                ..Default::default()
            })
            .await
            .is_err()
        );
        assert_eq!(node.settings().await.unwrap(), private);
        let unsafe_settings = Settings {
            infrastructure_mode: "hybrid".into(),
            ..private
        };
        assert!(Infrastructure::new(&unsafe_settings).is_err());
    }

    #[test]
    fn validates_protocols_and_rejects_proxy_credentials() {
        for invalid in [
            "socks5://localhost:1080",
            "http://admin:pw@proxy.example",
            "https://proxy.example/path",
            "http://proxy.example:0",
            "http://proxy.example/?token=x",
        ] {
            assert!(settings::parse_proxy_url(invalid).is_err());
        }
        let mut saved = settings("default");
        saved.proxy_url = "http://127.0.0.1:8080".into();
        assert!(Infrastructure::new(&saved).unwrap().proxy.is_some());
        assert!(changed(&saved, &Settings::default()));
        assert!(settings::parse_relay_url("file:///etc/hosts").is_err());
        assert!(settings::parse_discovery_url("udp://pkarr.example").is_err());
        assert!(settings::parse_proxy_url("").unwrap().is_none());
    }
}
