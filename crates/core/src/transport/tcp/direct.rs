//! The fixed listener is shared with initial pairing. Only a socket claimed
//! by this negotiation may compete with simultaneous opens for the carrier.
use std::{collections::HashSet, io, net::SocketAddr};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream},
};
use iroh::EndpointId;

use super::{
    Attempt, Origin, TransportRuntime,
    addresses::{MAX_ADDRESSES, diverse},
    bootstrap::Ticket,
    candidates::Candidate,
    hints::DirectHint,
};
use crate::{Node, node::addresses::FixedAddress};

pub(super) struct Direct<'a> {
    runtime: &'a TransportRuntime,
    peer: EndpointId,
    ticket: Option<Ticket<'a>>,
    fixed: Vec<FixedAddress>,
    bound: Vec<SocketAddr>,
    ticket_id: [u8; 16],
}

impl<'a> Direct<'a> {
    pub(super) async fn prepare(
        runtime: &'a TransportRuntime,
        peer: EndpointId,
        node: &Node,
        nonce: [u8; 16],
        ipv6: Option<bool>,
    ) -> io::Result<Self> {
        // The listener sees a ticket on the wire. Keep the round nonce
        // used to prove the winner on the authenticated control stream.
        let ticket_id = blake3::derive_key("locall TCP listener ticket v1", &nonce);
        let ticket_id = ticket_id[..16].try_into().unwrap();
        let mut bound = runtime.tcp_listener_status().0;
        bound.retain(|a| ipv6.is_none_or(|v6| a.is_ipv6() == v6));
        let ticket = (!bound.is_empty())
            .then(|| runtime.tcp_listener.reserve(ticket_id))
            .transpose()?;
        let fixed = node.dial_addresses(peer).await.map_err(io::Error::other)?;
        Ok(Self {
            runtime,
            peer,
            ticket,
            fixed,
            bound,
            ticket_id,
        })
    }

    pub(super) fn listeners(&self, hints: &[DirectHint]) -> Vec<SocketAddr> {
        let mut addresses = self.runtime.network.tcp_addresses(&self.bound);
        addresses.sort_by_key(|addr| {
            hints
                .iter()
                .position(|h| h.local == addr.ip())
                .unwrap_or(hints.len())
        });
        diverse(addresses, |a| a.ip())
            .into_iter()
            .take(MAX_ADDRESSES)
            .collect()
    }

    fn advertised(&self, listeners: Vec<SocketAddr>, hints: &[DirectHint]) -> Vec<SocketAddr> {
        let valid: Vec<_> = listeners
            .into_iter()
            .filter(|a| a.port() != 0 && !a.ip().is_loopback())
            .filter_map(|addr| self.runtime.network.peer_socket(addr))
            .collect();
        // A private listener may sit behind a fixed port forward. Only a
        // verified direct path supplies an additional destination IP.
        let mut addresses = Vec::new();
        for hint in hints {
            if let Some(listener) = valid.iter().find(|a| a.is_ipv4() == hint.peer.is_ipv4()) {
                addresses.push(SocketAddr::new(hint.peer, listener.port()));
            }
        }
        addresses.extend(valid);
        diverse(addresses, |a| a.ip())
            .into_iter()
            .take(MAX_ADDRESSES)
            .collect()
    }

    pub(super) async fn streams(
        self,
        listeners: Vec<SocketAddr>,
        hints: Vec<DirectHint>,
        attempt: Attempt<'a>,
        punching: bool,
    ) -> Option<BoxStream<'a, Candidate>> {
        let advertised = self.advertised(listeners, &hints);
        let Self {
            runtime,
            peer,
            ticket,
            fixed,
            ticket_id,
            ..
        } = self;
        let listening = ticket.is_some();
        let incoming = stream::iter(ticket).filter_map(move |mut ticket| async move {
            let socket = (&mut ticket.socket).await.ok()?;
            let address = socket.local_addr().ok()?;
            let ipv6 = address.is_ipv6();
            if attempt.ipv6.is_some_and(|v6| v6 != ipv6) {
                return None;
            }
            attempt.start_sockets(ipv6, 0, false);
            attempt.connected(Origin::Listener, address);
            Some((socket, Origin::Listener))
        });
        let fixed = stream::iter(fixed)
            .map(move |item| async move { runtime.resolve_fixed(&item).await })
            .buffer_unordered(MAX_ADDRESSES)
            .flat_map(stream::iter)
            .map(|addr| (addr, Origin::Dial));
        let mut seen = HashSet::new();
        let advertised = stream::iter(advertised).map(|addr| (addr, Origin::Advertised));
        let destinations = stream::select(fixed, advertised)
            .filter(move |(addr, _)| {
                std::future::ready(
                    attempt.ipv6.is_none_or(|v6| addr.is_ipv6() == v6) && seen.insert(*addr),
                )
            })
            .peekable();
        // Only a pure outbound dial needs an address before sync. Peeking at
        // the actual stream keeps DNS off the critical path of every other route.
        let mut destinations = Box::pin(destinations);
        if !punching && !listening && destinations.as_mut().peek().await.is_none() {
            return None;
        }
        let dials = destinations
            .map(move |(addr, origin)| {
                let dial = runtime.tcp_hint(addr, Some(peer), attempt, origin, &hints);
                async move {
                    let (_, socket) = dial.await?;
                    let stream = TransportRuntime::claim_listener(socket, ticket_id)
                        .await
                        .ok()?;
                    Some((stream, origin))
                }
            })
            .buffer_unordered(MAX_ADDRESSES)
            .filter_map(std::future::ready);
        Some(stream::select(incoming, dials).boxed())
    }
}
