//! Control exchanges on an authenticated device connection.
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::time::timeout;

use super::{
    CONNECT_WAIT, Hint, TransportRuntime, is_network_error, pairing, peer_error, send_control,
};
use crate::{
    CoreError, Node, Result,
    protocol::{self, Envelope, Request, Response},
};

pub(super) fn incompatible() -> CoreError {
    CoreError::new("VERSION_UNSUPPORTED", "Incompatible device protocol")
}

// Include discovery and dialing in the same deadline as the reply.
pub(super) async fn device_request<T>(operation: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(CONNECT_WAIT, operation)
        .await
        .map_err(|_| CoreError::new("CONNECT_TIMEOUT", "Device request timed out"))?
}

impl TransportRuntime {
    pub(super) async fn request_on(
        &self,
        node: &Node,
        connection: &Connection,
        request: Request,
    ) -> Result<Envelope<Response>> {
        let (mut send, mut recv) = connection.open_bi().await.map_err(peer_error)?;
        send_control(node, &mut send, request).await?;
        let response = protocol::read_reply(&mut recv).await.map_err(peer_error)?;
        let _ = send.finish();
        let peer_id = connection.remote_id().to_string();
        self.peers.get(&peer_id).await.responded().await;
        if let Response::Error(error) = response.message {
            return Err(error);
        }
        Ok(response)
    }

    pub(super) async fn request(
        &self,
        node: &Node,
        peer_id: &str,
        request: Request,
    ) -> Result<Response> {
        let peer = self.peers.get(peer_id).await;
        let result = device_request(async {
            let hint = match &request {
                Request::PairSync { pairing_id, .. } => Some(Hint::Pairing(pairing_id)),
                _ => None,
            };
            let connection = self.connection_via(node, peer_id, hint).await?;
            let response = self.request_on(node, &connection, request).await?;
            let _ = node.update_peer_name(peer_id, response.node_name).await;
            Ok(response.message)
        })
        .await;
        if let Err(error) = &result
            && is_network_error(error)
        {
            peer.failed(error).await;
        }
        result
    }

    pub(super) async fn handle_stream(
        &self,
        node: Node,
        connection: Connection,
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let request = timeout(
            CONNECT_WAIT,
            protocol::read_message::<_, Envelope<Request>>(&mut recv),
        )
        .await;
        let (request, prefix) = match request {
            Ok(Ok(value)) => value,
            _ => return,
        };
        let peer_id = connection.remote_id().to_string();
        let peer = self.peers.get(&peer_id).await;
        peer.responded().await;
        if let Request::TcpLink {
            targets,
            nonce,
            ipv6,
        } = request.message
        {
            self.answer_tcp(
                &node,
                &connection,
                &peer.tcp,
                (targets, nonce, ipv6),
                (send, recv, prefix),
            )
            .await;
            return;
        }
        let response = match self
            .handle_control(
                &node,
                &connection,
                &peer_id,
                &request.node_name,
                request.message,
            )
            .await
        {
            Ok(value) => value,
            Err(error) => Response::Error(error),
        };
        // PairSync may have just committed the first devices row.
        let _ = node.update_peer_name(&peer_id, request.node_name).await;
        if let Ok(settings) = node.settings().await {
            let _ = protocol::write_reply(
                &mut send,
                &Envelope {
                    node_name: settings.node_name,
                    message: response,
                },
            )
            .await;
        }
        let _ = send.finish();
    }

    async fn handle_control(
        &self,
        node: &Node,
        connection: &Connection,
        peer_id: &str,
        peer_name: &str,
        request: Request,
    ) -> Result<Response> {
        match request {
            Request::RequestInvite { tcp } => self.request_invite(node, connection, tcp).await,
            Request::PairBegin {
                invitation_id,
                token,
                address,
            } => {
                let route = pairing::route(connection, address, peer_name)?;
                self.claim(node, &invitation_id, &token, route).await
            }
            Request::PairSync {
                pairing_id,
                confirmed,
                committed,
            } => {
                let pairing = node
                    .receive_pairing_status(peer_id, &pairing_id, confirmed, committed)
                    .await?;
                Ok(Response::Pairing(pairing))
            }
            Request::ListServices => Ok(Response::Services(node.services_for_peer(peer_id).await?)),
            Request::SharePreview { link_id, token } => {
                let (service, already_authorized) =
                    node.preview_for_peer(peer_id, link_id, token).await?;
                Ok(Response::ShareOffer {
                    service: Box::new(service),
                    already_authorized,
                })
            }
            Request::ShareClaim {
                link_id,
                token,
                address,
            } => {
                let route = pairing::route(connection, address, peer_name)?;
                let service_id = node.grant_share_link(route, link_id, token).await?;
                Ok(Response::ShareClaimed {
                    service_id,
                    address: self.endpoint.addr(),
                })
            }
            Request::ClientScript { service_id, digest } => Ok(Response::ClientScript(
                node.share_client_script(peer_id, &service_id, &digest)
                    .await?,
            )),
            Request::DirectoryChanged => {
                self.peer_directory_changed(node, peer_id).await?;
                Ok(Response::Ready)
            }
            Request::TcpLink { .. } => unreachable!("TCP link has its own control exchange"),
        }
    }
}
