//! Fixed addresses are additional candidates. All routes race within the
//! same dial deadline, and a failed candidate never replaces the peer ID.
use std::{net::SocketAddr, time::Duration};

use futures_util::{
    FutureExt, Stream, StreamExt,
    stream::{self, FuturesUnordered},
};
use iroh::{EndpointAddr, EndpointId, TransportAddr, endpoint::Connection};
use tokio::time::timeout;

use super::{
    Attempt, CONNECT_WAIT, Origin, TcpPeer,
    addresses::{MAX_ADDRESSES, fixed_candidates},
    hints::DirectHint,
};
use crate::{
    CoreError, FixedAddressCheck, FixedAddressState, Node, Result, node::addresses::FixedAddress,
    protocol, transport::TransportRuntime,
};

fn unavailable() -> CoreError {
    CoreError::new("PEER_UNAVAILABLE", "Device temporarily unavailable")
}

fn timed_out() -> CoreError {
    CoreError::new("CONNECT_TIMEOUT", "Device connection timed out")
}

async fn first(
    mut candidates: impl Stream<Item = Result<Connection>> + Unpin,
) -> Result<Connection> {
    while let Some(result) = candidates.next().await {
        if result.is_ok() {
            return result;
        }
    }
    Err(unavailable())
}

impl TransportRuntime {
    pub(crate) async fn addresses_changed(&self, id: &str) {
        let peer = self.peers.get(id).await;
        peer.tcp.invalidate();
        let peers = self.peers.clone();
        self.spawn(async move {
            peer.invalidate_directory().await;
            peers.wake.notify_one();
        });
    }

    pub(super) async fn resolve_fixed(&self, address: &FixedAddress) -> Vec<SocketAddr> {
        let addresses = self
            .network
            .resolve(&address.host, address.port)
            .await
            .unwrap_or_default();
        fixed_candidates(&self.network, addresses)
    }

    async fn fixed_hints(&self, id: EndpointId) -> Vec<DirectHint> {
        let control = self.peers.get(&id.to_string()).await.connection().await;
        DirectHint::current(self, id, control.as_ref())
    }

    pub(in crate::transport) async fn tcp_pair_connection(
        &self,
        node: &Node,
        input: &str,
    ) -> Result<(Connection, String)> {
        let address = FixedAddress::parse(input)?;
        let connection = timeout(
            CONNECT_WAIT,
            self.open_tcp_addresses(
                node,
                None,
                vec![self.resolve_fixed(&address)],
                Attempt::default(),
            ),
        )
        .await
        .map_err(|_| timed_out())?
        .map_err(|_| {
            CoreError::new(
                "PEER_UNAVAILABLE",
                "Check the address and the other device's fixed direct port",
            )
        })?;
        Ok((connection, address.address))
    }

    async fn open_tcp_addresses(
        &self,
        node: &Node,
        expected: Option<EndpointId>,
        lookups: Vec<impl Future<Output = Vec<SocketAddr>>>,
        attempt: Attempt<'_>,
    ) -> Result<Connection> {
        let hints = match expected {
            Some(id) => self.fixed_hints(id).await,
            None => Vec::new(),
        };
        let sockets = stream::iter(lookups)
            .buffer_unordered(MAX_ADDRESSES)
            .flat_map(stream::iter)
            .filter(|addr| std::future::ready(attempt.ipv6.is_none_or(|v6| addr.is_ipv6() == v6)));
        first(
            sockets
                .map(|addr| {
                    let dial = self.tcp_hint(addr, expected, attempt, Origin::Dial, &hints);
                    async move {
                        let (id, socket) = dial.await.ok_or_else(unavailable)?;
                        self.bootstrap_control(node, id, socket).await
                    }
                })
                .buffer_unordered(MAX_ADDRESSES),
        )
        .await
    }

    async fn connect_iroh(&self, target: EndpointAddr, alpn: &[u8]) -> Result<Connection> {
        self.endpoint
            .connect(target, alpn)
            .await
            .map_err(|_| unavailable())
    }

    async fn connect_fixed_tcp(
        &self,
        node: &Node,
        id: EndpointId,
        peer: &TcpPeer,
        lookups: Vec<impl Future<Output = Vec<SocketAddr>>>,
        alpn: &[u8],
        attempt: Attempt<'_>,
    ) -> Result<Connection> {
        let setup = peer.bootstrap.lock().await;
        if !peer.active() {
            let control = self
                .open_tcp_addresses(node, Some(id), lookups, attempt)
                .await?;
            if alpn == protocol::ALPN {
                return Ok(control);
            }
        }
        let route = peer.latest(attempt.ipv6).ok_or_else(unavailable)?;
        drop(setup);
        let address =
            EndpointAddr::new(id).with_addrs([TransportAddr::Custom(route.path.remote.clone())]);
        self.connect_iroh(address, alpn).await
    }

    pub(in crate::transport) async fn dial_with_fixed(
        &self,
        node: &Node,
        address: EndpointAddr,
        alpn: &[u8],
        pairing_address: Option<&str>,
    ) -> Result<Connection> {
        let peer = self.peers.get(&address.id.to_string()).await;
        let mut changed = peer.tcp.changed.subscribe();
        timeout(CONNECT_WAIT, async {
            loop {
                tokio::select! {
                    _ = changed.changed() => continue,
                    result = self.race_addresses(node, &peer.tcp, address.clone(), alpn, pairing_address) => return result,
                }
            }
        }).await.map_err(|_| timed_out())?
    }

    async fn race_addresses(
        &self,
        node: &Node,
        peer: &TcpPeer,
        mut address: EndpointAddr,
        alpn: &[u8],
        pairing_address: Option<&str>,
    ) -> Result<Connection> {
        let id = address.id;
        let mut fixed = node.dial_addresses(id).await?;
        if let Some(hint) = pairing_address {
            fixed.push(FixedAddress::parse(hint)?);
        }
        let mut tcp = Vec::new();
        let candidates = FuturesUnordered::new();
        for item in &fixed {
            // Both transports use the same DNS answer for this dial.
            let lookup = self.resolve_fixed(item).shared();
            tcp.push(lookup.clone());
            if let Ok(ip) = item.host.parse() {
                if let Some(addr) = self.network.peer_socket(SocketAddr::new(ip, item.port)) {
                    address.addrs.insert(TransportAddr::Ip(addr));
                }
            } else {
                candidates.push(
                    async move {
                        let sockets = lookup.await;
                        if sockets.is_empty() {
                            return Err(unavailable());
                        }
                        let target = EndpointAddr::new(id)
                            .with_addrs(sockets.into_iter().map(TransportAddr::Ip));
                        self.connect_iroh(target, alpn).await
                    }
                    .boxed(),
                );
            }
        }
        if let Some(route) = peer.latest(None) {
            address
                .addrs
                .insert(TransportAddr::Custom(route.path.remote.clone()));
        } else if !tcp.is_empty() {
            candidates.push(
                async {
                    let progress = tokio::sync::watch::Sender::default();
                    let attempt = Attempt::fixed(&progress);
                    let result = self
                        .connect_fixed_tcp(node, id, peer, tcp, alpn, attempt)
                        .await;
                    if let Some(race) = progress.send_replace(None) {
                        peer.finish_fixed_race(race);
                    }
                    result
                }
                .boxed(),
            );
        }
        if !address.addrs.is_empty()
            || self.infrastructure.has_discovery()
            || self.discovery.available()
            || candidates.is_empty()
        {
            candidates.push(self.connect_iroh(address, alpn).boxed());
        }
        first(candidates).await
    }

    async fn probe_fixed(
        &self,
        id: EndpointId,
        resolved: &[SocketAddr],
        hints: &[DirectHint],
    ) -> FixedAddressState {
        if resolved.is_empty() {
            return FixedAddressState::Unresolved;
        }
        let mut state = FixedAddressState::Unreachable;
        let mut probes = stream::iter(resolved.iter().copied())
            .map(|addr| self.tcp_hints(addr, Attempt::default(), Origin::Dial, hints))
            .flatten_unordered(MAX_ADDRESSES);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while let Ok(Some((hint, _))) = tokio::time::timeout_at(deadline, probes.next()).await {
            if hint == id {
                return FixedAddressState::Reachable;
            }
            state = FixedAddressState::IdentityMismatch;
        }
        state
    }

    pub(in crate::transport) async fn check_fixed(
        &self,
        node: &Node,
        id: EndpointId,
    ) -> Result<Vec<FixedAddressCheck>> {
        let addresses = node.dial_addresses(id).await?;
        if addresses.is_empty() {
            return Ok(Vec::new());
        }
        let hints = self.fixed_hints(id).await;
        let hints = hints.as_slice();
        Ok(stream::iter(addresses)
            .map(|item| async move {
                let resolved = timeout(Duration::from_secs(3), self.resolve_fixed(&item))
                    .await
                    .unwrap_or_default();
                let state = self.probe_fixed(id, &resolved, hints).await;
                FixedAddressCheck {
                    address: item.address,
                    resolved,
                    state,
                }
            })
            .buffered(MAX_ADDRESSES)
            .collect()
            .await)
    }

    pub(in crate::transport) async fn verified_fixed(
        &self,
        id: EndpointId,
        checks: &mut [FixedAddressCheck],
    ) {
        let peer = self.peers.get(&id.to_string()).await;
        let control = peer.connection().await;
        let tcp = peer.tcp.routes.borrow();
        for check in checks {
            let verified = tcp.iter().any(|route| check.resolved.contains(&route.path.peer_addr))
                || control.as_ref().is_some_and(|conn| conn.paths().iter().any(|p|
                    matches!(p.remote_addr(), TransportAddr::Ip(addr) if check.resolved.contains(addr))));
            if verified && check.state != FixedAddressState::IdentityMismatch {
                check.state = FixedAddressState::Verified;
            }
        }
    }
}
