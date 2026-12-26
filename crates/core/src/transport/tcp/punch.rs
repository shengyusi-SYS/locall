use std::{
    io,
    net::{IpAddr, SocketAddr},
};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream, FuturesUnordered},
};
use tokio::net::{TcpListener, TcpStream};

use crate::{TcpStage, network::Network};

pub(super) type Candidate = (bool, Result<TcpStream, (TcpStage, io::Error)>);

/// Keep a listener alive while dialing from exactly its address and port.
pub(super) struct TcpPunch {
    listener: TcpListener,
    local: SocketAddr,
}

impl TcpPunch {
    pub(super) fn bind(network: &Network, source: SocketAddr) -> io::Result<Self> {
        let listener = network.tcp_socket(source)?.listen(32)?;
        let local = listener.local_addr()?;
        Ok(Self { listener, local })
    }

    pub(super) fn local_addr(&self) -> SocketAddr {
        self.local
    }

    pub(super) fn streams(
        self,
        network: &Network,
        remotes: &[(IpAddr, SocketAddr)],
    ) -> (usize, BoxStream<'static, Candidate>) {
        let local = self.local;
        let dials = FuturesUnordered::new();
        for &(source, remote) in remotes {
            if source == local.ip() {
                let socket = network.tcp_socket(local);
                dials.push(async move {
                    socket
                        .map_err(|e| (TcpStage::Bind, e))?
                        .connect(remote)
                        .await
                        .map_err(|e| (TcpStage::Dial, e))
                });
            }
        }
        // The NAT may replace the source port. The authenticated control
        // exchange, rather than a comparison of ports, selects the winner.
        let incoming = stream::unfold(Some(self.listener), |listener| async move {
            let listener = listener?;
            match listener.accept().await {
                Ok((socket, _)) => Some((Ok(socket), Some(listener))),
                Err(error) => Some((Err((TcpStage::Accept, error)), None)),
            }
        });
        let count = dials.len();
        let streams = stream::select(dials, incoming)
            .map(move |result| (local.is_ipv6(), result))
            .boxed();
        (count, streams)
    }
}
