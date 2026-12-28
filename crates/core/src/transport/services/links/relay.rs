//! On-demand checks and background recovery use the same set of peer relays.
use super::{
    CONNECT_WAIT, Decision, Infrastructure, LinkMode, PathStrategy, Result, Session, TransportAddr,
    backoff, timeout,
};
use crate::CoreError;
use crate::transport::links::host;

pub(super) fn unavailable() -> CoreError {
    CoreError::new(
        "RELAY_LINK_UNAVAILABLE",
        "Cannot establish a relay connection",
    )
}

impl Decision {
    fn wants_any_relay(&self, mode: LinkMode) -> bool {
        !self.relay_open
            && (mode == LinkMode::Relay
                || (mode == LinkMode::Auto
                    && self.preference.manual_id().is_none()
                    && match self.preference.strategy {
                        PathStrategy::Relay => true,
                        PathStrategy::Tcp => self.tcp.is_empty(),
                        _ => false,
                    }))
    }

    pub(super) fn needs_relay(&self, mode: LinkMode) -> bool {
        self.wants_any_relay(mode) || self.missing_relay().is_some()
    }

    fn missing_relay(&self) -> Option<&str> {
        let pin = self.preference.pinned.as_ref()?;
        let name = pin.relay_host.as_deref()?;
        (self.preference.pinned_id.is_none()
            && !self.disconnected.iter().any(|url| host(url) == name))
        .then_some(name)
    }
}

impl Session {
    /// Opening a backup leaves the two home relay selections untouched. A
    /// missing pin can target one station even when another relay is healthy.
    async fn open_relay(&self, infrastructure: &Infrastructure, any: bool) -> Result<String> {
        let info = self
            .routing
            .endpoint
            .remote_info(self.connection.remote_id())
            .await
            .ok_or_else(unavailable)?;
        let mut relays = {
            let decision = self.routing.state.borrow();
            let pin = decision.missing_relay();
            // open_relay_path reuses an existing QUIC path. A slow relay must
            // not satisfy a request to validate a different station.
            let paths = self.connection.paths();
            info.into_addrs()
                .filter_map(|addr| {
                    let TransportAddr::Relay(url) = addr.into_addr() else {
                        return None;
                    };
                    let pinned = pin.is_some_and(|name| host(&url) == name);
                    let open = paths.iter().any(
                        |p| matches!(p.remote_addr(), TransportAddr::Relay(open) if open == &url),
                    );
                    ((any || pinned)
                        && !open
                        && !decision.disconnected.contains(&url)
                        && infrastructure.permits_relay(&url))
                    .then_some((!pinned, url))
                })
                .collect::<Vec<_>>()
        };
        relays.sort_by_key(|(fallback, _)| *fallback);
        // Leave time for the client to return the shared path ID to the server.
        let mut relays = relays.into_iter();
        let deadline = tokio::time::Instant::now() + CONNECT_WAIT * 3 / 4;
        while let Some((_, relay)) = relays.next() {
            let budget = deadline.saturating_duration_since(tokio::time::Instant::now());
            let wait = budget / (1 + relays.len() as u32);
            if let Ok(Ok(id)) = timeout(wait, self.connection.open_relay_path(relay)).await {
                return Ok(id.to_string());
            }
        }
        Err(unavailable())
    }

    pub(in crate::transport::services) async fn backup_relay(
        &self,
        infrastructure: &Infrastructure,
    ) -> Result<String> {
        self.open_relay(infrastructure, true).await
    }

    pub(super) async fn restore_relay(&self, infrastructure: &Infrastructure) {
        let mut state = self.routing.state.subscribe();
        while state
            .wait_for(|s| s.needs_relay(self.link.mode))
            .await
            .is_ok()
        {
            for delay in backoff() {
                let any = state.borrow().wants_any_relay(self.link.mode);
                tokio::select! {
                    _ = async {
                        let _ = self.open_relay(infrastructure, any).await;
                        tokio::time::sleep(delay).await;
                    } => {},
                    _ = state.changed() => break,
                }
            }
        }
    }
}
