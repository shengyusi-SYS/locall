//! Supplement relay QAD without coupling probe failures to forwarding startup.
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use futures_util::{StreamExt, stream::FuturesUnordered};
use iroh::{Endpoint, EndpointAddr, TransportAddr, Watcher};
use tokio::{
    sync::{Notify, mpsc, watch},
    time::{sleep, timeout},
};
use url::Url;

use super::{TransportRuntime, tracker::Tracker};
use crate::{
    AddressProbes, CoreError, Result, Settings, StationKind as Kind, StationStatus as Status,
};

const STUN_REFRESH: Duration = Duration::from_secs(25);
const RETRY: Duration = Duration::from_secs(10);
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Server {
    Qad(String, u16),
    Stun(String, u16),
}

fn invalid() -> CoreError {
    CoreError::invalid("Enter a QUIC or STUN server such as quic://host:7842 or stun://host:3478")
}

fn parse(value: &str) -> Result<Server> {
    let url = Url::parse(value).map_err(|_| invalid())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(invalid());
    }
    let host = match url.host().ok_or_else(invalid)? {
        url::Host::Domain(name) => url::Host::parse(name).map_err(|_| invalid())?.to_string(),
        url::Host::Ipv4(ip) => ip.to_string(),
        url::Host::Ipv6(ip) => ip.to_string(),
    };
    if let Ok(ip) = host.parse::<IpAddr>()
        && !crate::node::is_unicast(SocketAddr::new(ip, 1))
    {
        return Err(invalid());
    }
    match url.scheme() {
        "quic" => Ok(Server::Qad(host, url.port().unwrap_or(7842))),
        "stun" => Ok(Server::Stun(host, url.port().unwrap_or(3478))),
        _ => Err(invalid()),
    }
}

fn custom_servers(urls: &[String]) -> Result<BTreeSet<Server>> {
    if urls.is_empty() {
        return Err(CoreError::invalid(
            "Add a probe server or turn off UDP address discovery",
        ));
    }
    urls.iter().map(|value| parse(value)).collect()
}

pub(crate) fn validate_probes(probes: &AddressProbes) -> Result<()> {
    if let AddressProbes::Custom { urls } = probes {
        custom_servers(urls)?;
    }
    Ok(())
}

pub(super) fn servers(settings: &Settings) -> Result<BTreeSet<Server>> {
    match &settings.address_probes {
        AddressProbes::Auto if settings.infrastructure_mode == "hybrid" => {
            Ok(BTreeSet::from([Server::Stun(
                "stun.cloudflare.com".into(),
                3478,
            )]))
        }
        AddressProbes::Custom { urls } => custom_servers(urls),
        _ => Ok(BTreeSet::new()),
    }
}

impl TransportRuntime {
    pub(super) fn start_probes(&self) {
        let servers = &self.infrastructure.probes;
        if !servers.is_empty() {
            self.spawn(run(
                self.endpoint.clone(),
                self.observations.clone(),
                servers.clone(),
                self.infrastructure.tracker.clone(),
                matches!(self.settings.address_probes, AddressProbes::Auto),
            ));
        }
    }
}

#[derive(Default)]
pub(super) struct Observations {
    reset: Notify,
    mapped: watch::Sender<BTreeSet<SocketAddr>>,
}

impl Observations {
    pub(super) fn mapped_families(&self) -> (bool, bool) {
        let mapped = self.mapped.borrow();
        (
            mapped.iter().any(SocketAddr::is_ipv4),
            mapped.iter().any(SocketAddr::is_ipv6),
        )
    }

    pub(super) fn reset(&self) {
        self.reset.notify_one();
    }

    pub(super) async fn wait_for_first(&self) {
        let mut mapped = self.mapped.subscribe();
        let _ = timeout(
            Duration::from_secs(2),
            mapped.wait_for(|set| !set.is_empty()),
        )
        .await;
    }

    pub(super) fn include_in(&self, address: &mut EndpointAddr) {
        address
            .addrs
            .extend(self.mapped.borrow().iter().copied().map(TransportAddr::Ip));
    }

    async fn update(&self, ep: &Endpoint, next: BTreeSet<SocketAddr>) {
        let previous = self.mapped.send_replace(next.clone());
        for &addr in next.difference(&previous) {
            ep.add_external_addr(addr).await;
        }
        for addr in previous.difference(&next) {
            ep.remove_external_addr(addr).await;
        }
    }
}

type Source = (usize, bool);
type Update = (Source, Option<SocketAddr>);

// Two servers may report the same mapping. Withdraw it only when the last
// source drops it. Serialize mutations so stale removals cannot race new adds.
async fn run(
    ep: Endpoint,
    observations: Arc<Observations>,
    servers: BTreeSet<Server>,
    tracker: Arc<Tracker>,
    fallback: bool,
) {
    let mut epoch = ep.network_epoch();
    loop {
        let (tx, mut rx) = mpsc::channel(16);
        let mut tasks = FuturesUnordered::new();
        let families: BTreeSet<_> = ep.bound_sockets().iter().map(SocketAddr::is_ipv4).collect();
        for (index, server) in servers.iter().enumerate() {
            for &v4 in &families {
                if server.supports(v4) {
                    tasks.push(server.watch(&ep, (index, v4), fallback, &tx, &tracker));
                }
            }
        }
        let mut current = BTreeMap::new();
        loop {
            tokio::select! {
                _ = observations.reset.notified() => break,
                change = epoch.updated() => match change {
                    Ok(_) => break,
                    Err(_) => return,
                },
                None = tasks.next() => return,
                Some((source, next)) = rx.recv() => {
                    let old = match next {
                        Some(addr) => current.insert(source, addr),
                        None => current.remove(&source),
                    };
                    if old != next {
                        observations.update(&ep, current.values().copied().collect()).await;
                    }
                }
            }
        }
        drop(tasks);
        observations.update(&ep, BTreeSet::new()).await;
    }
}

impl Server {
    pub(super) fn supports(&self, v4: bool) -> bool {
        let (Self::Qad(host, _) | Self::Stun(host, _)) = self;
        !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv4() != v4)
    }

    pub(super) fn key(&self, v4: bool) -> (Kind, String) {
        let (Self::Qad(host, port) | Self::Stun(host, port)) = self;
        let kind = match (self, v4) {
            (Self::Qad(..), true) => Kind::QadV4,
            (Self::Qad(..), false) => Kind::QadV6,
            (Self::Stun(..), true) => Kind::StunV4,
            (Self::Stun(..), false) => Kind::StunV6,
        };
        let name = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        (kind, name)
    }

    async fn watch(
        &self,
        ep: &Endpoint,
        source: Source,
        fallback: bool,
        tx: &mpsc::Sender<Update>,
        tracker: &Tracker,
    ) {
        let (_, v4) = source;
        let key = self.key(v4);
        if fallback {
            // Give native relay QAD a head start. Do not wait for the whole
            // network report on networks that block its UDP port.
            sleep(Duration::from_secs(3)).await;
        }
        let mut attempt = 0;
        loop {
            if fallback && !needs_fallback(ep, v4) {
                tracker.standby(&key, STUN_REFRESH);
                let _ = tx.send((source, None)).await;
                sleep(STUN_REFRESH).await;
                continue;
            }
            let guard = tracker.begin(&key);
            let result = match timeout(DEADLINE, self.resolve(ep, v4, attempt)).await {
                Err(_) => Err(Status::TimedOut),
                Ok(None) => Err(Status::ResolveFailed),
                Ok(Some(addr)) => Ok(addr),
            };
            match (self, result) {
                (_, Err(error)) => guard.finish(error, Some(RETRY)),
                (Self::Qad(host, _), Ok(addr)) => {
                    let first = async {
                        let mut stream = timeout(DEADLINE, ep.observe_address(addr, host))
                            .await
                            .map_err(|_| Status::TimedOut)?
                            .map_err(|_| Status::Failed)?;
                        let mapped = timeout(DEADLINE, stream.next())
                            .await
                            .map_err(|_| Status::TimedOut)?
                            .filter(|mapped| valid_mapping(*mapped, addr))
                            .ok_or(Status::Failed)?;
                        Ok::<_, Status>((stream, mapped))
                    };
                    match first.await {
                        Ok((mut stream, mapped)) => {
                            guard.finish(Status::Success, None);
                            let _ = tx.send((source, Some(mapped))).await;
                            while let Some(mapped) = stream.next().await {
                                if !valid_mapping(mapped, addr) {
                                    break;
                                }
                                let _ = tx.send((source, Some(mapped))).await;
                            }
                            tracker.transition(&key, Status::Disconnected, Some(RETRY));
                        }
                        Err(reason) => guard.finish(reason, Some(RETRY)),
                    }
                }
                (Self::Stun(..), Ok(addr)) => match binding(ep, addr).await {
                    Ok(mapped) => {
                        guard.finish(Status::Success, Some(STUN_REFRESH));
                        let _ = tx.send((source, Some(mapped))).await;
                        sleep(STUN_REFRESH).await;
                        continue;
                    }
                    Err(reason) => guard.finish(reason, Some(RETRY)),
                },
            }
            // Keep a working destination stable on NATs with per-destination mappings.
            attempt = attempt.wrapping_add(1);
            let _ = tx.send((source, None)).await;
            sleep(RETRY).await;
        }
    }

    async fn resolve(&self, ep: &Endpoint, v4: bool, attempt: usize) -> Option<SocketAddr> {
        let (Self::Qad(host, port) | Self::Stun(host, port)) = self;
        if let Ok(ip) = host.parse() {
            let addr = SocketAddr::new(ip, *port);
            return valid(addr, v4).then_some(addr);
        }
        let resolver = ep.dns_resolver().ok()?;
        let candidates = resolver
            .lookup_ipv4_ipv6(host, DEADLINE)
            .await
            .ok()?
            .map(|ip| SocketAddr::new(ip, *port))
            .filter(|&addr| valid(addr, v4))
            .collect::<Vec<_>>();
        candidates
            .get(attempt.checked_rem(candidates.len())?)
            .copied()
    }
}

fn needs_fallback(ep: &Endpoint, v4: bool) -> bool {
    if !v4
        && !ep
            .addr()
            .ip_addrs()
            .any(|a| a.is_ipv6() && !a.ip().is_loopback())
    {
        return false;
    }
    ep.net_report().get().is_none_or(|r| {
        if v4 {
            r.global_v4.is_none()
        } else {
            r.global_v6.is_none()
        }
    })
}

fn valid(addr: SocketAddr, v4: bool) -> bool {
    addr.is_ipv4() == v4 && addr.port() != 0 && crate::node::is_unicast(addr)
}

fn valid_mapping(mapped: SocketAddr, server: SocketAddr) -> bool {
    valid(mapped, server.is_ipv4()) && (!mapped.ip().is_loopback() || server.ip().is_loopback())
}

async fn binding(ep: &Endpoint, server: SocketAddr) -> std::result::Result<SocketAddr, Status> {
    let mut failure = Status::TimedOut;
    for seconds in [1, 2] {
        match timeout(Duration::from_secs(seconds), ep.stun_binding(server)).await {
            Ok(Ok(mapped)) if valid_mapping(mapped, server) => return Ok(mapped),
            Ok(_) => failure = Status::Failed,
            Err(_) => (),
        }
    }
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::endpoint::presets;
    use tokio::net::UdpSocket;

    #[test]
    fn normalizes_probe_servers_and_rejects_malformed_configuration() {
        assert_eq!(
            parse("quic://QAD.example/").unwrap(),
            Server::Qad("qad.example".into(), 7842)
        );
        assert_eq!(
            parse("stun://[2001:db8::1]").unwrap(),
            Server::Stun("2001:db8::1".into(), 3478)
        );
        assert!(validate_probes(&AddressProbes::Custom { urls: vec![] }).is_err());
        for url in [
            "stun:host",
            "tcp://host",
            "quic://user@host",
            "stun://host:0",
            "stun://host/path",
            "quic://host?port=1",
            "quic://[ff02::1]",
            "stun://0.0.0.0",
        ] {
            assert!(parse(url).is_err(), "{url}");
        }
        assert!(!valid_mapping(
            "127.0.0.1:42".parse().unwrap(),
            "192.0.2.1:3478".parse().unwrap()
        ));
    }

    #[tokio::test]
    async fn installs_and_withdraws_stun_mapping_on_network_reset() {
        let ep = Endpoint::builder(presets::Minimal).bind().await.unwrap();
        let stun = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server = parse(&format!("stun://{}", stun.local_addr().unwrap())).unwrap();
        let observations = Arc::new(Observations::default());
        let mut addresses = ep.watch_addr();
        let tracker = Arc::new(Tracker::default());
        let run = run(
            ep.clone(),
            observations.clone(),
            BTreeSet::from([server]),
            tracker.clone(),
            false,
        );
        let check = async {
            let mut request = [0u8; 128];
            let (_, sender) = stun.recv_from(&mut request).await.unwrap();
            // Binding Success, one IPv4 XOR-MAPPED-ADDRESS for 192.0.2.1:4444.
            let mapped: SocketAddr = "192.0.2.1:4444".parse().unwrap();
            let mut response = vec![1, 1, 0, 12];
            response.extend_from_slice(&request[4..20]);
            response.extend_from_slice(&[0, 32, 0, 8, 0, 1]);
            response.extend_from_slice(&(mapped.port() ^ 0x2112).to_be_bytes());
            response.extend_from_slice(&(0xc0000201u32 ^ 0x2112a442).to_be_bytes());
            stun.send_to(&response, sender).await.unwrap();
            while !addresses.get().ip_addrs().any(|addr| *addr == mapped) {
                addresses.updated().await.unwrap();
            }
            let station = tracker.snapshot().pop().unwrap();
            assert_eq!(
                (station.kind, station.status),
                (Kind::StunV4, Status::Success)
            );
            assert_eq!(
                (station.attempts, station.successes, station.in_flight),
                (1, 1, 0)
            );
            assert!(station.next_at.is_some());
            let mut invite = EndpointAddr::new(ep.id());
            observations.include_in(&mut invite);
            assert_eq!(invite.ip_addrs().next(), Some(&mapped));
            observations.reset();
            while addresses.get().ip_addrs().any(|addr| *addr == mapped) {
                addresses.updated().await.unwrap();
            }
            // A new transaction must start without waiting out the refresh timer.
            stun.recv_from(&mut request).await.unwrap();
        };
        tokio::select! {
            _ = run => panic!("probe supervisor exited early"),
            res = timeout(DEADLINE, check) => res.unwrap(),
        }
        ep.close().await;
    }
}
