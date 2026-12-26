use std::{io, net::SocketAddr};

use bytes::BytesMut;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::codec::{FramedRead, FramedWrite, LengthDelimitedCodec};

use crate::{
    ConnectionPath, CoreError, MeasurementMode, Pairing, PathPreference, PathStrategy,
    RemoteService, SendProfile, ServiceLink,
};

pub const ALPN: &[u8] = b"locall/8";
pub(crate) const SERVICE_ALPN: &[u8] = b"locall/service/2";
pub const MAX_CONTROL_FRAME: usize = 16 * 1024;

/// A control exchange refreshes the authenticated node's display name without
/// another handshake or a separate profile synchronization protocol.
#[derive(Serialize, Deserialize)]
pub(crate) struct Envelope<T> {
    pub node_name: String,
    pub message: T,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Request {
    RequestInvite {
        tcp: bool,
    },
    PairBegin {
        invitation_id: String,
        token: String,
        address: iroh::EndpointAddr,
    },
    PairSync {
        pairing_id: String,
        confirmed: bool,
        committed: bool,
    },
    SharePreview {
        link_id: String,
        token: String,
    },
    ShareClaim {
        link_id: String,
        token: String,
        address: iroh::EndpointAddr,
    },
    ListServices,
    DirectoryChanged,
    ClientScript {
        service_id: String,
        digest: String,
    },
    TcpLink {
        candidates: Vec<SocketAddr>,
        nonce: [u8; 16],
        ipv6: Option<bool>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PathReview {
    Latency,
    Delivery,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PathChoice {
    Prefer(PathStrategy),
    Optimize {
        strategy: PathStrategy,
        path_id: Option<String>,
    },
    Select(String),
    Pin(String),
    Auto,
}

/// Only a QUIC client can add a backup path, even for a provider-side request.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClientPath {
    Udp4,
    Udp6,
    UdpNew,
    Relay,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub(crate) enum ServiceRequest {
    ProbePath {
        path_id: String,
    },
    OpenPath(ClientPath),
    PrepareTcp {
        ipv6: Option<bool>,
        automatic: bool,
    },
    ReviewPath {
        path_id: String,
        review: PathReview,
    },
    Delivery {
        path_id: String,
    },
    TcpPort {
        primary: String,
        candidates: Vec<SocketAddr>,
        nonce: [u8; 16],
    },
    JoinPath {
        primary: String,
        member: String,
    },
    ChoosePath(PathChoice),
    ApplyPath(PathPreference),
    Bind {
        service_id: String,
        #[serde(default)]
        download_mbps: u32,
    },
    Open {
        endpoint_id: String,
    },
    OpenUdp {
        endpoint_id: String,
        digest: Option<String>,
    },
    Measure {
        mode: MeasurementMode,
    },
}

/// A live receiving counter and the conditions under which it was sampled.
#[derive(Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub received: u64,
    pub blocked: bool,
    pub ports: usize,
    pub revision: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Response {
    Invitation(String),
    Claimed {
        pairing: Pairing,
        address: iroh::EndpointAddr,
    },
    Pairing(Pairing),
    ShareOffer {
        service: Box<RemoteService>,
        already_authorized: bool,
    },
    ShareClaimed {
        service_id: String,
        address: iroh::EndpointAddr,
    },
    Services(Vec<RemoteService>),
    ClientScript(String),
    UdpReady {
        session: u32,
        priority: crate::Priority,
        reliable: bool,
        inspect: bool,
    },
    TcpCandidates(Vec<SocketAddr>),
    OpenedPath(String),
    Delivered(Delivery),
    ServiceBound {
        #[serde(flatten)]
        link: ServiceLink,
        preference: PathPreference,
        #[serde(default)]
        download_mbps: u32,
    },
    MeasurementReady {
        active_paths: u8,
        path: ConnectionPath,
        sender: SendProfile,
    },
    Ready,
    Error(CoreError),
}

/// Returns bytes already read beyond the metadata frame for the raw stream.
pub async fn read_message<R, T>(reader: &mut R) -> io::Result<(T, BytesMut)>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut framed = FramedRead::new(reader, control_codec());
    let value = read_frame(&mut framed).await?;
    Ok((value, framed.into_parts().read_buf))
}

pub(crate) fn control_codec() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .max_frame_length(MAX_CONTROL_FRAME)
        .new_codec()
}

pub(crate) async fn read_frame<R, T>(
    reader: &mut FramedRead<R, LengthDelimitedCodec>,
) -> io::Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let frame = reader
        .next()
        .await
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "control stream ended"))??;
    serde_json::from_slice(&frame)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid control message"))
}

pub async fn write_message<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let encoded = serde_json::to_vec(value).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "control message encoding failed",
        )
    })?;
    FramedWrite::new(writer, control_codec())
        .send(bytes::Bytes::from(encoded))
        .await
}

// Directory snapshots and explicitly requested source can span control frames.
// A truncated snapshot must never be interpreted as a revocation.
const MAX_REPLY: usize = 2 * 1024 * 1024;

pub(crate) async fn write_reply<W: AsyncWrite + Unpin>(
    writer: &mut W,
    reply: &Envelope<Response>,
) -> io::Result<()> {
    let encoded = serde_json::to_vec(reply)?;
    if encoded.len() > MAX_REPLY {
        return write_message(
            writer,
            &Envelope {
                node_name: reply.node_name.clone(),
                message: Response::Error(CoreError::new(
                    "RESOURCE_LIMIT",
                    "The shared service directory is too large",
                )),
            },
        )
        .await;
    }
    let mut writer = FramedWrite::new(writer, control_codec());
    let mut encoded = bytes::Bytes::from(encoded);
    while !encoded.is_empty() {
        let len = encoded.len().min(MAX_CONTROL_FRAME);
        writer.send(encoded.split_to(len)).await?;
    }
    Ok(())
}

pub(crate) async fn read_reply<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<Envelope<Response>> {
    let mut reader = FramedRead::new(reader, control_codec());
    let mut data = BytesMut::new();
    while let Some(chunk) = reader.next().await {
        let chunk = chunk?;
        if chunk.is_empty() || data.len() + chunk.len() > MAX_REPLY {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid reply size",
            ));
        }
        data.unsplit(chunk);
    }
    Ok(serde_json::from_slice(&data)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn control_frames_use_tagged_json() {
        let (mut sender, mut receiver) = tokio::io::duplex(1024);
        write_message(
            &mut sender,
            &Envelope {
                node_name: "Locall".into(),
                message: ServiceRequest::Open {
                    endpoint_id: "endpoint-id".into(),
                },
            },
        )
        .await
        .unwrap();
        let length = receiver.read_u32().await.unwrap();
        let mut bytes = vec![0; length as usize];
        receiver.read_exact(&mut bytes).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "node_name": "Locall",
                "message": { "type": "open", "data": { "endpoint_id": "endpoint-id" } }
            })
        );
    }

    #[tokio::test]
    async fn ready_to_raw_transition_preserves_first_bytes() {
        let (mut sender, mut receiver) = tokio::io::duplex(1024);
        write_message(
            &mut sender,
            &Envelope {
                node_name: "Locall".into(),
                message: Response::Ready,
            },
        )
        .await
        .unwrap();
        sender.write_all(b"server banner").await.unwrap();
        sender.shutdown().await.unwrap();
        let (response, prefix): (Envelope<Response>, _) =
            read_message(&mut receiver).await.unwrap();
        assert!(matches!(response.message, Response::Ready));
        let mut raw = std::io::Cursor::new(prefix).chain(receiver);
        let mut result = Vec::new();
        raw.read_to_end(&mut result).await.unwrap();
        assert_eq!(result, b"server banner");
    }
}
