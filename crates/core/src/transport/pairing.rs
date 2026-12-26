//! Click-to-pair and TCP bootstrap exchange a conventional invitation inside
//! the authenticated connection. Verification and trust still belong to Node.

use std::{collections::BTreeMap, time::Duration};

use iroh::{EndpointAddr, EndpointId, TransportAddr, endpoint::Connection};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, sleep, timeout},
};

use super::{CONNECT_WAIT, Hint, TransportRuntime};
use crate::{
    CoreError, CreatedInvitation, InvitationPayload, Node, Pairing, PairingState, PairingWindow,
    Result,
    model::now_ms,
    node::{PairingRoute, decode_invitation, valid_device_name},
    protocol::{Request, Response},
};

#[derive(Default, Clone)]
pub(super) enum View {
    #[default]
    Closed,
    Open(i64),
    Claimed(EndpointId, String),
}

impl View {
    pub(super) fn open(&self) -> bool {
        matches!(self, Self::Open(expires) if *expires > now_ms())
    }

    fn session(&self, peer: EndpointId) -> Option<String> {
        match self {
            Self::Claimed(id, session) if *id == peer => Some(session.clone()),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Window {
    // Issue/claim and close are serialized locally, never across network I/O.
    issued: Mutex<BTreeMap<EndpointId, (Instant, CreatedInvitation)>>,
    pub(super) view: watch::Sender<View>,
}

impl Window {
    async fn current(&self, node: &Node) -> Result<View> {
        let view = self.view.borrow().clone();
        if let View::Claimed(peer, id) = &view
            && matches!(
                node.pairing(id).await?.state,
                PairingState::Cancelled | PairingState::Expired
            )
        {
            let mut issued = self.issued.lock().await;
            if self.view.borrow().session(*peer).as_ref() == Some(id) {
                issued.clear();
                self.view.send_replace(View::Closed);
            }
            return Ok(self.view.borrow().clone());
        }
        Ok(view)
    }
}

fn unavailable() -> CoreError {
    CoreError::new(
        "PEER_UNAVAILABLE",
        "Open pairing on the other device and try again",
    )
}

fn incompatible() -> CoreError {
    CoreError::new("VERSION_UNSUPPORTED", "Incompatible device protocol")
}

pub(super) fn route(
    connection: &Connection,
    address: EndpointAddr,
    name: &str,
) -> Result<PairingRoute> {
    if address.id != connection.remote_id() {
        return Err(CoreError::invalid(
            "Connection data does not match the device identity",
        ));
    }
    let direct = connection
        .paths()
        .iter()
        .find_map(|p| match p.remote_addr() {
            TransportAddr::Ip(ip) if p.is_selected() => Some(*ip),
            _ => None,
        });
    Ok(PairingRoute {
        address,
        direct,
        fixed: None,
        peer_name: valid_device_name(name.to_owned())?,
    })
}

impl Node {
    pub async fn pairing_window(&self) -> Result<PairingWindow> {
        let runtime = self.transport().await?;
        let (expires_at, pairing_id) = match runtime.window.current(self).await? {
            View::Open(expiry) if expiry > now_ms() => (Some(expiry), None),
            View::Claimed(_, pairing) => (None, Some(pairing)),
            _ => (None, None),
        };
        let mut nearby = runtime.discovery.nearby();
        if !nearby.is_empty() {
            let devices = self.devices().await?;
            nearby.retain(|candidate| {
                !devices
                    .iter()
                    .any(|d| !d.guest && d.peer_id == candidate.peer_id)
            });
        }
        Ok(PairingWindow {
            expires_at,
            pairing_id,
            nearby,
            lan: runtime.discovery.status(),
        })
    }

    pub async fn open_pairing_window(&self) -> Result<PairingWindow> {
        let runtime = self.transport().await?;
        let window = runtime.window.clone();
        let mut issued = window.issued.lock().await;
        if !window.view.borrow().open() {
            issued.clear();
            window.view.send_replace(View::Open(now_ms() + 600_000));
            let mut change = window.view.subscribe();
            let active = window.clone();
            runtime.spawn(async move {
                tokio::select! {
                    _ = change.changed() => {},
                    _ = sleep(Duration::from_secs(600)) => {
                        let mut issued = active.issued.lock().await;
                        if !change.has_changed().unwrap_or(true) {
                            issued.clear();
                            active.view.send_replace(View::Closed);
                        }
                    }
                }
            });
        }
        drop(issued);
        self.pairing_window().await
    }

    pub async fn close_pairing_window(&self) -> Result<PairingWindow> {
        let runtime = self.transport().await?;
        {
            let mut issued = runtime.window.issued.lock().await;
            issued.clear();
            runtime.window.view.send_replace(View::Closed);
        }
        self.pairing_window().await
    }

    pub async fn begin_pairing(&self, text: &str) -> Result<Pairing> {
        let payload = decode_invitation(text)?;
        let peer = payload.endpoint.id.to_string();
        if peer == self.device_id() {
            return Err(CoreError::invalid("Use an invitation from another device"));
        }
        let runtime = self.transport().await?;
        timeout(CONNECT_WAIT, async {
            let connection = runtime
                .connection_via(self, &peer, Some(Hint::Invitation(&payload.endpoint)))
                .await?;
            runtime.redeem(self, &connection, payload).await
        })
        .await
        .map_err(|_| CoreError::new("CONNECT_TIMEOUT", "Device request timed out"))?
    }

    pub async fn pair_nearby(&self, peer: &str) -> Result<Pairing> {
        let id: EndpointId = peer
            .parse()
            .map_err(|_| CoreError::invalid("Invalid device identity"))?;
        let runtime = self.transport().await?;
        runtime.discovery.require_available()?;
        let existing = runtime.window.current(self).await?.session(id);
        if let Some(session) = existing {
            return self.pairing(&session).await;
        }
        if !runtime.discovery.pairable(id) {
            return Err(unavailable());
        }
        let result = timeout(CONNECT_WAIT, async {
            let connection = runtime.connection(self, &id.to_string()).await?;
            // A relay can finish the handshake before a discovered LAN path opens.
            connection
                .paths_stream()
                .wait_any(|p| runtime.on_lan(p))
                .await
                .ok_or_else(unavailable)?;
            runtime.pair_connected(self, &connection, false).await
        })
        .await
        .unwrap_or_else(|_| Err(unavailable()));
        if result.as_ref().is_err_and(super::is_network_error) {
            return Err(unavailable());
        }
        result
    }

    pub async fn pair_by_address(&self, address: &str) -> Result<Pairing> {
        let runtime = self.transport().await?;
        let (connection, address) = runtime.tcp_pair_connection(self, address).await?;
        let peer = connection.remote_id().to_string();
        let pairing = if let Some(id) = self.pairing_id(&peer).await? {
            self.pairing(&id).await?
        } else {
            runtime.pair_connected(self, &connection, true).await?
        };
        self.remember_pairing_address(&pairing.id, address).await?;
        Ok(pairing)
    }
}

impl TransportRuntime {
    fn on_lan(&self, path: &iroh::endpoint::Path<'_>) -> bool {
        matches!(path.remote_addr(), TransportAddr::Ip(ip) if self.network.lan_candidate(*ip).is_some())
    }

    async fn pair_connected(
        &self,
        node: &Node,
        connection: &Connection,
        tcp: bool,
    ) -> Result<Pairing> {
        let id = connection.remote_id();
        let peer = self.peers.get(&id.to_string()).await;
        let _operation = peer.pairing.lock().await;
        let existing = self.window.current(node).await?.session(id);
        if let Some(session) = existing {
            return node.pairing(&session).await;
        }
        let mut view = self.window.view.subscribe();
        let incoming = {
            let mut issued = self.window.issued.lock().await;
            // A lost RequestInvite reply must not block the reverse direction
            // for the remainder of the ten-minute window.
            if issued
                .get(&id)
                .is_some_and(|(sent, _)| sent.elapsed() >= CONNECT_WAIT)
            {
                issued.remove(&id);
            }
            issued.contains_key(&id)
        };
        timeout(CONNECT_WAIT, async {
            if !incoming {
                let reply = match self
                    .request_on(node, connection, Request::RequestInvite { tcp })
                    .await
                {
                    Err(error) if error.code == "PAIRING_ENDED" => {
                        // A transport timeout is not evidence that the window closed.
                        if !tcp {
                            self.discovery.hide(id);
                        }
                        return Err(unavailable());
                    }
                    result => result?,
                };
                match reply.message {
                    Response::Invitation(text) => {
                        if view.has_changed().unwrap_or(true) {
                            return Err(unavailable());
                        }
                        let invitation = decode_invitation(&text)?;
                        if invitation.endpoint.id != id {
                            return Err(CoreError::invalid("Invitation belongs to another device"));
                        }
                        let pairing = self.redeem(node, connection, invitation).await?;
                        let mut issued = self.window.issued.lock().await;
                        // A newer window may already be open on another management client.
                        if !view.has_changed().unwrap_or(true) {
                            issued.clear();
                            self.window
                                .view
                                .send_replace(View::Claimed(id, pairing.id.clone()));
                        }
                        return Ok(pairing);
                    }
                    // The other device is already requesting our invitation.
                    Response::Ready => {}
                    _ => return Err(incompatible()),
                }
            }
            let session = view
                .wait_for(|v| !v.open())
                .await
                .map_err(|_| unavailable())?
                .session(id)
                .ok_or_else(unavailable)?;
            node.pairing(&session).await
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub(super) async fn request_invite(
        &self,
        node: &Node,
        connection: &Connection,
        tcp: bool,
    ) -> Result<Response> {
        let id = connection.remote_id();
        if tcp {
            if !self.accepts_tcp_pairing(connection) {
                return Err(unavailable());
            }
        } else if !self.discovery.available() || !connection.paths().iter().any(|p| self.on_lan(&p))
        {
            return Err(unavailable());
        }
        let peer = self.peers.get(&id.to_string()).await;
        self.window.current(node).await?;
        let mut issued = self.window.issued.lock().await;
        if let Some((sent, invitation)) = issued.get_mut(&id)
            && (self.window.view.borrow().open() || self.window.view.borrow().session(id).is_some())
        {
            *sent = Instant::now();
            return Ok(Response::Invitation(invitation.text.clone()));
        }
        if !self.window.view.borrow().open() {
            return Err(CoreError::new(
                "PAIRING_ENDED",
                "The pairing window is closed",
            ));
        }
        if self.endpoint.id() < id && peer.pairing.try_lock().is_err() {
            return Ok(Response::Ready);
        }
        if node.pairing_id(&id.to_string()).await?.is_some() {
            return Err(CoreError::invalid("This device is already paired"));
        }
        let invitation = node
            .issue_invitation(
                self.clone(),
                EndpointAddr::new(self.endpoint.id()),
                Some(id.to_string()),
            )
            .await?;
        let reply = Response::Invitation(invitation.text.clone());
        issued.insert(id, (Instant::now(), invitation));
        Ok(reply)
    }

    pub(super) async fn claim(
        &self,
        node: &Node,
        invitation: &str,
        token: &str,
        route: PairingRoute,
    ) -> Result<Response> {
        let id = route.address.id;
        let mut issued = self.window.issued.lock().await;
        let permit = self.window.view.borrow().open()
            && issued.get(&id).is_some_and(|(_, i)| i.id == invitation);
        let pairing = node
            .claim_via(&id.to_string(), invitation, token, Some(route), permit)
            .await?;
        if permit {
            issued.retain(|peer, _| *peer == id);
            self.window
                .view
                .send_replace(View::Claimed(id, pairing.id.clone()));
        }
        Ok(Response::Claimed {
            pairing,
            address: self.endpoint.addr(),
        })
    }

    async fn redeem(
        &self,
        node: &Node,
        connection: &Connection,
        invitation: InvitationPayload,
    ) -> Result<Pairing> {
        let reply = self
            .request_on(
                node,
                connection,
                Request::PairBegin {
                    invitation_id: invitation.id.clone(),
                    token: invitation.token.clone(),
                    address: self.endpoint.addr(),
                },
            )
            .await?;
        let Response::Claimed { pairing, address } = reply.message else {
            return Err(incompatible());
        };
        let mut route = route(connection, address, &reply.node_name)?;
        route.address.addrs.extend(
            invitation
                .endpoint
                .ip_addrs()
                .copied()
                .map(TransportAddr::Ip),
        );
        node.import_via(&invitation, &pairing, Some(route)).await
    }
}
