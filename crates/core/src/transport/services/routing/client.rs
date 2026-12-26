//! A backup path is opened by the QUIC client. Whoever requested it,
//! coordinate with the other endpoint before validating or probing that ID.
use super::{
    CONNECT_WAIT, ClientPath, ConnectionPath, CoreError, Node, Response, Result, ServiceRequest,
    Session, TransportRuntime, excluded, timeout, unavailable,
};
use iroh::endpoint::{PathId, Side};

impl ClientPath {
    fn kind(self) -> ConnectionPath {
        match self {
            Self::Relay => ConnectionPath::Relay,
            Self::Udp4 | Self::Udp6 | Self::UdpNew => ConnectionPath::Direct,
        }
    }

    fn matches(self, path: ConnectionPath, version: Option<u8>) -> bool {
        path == self.kind()
            && match self {
                Self::Udp4 => version == Some(4),
                Self::Udp6 => version == Some(6),
                Self::Relay | Self::UdpNew => true,
            }
    }
}

impl Session {
    // Validation can complete before either endpoint's path watcher publishes
    // the ID. The reply or first sticky probe may arrive in that gap.
    pub(super) async fn wait_for_client_path(&self, id: &str) {
        let mut paths = self.connection.paths_stream();
        let _ = timeout(
            CONNECT_WAIT / 4,
            paths.wait_any(|p| p.id().to_string() == id),
        )
        .await;
    }

    fn existing_path(&self, request: ClientPath, exclude: Option<PathId>) -> Option<String> {
        if matches!(request, ClientPath::UdpNew) {
            return None;
        }
        let exclude = exclude.map(|id| id.to_string());
        self.routes()
            .open_paths
            .into_iter()
            .filter(|p| {
                p.selectable
                    && exclude.as_ref() != Some(&p.id)
                    && request.matches(p.route.path, p.route.ip_version)
            })
            .max_by_key(|p| p.selected)
            .map(|p| p.id)
    }
}

impl TransportRuntime {
    pub(super) async fn client_path(
        &self,
        node: &Node,
        session: &Session,
        request: ClientPath,
        exclude: Option<PathId>,
    ) -> Result<String> {
        if !session.link.mode.allows(request.kind()) {
            return Err(excluded());
        }
        if let Some(id) = session.existing_path(request, exclude) {
            return Ok(id);
        }
        session.preserve_route(request.kind());
        let reply = session
            .exchange(node, ServiceRequest::OpenPath(request))
            .await?;
        let id = match (session.connection.side(), reply) {
            (Side::Client, Response::Ready) => self.open_client_path(session, request).await?,
            (Side::Server, Response::OpenedPath(id)) => id,
            _ => return Err(unavailable()),
        };
        session.wait_for_client_path(&id).await;
        let (_, target) = session
            .eligible(&id)
            .map_err(|_| CoreError::new("PATH_RETIRED", "Path closed before probing"))?;
        request
            .matches(target.path, target.ip_version)
            .then_some(id)
            .ok_or_else(unavailable)
    }

    pub(super) async fn accept_client_path(
        &self,
        session: &Session,
        request: ClientPath,
    ) -> Result<Response> {
        if !session.link.mode.allows(request.kind()) {
            return Err(excluded());
        }
        session.preserve_route(request.kind());
        match session.connection.side() {
            Side::Client => self
                .open_client_path(session, request)
                .await
                .map(Response::OpenedPath),
            Side::Server => Ok(Response::Ready),
        }
    }

    async fn open_client_path(&self, session: &Session, request: ClientPath) -> Result<String> {
        // A second QNT round would cancel validation of the port in flight.
        let _udp = if request.kind() == ConnectionPath::Direct {
            Some(
                timeout(CONNECT_WAIT / 8, session.udp_open.lock())
                    .await
                    .map_err(|_| crate::transport::link_check_busy())?,
            )
        } else {
            None
        };
        match request {
            ClientPath::Relay => session.backup_relay(&self.infrastructure).await,
            ClientPath::UdpNew => self.new_udp_port(session).await,
            ClientPath::Udp4 | ClientPath::Udp6 => {
                self.open_udp(session, matches!(request, ClientPath::Udp6))
                    .await
            }
        }
    }

    async fn open_udp(&self, session: &Session, ipv6: bool) -> Result<String> {
        use futures_util::{StreamExt, stream};
        let conn = &session.connection;
        let mut paths = conn.paths_stream();
        let family = if ipv6 { "IPv6" } else { "IPv4" };
        let round = conn.punch_udp();
        let mut candidates = std::collections::BTreeSet::new();
        if let Ok(addrs) = &round {
            for addr in addrs {
                let addr = std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port());
                if addr.is_ipv6() == ipv6
                    && let Some(addr) = self.network.peer_socket(addr)
                {
                    candidates.insert(addr);
                }
            }
        }
        if let Some(info) = self.endpoint.remote_info(conn.remote_id()).await {
            candidates.extend(info.into_addrs().filter_map(|info| match info.into_addr() {
                iroh::TransportAddr::Ip(addr) if addr.is_ipv6() == ipv6 => {
                    self.network.peer_socket(addr)
                }
                _ => None,
            }));
        }
        let failure = round.err();
        let detail = failure
            .as_ref()
            .map(|err| format!(": {err}"))
            .unwrap_or_default();
        if candidates.is_empty() {
            return Err(CoreError::new(
                "UDP_NO_CANDIDATE",
                format!("No {family} UDP candidate{detail}"),
            ));
        }
        // Native traversal coordinates both ends. Try known addresses directly
        // as well if that round doesn't establish the requested family.
        let direct = async {
            if failure.is_none() {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            let mut attempts = stream::iter(candidates)
                .map(|addr| conn.open_udp_path(addr))
                .buffer_unordered(4);
            let mut last = None;
            while let Some(result) = attempts.next().await {
                match result {
                    Ok(_) => return None,
                    Err(err) => last = Some(err),
                }
            }
            last
        };
        let wait = paths.wait_any(
            |p| matches!(p.remote_addr(), iroh::TransportAddr::Ip(addr) if addr.is_ipv6() == ipv6),
        );
        tokio::pin!(wait);
        let mut last = None;
        let ready = async {
            tokio::select! {
                path = &mut wait => path,
                error = direct => {last = error; wait.await}
            }
        };
        match timeout(CONNECT_WAIT * 3 / 4, ready).await {
            Ok(Some(path)) => Ok(path.id().to_string()),
            Ok(None) => Err(CoreError::new(
                "PATH_RETIRED",
                "Connection closed during UDP traversal",
            )),
            Err(_) => {
                let reason = last.map(|err| format!(": {err}")).unwrap_or_default();
                Err(CoreError::new(
                    "UDP_PROBE_TIMEOUT",
                    format!("{family} UDP validation timed out{detail}{reason}"),
                ))
            }
        }
    }
}
