use std::{future::Future, io::Cursor, time::Duration};

use bytes::{Bytes, BytesMut};
use iroh::endpoint::{RecvStream, SendStream, VarInt, WriteError};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::OwnedSemaphorePermit,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

use super::{
    CONNECT_WAIT, Key, Lease, Session, TransportRuntime, links::Route, peer_error, send_control,
};
use crate::{
    ConnectionPath, CoreError, MeasuredBandwidth, MeasurementMode, MeasurementPhase,
    MeasurementRequest, MeasurementTarget, Node, Result, SendProfile, ServiceDirection,
    ServiceMeasurement,
    protocol::{self, Envelope, Response, ServiceRequest},
};

const SAMPLES: usize = 5;
const QUICK_LIMIT: usize = 16 * 1024 * 1024;
const SAMPLED: VarInt = VarInt::from_u32(1);

impl MeasurementMode {
    fn duration(self) -> Duration {
        Duration::from_secs(match self {
            Self::Quick => 2,
            Self::Sustained => 8,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Transfer {
    bytes: u64,
    duration_ms: f64,
}

impl Transfer {
    fn bandwidth(
        self,
        path: ConnectionPath,
        sender: SendProfile,
        active_paths: u8,
        loaded_latency_ms: Option<f64>,
    ) -> MeasuredBandwidth {
        MeasuredBandwidth {
            active_paths,
            loaded_latency_ms,
            path,
            sender,
            bytes: self.bytes,
            duration_ms: self.duration_ms,
            bits_per_second: (self.bytes as f64 * 8000.0 / self.duration_ms).round() as u64,
        }
    }
}

pub struct Measurement {
    node: Node,
    runtime: TransportRuntime,
    key: Key,
    mode: MeasurementMode,
    _permit: OwnedSemaphorePermit,
}

impl Node {
    pub async fn measurement_busy(&self) -> bool {
        self.inner
            .runtime
            .read()
            .await
            .as_ref()
            .is_some_and(TransportRuntime::measurement_busy)
    }

    pub async fn prepare_measurement(&self, request: MeasurementRequest) -> Result<Measurement> {
        let runtime = self.transport().await?;
        let key = match request.target {
            MeasurementTarget::Entry { entry_id } => self.entry_key(&entry_id).await?,
            MeasurementTarget::SharedService {
                service_id,
                peer_id,
            } => Key {
                peer_id,
                service_id,
                direction: ServiceDirection::Incoming,
            },
        };
        let permit = runtime.begin_measurement()?;
        Ok(Measurement {
            node: self.clone(),
            runtime,
            key,
            mode: request.mode,
            _permit: permit,
        })
    }
}

impl Measurement {
    pub fn connection(&self) -> &Key {
        &self.key
    }

    pub async fn run(
        self,
        cancellation: &CancellationToken,
        progress: impl Fn(MeasurementPhase) + Send + Sync,
    ) -> Result<ServiceMeasurement> {
        let mode = self.mode;
        let lease = tokio::select! {
            _ = cancellation.cancelled() => return Err(cancelled()),
            result = self.runtime.service_lease(&self.node, &self.key) => result?,
        };
        let session = &lease.session;
        let route = tokio::select! {
            _ = cancellation.cancelled() => return Err(cancelled()),
            path = session.warm_measurement_path() => path?,
        };
        let (mut send, mut recv) = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(cancelled()),
            error = session.path_closed(&route) => return Err(error),
            result = timeout(CONNECT_WAIT, session.connection.open_bi()) => {
                result.map_err(|_| timed_out())?.map_err(peer_error)?
            }
        };
        send.set_affinity(route.affinity()).map_err(peer_error)?;
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(cancelled()),
            result = session.on_path(&route, mode, async {
                send_control(&self.node, &mut send, ServiceRequest::Measure { mode }).await?;
                let (response, prefix): (Envelope<Response>, _) = protocol::read_message(&mut recv)
                    .await
                    .map_err(|error| {
                        if error.kind() == std::io::ErrorKind::UnexpectedEof {
                            CoreError::new("MEASUREMENT_UNSUPPORTED", "Update Locall on the other device before testing")
                        } else {
                            peer_error(error)
                        }
                    })?;
                let (download_path, remote_sender, remote_paths) = match response.message {
                    Response::MeasurementReady { path, sender, active_paths } => (path, sender, active_paths),
                    Response::Error(error) => return Err(error),
                    _ => return Err(interrupted()),
                };
                let mut response = Cursor::new(prefix).chain(&mut recv);
                progress(MeasurementPhase::Latency);
                let latency_ms = latency(&mut send, &mut response).await?;
                progress(MeasurementPhase::Upload);
                let ((upload, prefix), upload_latency) = session.under_load(&self.node, &route, async {
                    send_payload(&mut send, mode).await?;
                    protocol::read_message::<_, Transfer>(&mut response).await.map_err(peer_error)
                }).await?;
                progress(MeasurementPhase::Download);
                let (download, download_latency) = session.under_load(
                    &self.node, &route, receive_payload(&mut recv, prefix.len(), mode),
                ).await?;
                Ok(ServiceMeasurement {
                    mode,
                    local_egress: Some(route.exit.clone()),
                    latency_ms,
                    upload: upload.bandwidth(route.path, route.sender, route.members.len() as u8, upload_latency),
                    download: download.bandwidth(download_path, remote_sender, remote_paths, download_latency),
                })
            }) => result,
        };
        if result.is_err() {
            reset_stream(&mut send, &mut recv);
        }
        result
    }
}

impl TransportRuntime {
    pub(super) fn measurement_busy(&self) -> bool {
        self.measurement_slot.available_permits() == 0
    }

    fn begin_measurement(&self) -> Result<OwnedSemaphorePermit> {
        let permit = self
            .measurement_slot
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        self.services
            .for_each_live(|session| session.quality.lock().unwrap().measuring());
        Ok(permit)
    }

    pub(super) async fn serve_measurement(
        &self,
        node: &Node,
        lease: &Lease,
        mut send: SendStream,
        mut recv: RecvStream,
        prefix: BytesMut,
        mode: MeasurementMode,
    ) {
        let session = &lease.session;
        let admission = async {
            let permit = self.begin_measurement()?;
            Ok((permit, session.measurement_path().await?))
        }
        .await;
        let (_permit, route) = match admission {
            Ok(admission) => admission,
            Err(error) => {
                let _ = send_control(node, &mut send, Response::Error(error)).await;
                let _ = send.finish();
                return;
            }
        };
        if send.set_affinity(route.affinity()).is_err() {
            return;
        }
        let result = session
            .on_path(&route, mode, async {
                send_control(
                    node,
                    &mut send,
                    Response::MeasurementReady {
                        active_paths: route.members.len() as u8,
                        path: route.path,
                        sender: route.sender,
                    },
                )
                .await?;
                let mut request = Cursor::new(prefix).chain(&mut recv);
                echo(&mut send, &mut request).await?;
                let upload = receive_payload(&mut recv, 0, mode).await?;
                protocol::write_message(&mut send, &upload)
                    .await
                    .map_err(peer_error)?;
                send_payload(&mut send, mode).await?;
                // Keep watching the path until the download is delivered.
                send.stopped().await.map_err(peer_error)?;
                Ok(())
            })
            .await;
        if result.is_err() {
            reset_stream(&mut send, &mut recv);
        }
    }
}

impl Session {
    // Take one ordinary path probe during each load phase. Fast transfers can
    // finish first. Neither a missing sample nor a slow probe delays the test.
    async fn under_load<T>(
        &self,
        node: &Node,
        route: &Route,
        transfer: impl Future<Output = Result<T>>,
    ) -> Result<(T, Option<f64>)> {
        let probe = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            self.probe(node, route.id.to_string())
                .await
                .ok()
                .and_then(|p| p.rtt_ms)
        };
        tokio::pin!(transfer);
        tokio::select! {
            result = &mut transfer => Ok((result?, None)),
            latency = probe => Ok((transfer.await?, latency)),
        }
    }

    // Only the initiator gives a cold connection a short window to add ports.
    async fn warm_measurement_path(&self) -> Result<Route> {
        let mut paths = self.path.subscribe();
        let route = self.measurement_path().await?;
        let limit = self.link.parallel as usize;
        if route.path == ConnectionPath::Relay || route.members.len() >= limit {
            return Ok(route);
        }
        let _ = timeout(
            Duration::from_secs(1),
            paths.wait_for(|p| {
                p.as_ref()
                    .is_none_or(|r| r.id != route.id || r.members.len() >= limit)
            }),
        )
        .await;
        self.ready_path().await
    }

    // The test permit blocks new automatic choices. Let an ApplyPath already
    // sent by the provider settle on both ends before taking the snapshot.
    async fn measurement_path(&self) -> Result<Route> {
        drop(self.routing.changes.lock().await);
        self.ready_path().await
    }

    async fn path_closed(&self, initial: &Route) -> CoreError {
        let mut path = self.path.subscribe();
        tokio::select! {
            _ = self.connection.closed() => peer_error("service connection closed"),
            _ = path.wait_for(|route| route.as_ref().is_none_or(|r|
                r.id != initial.id || !r.same_exit(&initial.exit) || !initial.members.iter().all(|id|r.members.contains(id)))) => path_changed(),
        }
    }

    async fn on_path<T>(
        &self,
        route: &Route,
        mode: MeasurementMode,
        probe: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::select! {
            biased;
            error = self.path_closed(route) => Err(error),
            result = timeout(mode.duration() * 2 + CONNECT_WAIT, probe) => result.map_err(|_| timed_out())?,
        }
    }
}

pub(super) async fn latency(
    send: &mut SendStream,
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<f64> {
    let mut samples = [Duration::ZERO; SAMPLES];
    for sample in &mut samples {
        let start = Instant::now();
        send.write_u8(0).await.map_err(peer_error)?;
        recv.read_u8().await.map_err(peer_error)?;
        *sample = start.elapsed();
    }
    samples.sort_unstable();
    Ok(samples[SAMPLES / 2].as_secs_f64() * 1000.0)
}

pub(super) async fn echo(
    send: &mut SendStream,
    recv: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<()> {
    for _ in 0..SAMPLES {
        let byte = recv.read_u8().await.map_err(peer_error)?;
        send.write_u8(byte).await.map_err(peer_error)?;
    }
    Ok(())
}

// Time at the receiver: bytes still in the send window are not delivered throughput.
// STOP_SENDING ends this direction only, leaving the result and reverse test intact.
async fn send_payload(send: &mut SendStream, mode: MeasurementMode) -> Result<()> {
    const CHUNK: Bytes = Bytes::from_static(&[0; 64 * 1024]);
    let mut sent = 0;
    while mode == MeasurementMode::Sustained || sent < QUICK_LIMIT {
        match send.write_chunk(CHUNK).await {
            Ok(()) => sent += CHUNK.len(),
            Err(WriteError::Stopped(SAMPLED)) => return Ok(()),
            Err(error) => return Err(peer_error(error)),
        }
    }
    send.finish().map_err(peer_error)
}

async fn receive_payload(
    recv: &mut RecvStream,
    prefix: usize,
    mode: MeasurementMode,
) -> Result<Transfer> {
    let mut bytes = if prefix > 0 {
        prefix as u64
    } else {
        recv.read_chunk(usize::MAX)
            .await
            .map_err(peer_error)?
            .ok_or_else(interrupted)?
            .len() as u64
    };
    let start = Instant::now();
    let read = async {
        while let Some(chunk) = recv.read_chunk(usize::MAX).await.map_err(peer_error)? {
            bytes += chunk.len() as u64;
            if mode == MeasurementMode::Quick && bytes > QUICK_LIMIT as u64 {
                return Err(interrupted());
            }
        }
        if mode == MeasurementMode::Sustained {
            return Err(interrupted());
        }
        Ok(())
    };
    match timeout(mode.duration(), read).await {
        Ok(result) => result?,
        Err(_) => {
            let _ = recv.stop(SAMPLED);
        }
    }
    Ok(Transfer {
        bytes,
        duration_ms: (start.elapsed().as_secs_f64() * 1000.0).max(0.001),
    })
}

fn reset_stream(send: &mut SendStream, recv: &mut RecvStream) {
    let _ = send.reset(0u32.into());
    let _ = recv.stop(0u32.into());
}

fn busy() -> CoreError {
    CoreError::new(
        "MEASUREMENT_BUSY",
        "A speed test is already running on one of the devices",
    )
}

fn timed_out() -> CoreError {
    CoreError::new("MEASUREMENT_TIMEOUT", "Test timed out. Try again")
}

fn interrupted() -> CoreError {
    CoreError::new("MEASUREMENT_INTERRUPTED", "Test interrupted. Try again")
}

fn path_changed() -> CoreError {
    CoreError::new(
        "MEASUREMENT_PATH_CHANGED",
        "Connection changed. Run the test again",
    )
}

fn cancelled() -> CoreError {
    CoreError::new("MEASUREMENT_CANCELLED", "Test cancelled")
}
