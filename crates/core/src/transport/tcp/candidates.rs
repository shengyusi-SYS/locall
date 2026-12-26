//! Gather fresh TCP sockets only when a peer actually needs a carrier.
use std::{
    io,
    net::{IpAddr, SocketAddr},
    num::NonZeroU16,
    time::Duration,
};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream},
};
use iroh::{
    TransportAddr,
    endpoint::{Connection, LocalTransportAddr, Path},
};
use netwatch::interfaces::HomeRouter;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use super::{
    Attempt, TransportRuntime,
    punch::{Candidate, TcpPunch},
};
use crate::{TcpSettings, TcpStage, network::Network, node::is_unicast};

const MAX_ADDRESSES: usize = 8;

// The lease also owns cleanup if sync, dialing or peer confirmation is cancelled.
pub(super) struct Mapping(portmapper::Client);

impl Drop for Mapping {
    fn drop(&mut self) {
        self.0.deactivate();
    }
}

pub(super) struct Candidates {
    sockets: Vec<TcpPunch>,
    addresses: Vec<SocketAddr>,
    hints: Vec<UdpHint>,
    bind: Option<SocketAddr>,
    mapping: Option<Mapping>,
}

// Deliberately discard both UDP ports. Only an advertised TCP address can
// supply a port; an existing service may have a better exit than control.
#[derive(Clone, Copy, PartialEq, Eq)]
struct UdpHint {
    local: IpAddr,
    peer: IpAddr,
}

impl UdpHint {
    fn from_path(runtime: &TransportRuntime, path: Path<'_>) -> Option<Self> {
        let (local, peer) = match (path.local_addr(), path.remote_addr()) {
            (LocalTransportAddr::Ip(ip), TransportAddr::Ip(remote)) => (
                ip.or_else(|| runtime.network.route_source(*remote).ok())?,
                remote.ip(),
            ),
            (_, TransportAddr::Custom(remote)) => {
                let route = runtime.carrier.path(remote)?;
                (route.local_addr.ip(), route.peer_addr.ip())
            }
            _ => return None,
        };
        (local.is_ipv4() == peer.is_ipv4()).then_some(Self { local, peer })
    }

    fn current(runtime: &TransportRuntime, conn: &Connection, ips: &[IpAddr]) -> Vec<Self> {
        let mut hints = Vec::new();
        let mut observe = |path: Path<'_>| {
            if let Some(hint) = Self::from_path(runtime, path)
                && ips.contains(&hint.local)
                && !hints.contains(&hint)
            {
                hints.push(hint);
            }
        };
        for (service, id) in runtime.services.udp_routes(conn.remote_id()) {
            if let Some(path) = service.paths().get(id) {
                observe(path);
            }
        }
        for path in conn.paths().iter() {
            if matches!(path.remote_addr(), TransportAddr::Ip(_)) {
                observe(path);
            }
        }
        hints
    }
}

fn prioritize(hints: &[UdpHint], remote: &mut Vec<SocketAddr>) {
    // Try a port-preserving NAT only if the advertised private TCP port
    // is unambiguous. Keep advertised mappings as independent candidates.
    let mut private = remote
        .iter()
        .filter(|a| a.is_ipv4() && lan(a.ip()) && !a.ip().is_loopback());
    if let (Some(addr), None) = (private.next(), private.next()) {
        let port = addr.port();
        for hint in hints {
            if hint.peer.is_ipv4() && !lan(hint.peer) && !remote.iter().any(|a| a.ip() == hint.peer)
            {
                remote.push(SocketAddr::new(hint.peer, port));
            }
        }
    }
    remote.sort_by_key(|addr| {
        hints
            .iter()
            .position(|h| h.peer == addr.ip())
            .unwrap_or(hints.len())
    });
}

fn lan(ip: IpAddr) -> bool {
    ip.is_loopback()
        || match ip {
            IpAddr::V4(v) => v.is_private() || v.is_link_local(),
            IpAddr::V6(v) => v.is_unique_local() || v.is_unicast_link_local(),
        }
}

impl Candidates {
    pub async fn gather(
        settings: TcpSettings,
        runtime: &TransportRuntime,
        conn: &Connection,
        attempt: Attempt<'_>,
    ) -> io::Result<Self> {
        let network = &runtime.network;
        let ipv6 = attempt.ipv6;
        let mut ips = network.ips();
        ips.retain(|ip| ipv6.is_none_or(|v6| ip.is_ipv6() == v6));
        let hints = UdpHint::current(runtime, conn, &ips);
        let mut local: Vec<_> = hints.iter().map(|h| h.local).collect();
        let nearby = hints.first().is_some_and(|hint| lan(hint.peer));
        // portmapper uses the system gateway. Keep network-specific
        // mappings and observed IPs on their original exit.
        let gateway_ip = if !nearby && settings.candidate.is_none() && ipv6 != Some(true) {
            tokio::task::spawn_blocking(|| HomeRouter::new().and_then(|router| router.my_ip))
                .await
                .map_err(io::Error::other)?
                .filter(|ip| ips.contains(ip))
        } else {
            None
        };
        let single_v4 = ips.iter().filter(|ip| ip.is_ipv4()).count() == 1;
        local.extend(gateway_ip);
        local.extend(ips);
        let mut sockets = Vec::new();
        attempt.stage(TcpStage::Bind);
        if let Some(bind) = settings.bind {
            if ipv6.is_some_and(|v6| bind.is_ipv6() != v6) {
                attempt.stage(TcpStage::Resolve);
                return Err(io::ErrorKind::AddrNotAvailable.into());
            }
            sockets.push(TcpPunch::bind(network, bind)?);
        } else {
            let mut bind_error = None;
            for ip in local {
                let addr = SocketAddr::new(ip, 0);
                if !is_unicast(addr) || sockets.iter().any(|s| s.local_addr().ip() == ip) {
                    continue;
                }
                match TcpPunch::bind(network, addr) {
                    Ok(socket) => sockets.push(socket),
                    Err(error) => bind_error = Some(error),
                }
                if sockets.len() == MAX_ADDRESSES {
                    break;
                }
            }
            if sockets.is_empty()
                && let Some(error) = bind_error
            {
                return Err(error);
            }
        }
        if sockets.is_empty() {
            attempt.stage(TcpStage::Resolve);
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "no usable local TCP interface",
            ));
        }
        let mut addresses: Vec<_> = settings
            .candidate
            .filter(|a| ipv6.is_none_or(|v6| a.is_ipv6() == v6))
            .into_iter()
            .collect();
        let mut mapping = None;
        let gateway_port = sockets
            .iter()
            .map(TcpPunch::local_addr)
            .find(|a| a.is_ipv4() && gateway_ip == Some(a.ip()))
            .map(|a| a.port());
        if let Some(port) = gateway_port {
            if network.allows_gateway_mapping()
                && !settings.disable_port_mapping
                && let Some((addr, client)) = map_port(port).await
            {
                addresses.push(addr);
                mapping = Some(client);
            }
            // An observed IP can also work with port-preserving NAT. Never copy a UDP port.
            for observed in runtime
                .endpoint
                .addr()
                .ip_addrs()
                .filter(|addr| single_v4 && addr.is_ipv4() && !lan(addr.ip()))
            {
                let addr = SocketAddr::new(observed.ip(), port);
                if !addresses.contains(&addr) {
                    addresses.push(addr);
                }
            }
        }
        for socket in &sockets {
            if !addresses.contains(&socket.local_addr()) {
                addresses.push(socket.local_addr());
            }
        }
        attempt.stage(TcpStage::Handshake);
        Ok(Self {
            sockets,
            addresses,
            hints,
            mapping,
            bind: settings.bind,
        })
    }

    pub fn take_addresses(&mut self) -> Vec<SocketAddr> {
        std::mem::take(&mut self.addresses)
    }

    // Prepare listeners and routes before the sync signal so the first poll
    // starts the dials without further interface lookups or socket creation.
    pub fn prepare(
        self,
        network: &Network,
        mut remote: Vec<SocketAddr>,
        attempt: Attempt<'_>,
    ) -> io::Result<Prepared> {
        remote.retain(|addr| {
            is_unicast(*addr)
                && addr.port() != 0
                && attempt.ipv6.is_none_or(|v6| addr.is_ipv6() == v6)
        });
        remote.truncate(MAX_ADDRESSES + 2);
        if remote.is_empty() {
            attempt.stage(TcpStage::Resolve);
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        prioritize(&self.hints, &mut remote);
        let targets = remote
            .into_iter()
            .filter_map(|addr| {
                let source = match self.bind {
                    Some(bind) if bind.is_ipv4() == addr.is_ipv4() => bind.ip(),
                    Some(_) => return None,
                    None => self
                        .hints
                        .iter()
                        .find(|h| {
                            h.peer == addr.ip()
                                && self.sockets.iter().any(|s| s.local_addr().ip() == h.local)
                        })
                        .map(|h| h.local)
                        .or_else(|| network.route_source(addr).ok())?,
                };
                Some((source, addr))
            })
            .collect::<Vec<_>>();
        let mut listeners = Vec::new();
        let sockets = stream::select_all(self.sockets.into_iter().map(|socket| {
            let ipv6 = socket.local_addr().is_ipv6();
            let (dials, streams) = socket.streams(network, &targets);
            listeners.push((ipv6, dials));
            streams
        }));
        Ok(Prepared {
            sockets: sockets.boxed(),
            listeners,
            mapping: self.mapping,
        })
    }
}

pub(super) struct Prepared {
    sockets: BoxStream<'static, Candidate>,
    listeners: Vec<(bool, usize)>,
    mapping: Option<Mapping>,
}

impl Prepared {
    pub async fn connect(
        self,
        nonce: [u8; 16],
        offerer: bool,
        attempt: Attempt<'_>,
    ) -> io::Result<(TcpStream, Option<Mapping>)> {
        // Several address pairs may succeed. The offerer acknowledges exactly
        // one stream. Each side proves it saw the same iroh control exchange.
        let proof = blake3::derive_key("locall TCP candidate selection v1", &nonce);
        let (hello, ack) = proof.split_at(16);
        for (ipv6, dials) in self.listeners {
            attempt.start_sockets(ipv6, dials, true);
        }
        let mut streams = self
            .sockets
            .map(|(ipv6, candidate)| async move {
                let mut socket = candidate
                    .inspect_err(|(stage, error)| {
                        tracing::debug!(?stage, %error, "TCP candidate failed");
                        attempt.socket_result(ipv6, *stage);
                    })
                    .ok()?;
                attempt.socket_result(ipv6, TcpStage::Connected);
                if !offerer {
                    socket.write_all(hello).await.ok()?;
                }
                let mut received = [0; 16];
                socket.read_exact(&mut received).await.ok()?;
                (received == if offerer { hello } else { ack }).then_some(socket)
            })
            .buffer_unordered(16);
        while let Some(result) = streams.next().await {
            let Some(mut socket) = result else { continue };
            if offerer {
                socket.write_all(ack).await?;
            }
            return Ok((socket, self.mapping));
        }
        Err(io::ErrorKind::NotConnected.into())
    }
}

async fn map_port(port: u16) -> Option<(SocketAddr, Mapping)> {
    let mapping = Mapping(portmapper::Client::new(portmapper::Config {
        protocol: portmapper::Protocol::Tcp,
        ..Default::default()
    }));
    let client = &mapping.0;
    let mut observed = client.watch_external_address();
    let address = timeout(Duration::from_millis(1800), async {
        let available = client.probe().await.ok()?.ok()?;
        if !available.upnp && !available.pcp && !available.nat_pmp {
            return None;
        }
        client.update_local_port(NonZeroU16::new(port)?);
        let mapped = *observed.wait_for(Option::is_some).await.ok()?;
        mapped
    })
    .await
    .ok()??;
    Some((address.into(), mapping))
}

#[test]
fn service_exit_prioritizes_tcp_addresses_and_preserves_advertised_mappings() {
    let observed = UdpHint {
        local: "192.168.1.2".parse().unwrap(),
        peer: "203.0.113.9".parse().unwrap(),
    };
    let private: SocketAddr = "10.1.1.5:4080".parse().unwrap();
    let mapped: SocketAddr = "203.0.113.9:64080".parse().unwrap();
    let mut remote = vec![private];
    prioritize(&[observed], &mut remote);
    assert_eq!(
        remote,
        [SocketAddr::new(observed.peer, private.port()), private]
    );
    let mut remote = vec![private, mapped];
    prioritize(&[observed], &mut remote);
    assert_eq!(remote, [mapped, private]);
}
