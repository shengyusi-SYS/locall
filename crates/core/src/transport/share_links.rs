//! Share links use the ordinary authenticated control connection. Only an
//! explicit claim registers a contact, then the normal directory drives entry creation.
use super::{CONNECT_WAIT, Hint, pairing};
use crate::{
    CoreError, EntryPort, Node, Result, ShareOffer, UseService, UsedService, decode_share_link,
    node::valid_device_name,
    protocol::{Envelope, Request, Response},
};
use iroh::endpoint::Connection;
use tokio::time::timeout;

impl Node {
    async fn share_request(
        &self,
        text: &str,
        claim: bool,
    ) -> Result<(Connection, Envelope<Response>)> {
        let link = decode_share_link(text)?;
        let peer = link.endpoint.id.to_string();
        if peer == self.device_id() {
            return Err(CoreError::invalid("Open this share link on another device"));
        }
        let runtime = self.transport().await?;
        let request = if claim {
            Request::ShareClaim {
                link_id: link.id,
                token: link.token,
                address: runtime.endpoint.addr(),
            }
        } else {
            Request::SharePreview {
                link_id: link.id,
                token: link.token,
            }
        };
        timeout(CONNECT_WAIT, async {
            let connection = runtime
                .connection_via(self, &peer, Some(Hint::Invitation(&link.endpoint)))
                .await?;
            let reply = runtime.request_on(self, &connection, request).await?;
            Ok((connection, reply))
        })
        .await
        .map_err(|_| CoreError::new("CONNECT_TIMEOUT", "Device request timed out"))?
    }

    pub async fn preview_share_link(&self, text: &str) -> Result<ShareOffer> {
        let (connection, reply) = self.share_request(text, false).await?;
        let Response::ShareOffer {
            mut service,
            already_authorized,
        } = reply.message
        else {
            return Err(CoreError::new(
                "VERSION_UNSUPPORTED",
                "Incompatible device protocol",
            ));
        };
        service.peer_id = connection.remote_id().to_string();
        Ok(ShareOffer {
            provider_name: valid_device_name(reply.node_name)?,
            service: *service,
            already_authorized,
        })
    }

    pub async fn claim_share_link(&self, text: &str, ports: Vec<EntryPort>) -> Result<UsedService> {
        let (connection, reply) = self.share_request(text, true).await?;
        let Response::ShareClaimed {
            service_id,
            address,
        } = reply.message
        else {
            return Err(CoreError::new(
                "VERSION_UNSUPPORTED",
                "Incompatible device protocol",
            ));
        };
        self.remember_provider(pairing::route(&connection, address, &reply.node_name)?)
            .await?;
        self.use_shared_service(UseService {
            peer_id: connection.remote_id().to_string(),
            service_id,
            endpoint_id: None,
            ports,
        })
        .await
    }
}
