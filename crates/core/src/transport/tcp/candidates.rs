//! Gather fresh TCP sockets only when a peer actually needs a carrier.
use std::{
    io,
    net::{IpAddr, SocketAddr},
    num::NonZeroU16,
    time::Duration,
};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream, SelectAll},
};
use netwatch::interfaces::HomeRouter;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use super::{
    Attempt, Origin,
    addresses::{MAX_ADDRESSES, diverse, in_scope, lan, punch_sources},
    direct::Direct,
    hints::DirectHint,
    punch::TcpPunch,
};
use crate::{
    TcpSettings, TcpStage,
    network::Network,
    node::is_unicast,
    protocol::{TcpHints, TcpTargets},
};

pub(super) type Candidate = (TcpStream, Origin);

// The lease also owns cleanup if sync, dialing or peer confirmation is cancelled.
pub(super) struct Mapping(portmapper::Client);

impl Drop for Mapping {
    fn drop(&mut self) {
        self.0.deactivate();
    }
}

pub(super) struct Candidates<'a> {
    direct: Option<Direct<'a>>,
    sockets: Vec<TcpPunch>,
    bind_failed: bool,
    hints: Vec<DirectHint>,
    bind: Option<SocketAddr>,
    mapping: Option<Mapping>,
}

// Correlate an observed public peer IP only with the TCP socket on its
// verified exit. With a single private candidate there is no ambiguity.
fn prioritize(
    hints: &[DirectHint],
    remote: &mut Vec<SocketAddr>,
    exit: Option<SocketAddr>,
) -> bool {
    let mut private = remote
        .iter()
        .filter(|addr| addr.is_ipv4() && lan(addr.ip()) && !addr.ip().is_loopback());
    let port = match (private.next(), private.next()) {
        (Some(addr), None) => Some(addr.port()),
        _ => exit
            .filter(|addr| addr.is_ipv4() && lan(addr.ip()) && remote.contains(addr))
            .map(|a| a.port()),
    };
    let mut inferred = false;
    if let Some(port) = port {
        for hint in hints {
            if hint.peer.is_ipv4() && !lan(hint.peer) && !remote.iter().any(|a| a.ip() == hint.peer)
            {
                remote.push(SocketAddr::new(hint.peer, port));
                inferred = true;
            }
        }
    }
    remote.sort_by_key(|addr| {
        hints
            .iter()
            .position(|h| h.peer == addr.ip())
            .unwrap_or(hints.len())
    });
    inferred
}

impl<'a> Candidates<'a> {
    pub async fn gather(
        mut settings: TcpSettings,
        network: &Network,
        observed: impl Iterator<Item = IpAddr>,
        mut hints: Vec<DirectHint>,
        attempt: Attempt<'_>,
        direct: Option<Direct<'a>>,
    ) -> io::Result<(TcpTargets, Self)> {
        let ipv6 = attempt.ipv6;
        // A saved hint belongs to its original network. While using a
        // different mobile network, gather candidates on that network.
        if settings
            .bind
            .is_some_and(|addr| !network.accepts_source(addr.ip()))
        {
            settings.bind = None;
            settings.candidate = None;
        }
        let mut ips = network.ips();
        ips.retain(|ip| ipv6.is_none_or(|v6| ip.is_ipv6() == v6));
        hints.retain(|h| ips.contains(&h.local));
        let nearby = hints.first().is_some_and(|hint| hint.nearby);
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
        let local = diverse(
            hints.iter().map(|h| h.local).chain(gateway_ip).chain(ips),
            |ip| ip,
        );
        attempt.stage(TcpStage::Bind);
        let (sockets, bind_failed) = match TcpPunch::gather(network, local, settings.bind, ipv6) {
            Ok(sockets) => (sockets, false),
            Err(stage) if direct.is_some() => (Vec::new(), stage == TcpStage::Bind),
            Err(stage) => return Err(io::Error::other(stage.failure())),
        };
        let mut addresses: Vec<_> = settings
            .candidate
            .filter(|a| !sockets.is_empty() && ipv6.is_none_or(|v6| a.is_ipv6() == v6))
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
            for ip in observed.filter(|ip| single_v4 && ip.is_ipv4() && !lan(*ip)) {
                if gateway_ip != Some(ip) && !addresses.iter().any(|addr| addr.ip() == ip) {
                    addresses.push(SocketAddr::new(ip, port));
                    attempt.inferred_port();
                }
            }
        }
        for socket in &sockets {
            if !addresses.contains(&socket.local_addr()) {
                addresses.push(socket.local_addr());
            }
        }
        let targets = TcpTargets {
            candidates: addresses,
            hints: direct.as_ref().map(|direct| {
                let mut exits = sockets.iter().map(TcpPunch::local_addr).filter(|addr| {
                    addr.is_ipv4() && hints.iter().any(|h| h.local == addr.ip() && !lan(h.peer))
                });
                let exit_v4 = exits.next().filter(|_| exits.next().is_none());
                TcpHints {
                    listeners: direct.listeners(&hints),
                    exit_v4,
                    bind_failed,
                }
            }),
        };
        attempt.stage(TcpStage::Handshake);
        Ok((
            targets,
            Self {
                direct,
                sockets,
                bind_failed,
                hints,
                mapping,
                bind: settings.bind,
            },
        ))
    }

    // Prepare listeners and routes before the sync signal so the first poll
    // starts the dials without further interface lookups or socket creation.
    pub async fn prepare(
        mut self,
        network: &Network,
        targets: TcpTargets,
        attempt: Attempt<'a>,
    ) -> io::Result<Prepared<'a>> {
        let TcpTargets {
            candidates: mut remote,
            hints,
        } = targets;
        let offered = hints.unwrap_or_default();
        remote.retain(|addr| {
            is_unicast(*addr)
                && addr.port() != 0
                && attempt.ipv6.is_none_or(|v6| addr.is_ipv6() == v6)
        });
        if prioritize(&self.hints, &mut remote, offered.exit_v4) {
            attempt.inferred_port();
        }
        remote = diverse(remote, |a| a.ip());
        remote.truncate(MAX_ADDRESSES + 2);
        // Keep reverse opens even if local routing cannot select a source.
        // Without a peer socket of this family no punch can succeed either way.
        self.sockets.retain(|s| {
            remote
                .iter()
                .any(|r| r.is_ipv6() == s.local_addr().is_ipv6())
        });
        let mut targets = Vec::new();
        for addr in remote {
            let mut local = match self.bind {
                Some(bind) if bind.is_ipv4() == addr.is_ipv4() => vec![bind.ip()],
                Some(_) => continue,
                None => punch_sources(network, &self.hints, addr),
            };
            local.retain(|ip| self.sockets.iter().any(|s| s.local_addr().ip() == *ip));
            if !local.is_empty() {
                attempt.target(addr);
                targets.push((local, addr, in_scope(network, &self.hints, addr)));
            }
        }
        let mut sockets = stream::select_all(self.sockets.into_iter().map(|socket| {
            let local = socket.local_addr().ip();
            let remotes = targets
                .iter()
                .filter(|(sources, ..)| sources.contains(&local))
                .map(|&(_, addr, reachable)| (addr, reachable));
            socket.streams(network, remotes, attempt)
        }));
        if let Some(direct) = self.direct
            && let Some(stream) = direct
                .streams(offered.listeners, self.hints, attempt, !sockets.is_empty())
                .await
        {
            sockets.push(stream);
        }
        if sockets.is_empty() {
            let stage = if offered.bind_failed || self.bind_failed {
                TcpStage::Bind
            } else {
                TcpStage::Resolve
            };
            return Err(io::Error::other(stage.failure()));
        }
        Ok(Prepared {
            sockets,
            mapping: self.mapping,
        })
    }
}

pub(super) struct Prepared<'a> {
    sockets: SelectAll<BoxStream<'a, Candidate>>,
    mapping: Option<Mapping>,
}

impl Prepared<'_> {
    pub async fn connect(
        self,
        nonce: [u8; 16],
        offerer: bool,
    ) -> io::Result<(TcpStream, Origin, Option<Mapping>)> {
        // Several address pairs may succeed. The offerer acknowledges exactly
        // one stream. Each side proves it saw the same iroh control exchange.
        let proof = blake3::derive_key("locall TCP candidate selection v1", &nonce);
        let (hello, ack) = proof.split_at(16);
        let mut streams = self
            .sockets
            .map(|(mut socket, origin)| async move {
                if !offerer {
                    socket.write_all(hello).await.ok()?;
                }
                let mut received = [0; 16];
                socket.read_exact(&mut received).await.ok()?;
                (received == if offerer { hello } else { ack }).then_some((socket, origin))
            })
            .buffer_unordered(16);
        while let Some(result) = streams.next().await {
            let Some((mut socket, origin)) = result else {
                continue;
            };
            if offerer {
                socket.write_all(ack).await?;
            }
            let mapping = if origin == Origin::Punch {
                self.mapping
            } else {
                None
            };
            return Ok((socket, origin, mapping));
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
        *observed.wait_for(Option::is_some).await.ok()?
    })
    .await
    .ok()??;
    Some((address.into(), mapping))
}

#[test]
fn service_exit_prioritizes_tcp_addresses_and_preserves_advertised_mappings() {
    let observed = DirectHint {
        local: "192.168.1.2".parse().unwrap(),
        peer: "203.0.113.9".parse().unwrap(),
        nearby: false,
        from_socket: true,
    };
    let private: SocketAddr = "10.1.1.5:4080".parse().unwrap();
    let mapped: SocketAddr = "203.0.113.9:64080".parse().unwrap();
    let mut remote = vec![private];
    prioritize(&[observed], &mut remote, None);
    assert_eq!(
        remote,
        [SocketAddr::new(observed.peer, private.port()), private]
    );
    let second: SocketAddr = "100.80.1.6:4081".parse().unwrap();
    let mut remote = vec![private, second];
    assert!(!prioritize(&[observed], &mut remote, None));
    assert!(prioritize(&[observed], &mut remote, Some(second)));
    assert_eq!(remote[0], SocketAddr::new(observed.peer, second.port()));
    let mut remote = vec![private, second, mapped];
    assert!(!prioritize(&[observed], &mut remote, Some(second)));
    assert_eq!(remote, [mapped, private, second]);
}
