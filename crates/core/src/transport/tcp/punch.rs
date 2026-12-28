use std::{
    io,
    net::{IpAddr, SocketAddr},
};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream, FuturesUnordered},
};
use tokio::net::TcpSocket;

use super::{Attempt, Origin, candidates::Candidate};
use crate::{TcpStage, network::Network};

/// Keep a listener alive while dialing from exactly its address and port.
pub(super) struct TcpPunch {
    socket: TcpSocket,
    local: SocketAddr,
}

impl TcpPunch {
    /// A manual source constrains punching only. An independent connection
    /// to a listener can still work without a same-port socket.
    pub(super) fn gather(
        network: &Network,
        local: impl IntoIterator<Item = IpAddr>,
        bind: Option<SocketAddr>,
        ipv6: Option<bool>,
    ) -> Result<Vec<Self>, TcpStage> {
        if let Some(addr) = bind {
            if ipv6.is_some_and(|v6| v6 != addr.is_ipv6()) {
                return Err(TcpStage::Resolve);
            }
            return Self::bind(network, addr)
                .map(|s| vec![s])
                .map_err(|_| TcpStage::Bind);
        }
        let mut sockets = Vec::new();
        let mut failure = TcpStage::Resolve;
        for ip in local {
            let addr = SocketAddr::new(ip, 0);
            if !crate::node::is_unicast(addr) {
                continue;
            }
            match Self::bind(network, addr) {
                Ok(socket) => sockets.push(socket),
                Err(_) => failure = TcpStage::Bind,
            }
            if sockets.len() == super::addresses::MAX_ADDRESSES {
                break;
            }
        }
        if sockets.is_empty() {
            Err(failure)
        } else {
            Ok(sockets)
        }
    }

    fn bind(network: &Network, source: SocketAddr) -> io::Result<Self> {
        let socket = network.tcp_socket(source)?;
        let local = socket.local_addr()?;
        Ok(Self { socket, local })
    }

    pub(super) fn local_addr(&self) -> SocketAddr {
        self.local
    }

    pub(super) fn streams<'a>(
        self,
        network: &Network,
        targets: impl Iterator<Item = (SocketAddr, bool)>,
        attempt: Attempt<'a>,
    ) -> BoxStream<'a, Candidate> {
        let local = self.local;
        let dials = FuturesUnordered::new();
        let mut in_scope = false;
        for (remote, reachable) in targets {
            in_scope |= reachable;
            let socket = network.tcp_socket(local);
            dials.push(async move {
                socket
                    .map_err(|e| (TcpStage::Bind, e))?
                    .connect(remote)
                    .await
                    .map_err(|e| (TcpStage::Dial, e))
            });
        }
        // RFC 6544 Appendix B: bind every outbound socket before listen().
        // The futures above only call connect() after both peers have synced.
        let listener = self.socket.listen(32);
        // The NAT may replace the source port. The authenticated control
        // exchange, rather than a comparison of ports, selects the winner.
        let incoming = stream::unfold(Some(listener), |listener| async move {
            let listener = match listener? {
                Ok(listener) => listener,
                Err(e) => return Some((Err((TcpStage::Accept, e)), None)),
            };
            match listener.accept().await {
                Ok((socket, _)) => Some((Ok(socket), Some(Ok(listener)))),
                Err(error) => Some((Err((TcpStage::Accept, error)), None)),
            }
        });
        // Bind before sync, but start the race clock on the first poll.
        stream::once(async move {
            attempt.start_sockets(local.is_ipv6(), dials.len(), in_scope);
            stream::select(dials, incoming)
        })
        .flatten()
        .filter_map(move |result| async move {
            let socket = result
                .inspect_err(|(stage, error)| {
                    attempt.socket_failed(local.is_ipv6(), *stage, error);
                })
                .ok()?;
            attempt.connected(Origin::Punch, local);
            Some((socket, Origin::Punch))
        })
        .boxed()
    }
}
