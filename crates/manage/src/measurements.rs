use std::{collections::VecDeque, sync::Mutex};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use locall_core::{
    CoreError, MeasurementMode, MeasurementPhase, MeasurementRequest, Node, ServiceConnectionKey,
    ServiceMeasurement, now_ms,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use crate::{AppState, api::ApiJson, http_error::ApiError};

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct MeasurementStarted {
    pub id: String,
    pub mode: MeasurementMode,
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MeasurementStatus {
    Running { phase: MeasurementPhase },
    Complete { result: ServiceMeasurement },
    Failed { error: CoreError },
    Cancelled,
}

struct Run {
    task: MeasurementStarted,
    connection: ServiceConnectionKey,
    started_at: i64,
    status: watch::Receiver<MeasurementStatus>,
    cancellation: CancellationToken,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct MeasurementSummary {
    busy: bool,
    active: Option<MeasurementStarted>,
    latest: Option<MeasurementResult>,
}

#[derive(Serialize, ToSchema)]
struct MeasurementResult {
    started_at: i64,
    result: ServiceMeasurement,
    previous: Option<ServiceMeasurement>,
}

#[derive(Default)]
pub(crate) struct Measurements(Mutex<VecDeque<Run>>);

impl Measurements {
    async fn start(
        &self,
        node: Node,
        request: MeasurementRequest,
    ) -> Result<MeasurementStarted, ApiError> {
        let mode = request.mode;
        let measurement = node.prepare_measurement(request).await?;
        let task = MeasurementStarted {
            id: format!("{:032x}", rand::random::<u128>()),
            mode,
        };
        let (status, receiver) = watch::channel(MeasurementStatus::Running {
            phase: MeasurementPhase::Connecting,
        });
        let cancellation = CancellationToken::new();
        let mut runs = self.0.lock().unwrap();
        if runs.len() >= 16 {
            runs.pop_front();
        }
        runs.push_back(Run {
            task: task.clone(),
            connection: measurement.connection().clone(),
            started_at: now_ms(),
            status: receiver,
            cancellation: cancellation.clone(),
        });
        drop(runs);
        tokio::spawn(async move {
            let result = measurement
                .run(&cancellation, |phase| {
                    status.send_replace(MeasurementStatus::Running { phase });
                })
                .await;
            let outcome = match result {
                Ok(result) => MeasurementStatus::Complete { result },
                Err(error) if error.code == "MEASUREMENT_CANCELLED" => MeasurementStatus::Cancelled,
                Err(error) => MeasurementStatus::Failed { error },
            };
            status.send_replace(outcome);
        });
        Ok(task)
    }

    fn summary(&self, key: &ServiceConnectionKey, busy: bool) -> MeasurementSummary {
        let runs = self.0.lock().unwrap();
        let matching = runs.iter().rev().filter(|run| &run.connection == key);
        let active = matching.clone().next().and_then(|run| {
            matches!(*run.status.borrow(), MeasurementStatus::Running { .. })
                .then(|| run.task.clone())
        });
        let mut successes = matching.filter_map(|run| match &*run.status.borrow() {
            MeasurementStatus::Complete { result } => Some((run.started_at, result.clone())),
            _ => None,
        });
        let latest = successes.next().map(|(started_at, result)| {
            let path = result.upload.path;
            let exit = result.local_egress.as_ref().and_then(|e| e.identity());
            let previous = if result.download.path == path && exit.is_some() {
                successes.map(|(_, sample)| sample).find(|sample| {
                    sample.mode == result.mode
                        && sample.local_egress.as_ref().and_then(|e| e.identity()) == exit
                        && sample.upload.path == path
                        && sample.download.path == path
                        && sample.upload.active_paths == result.upload.active_paths
                        && sample.download.active_paths == result.download.active_paths
                })
            } else {
                None
            };
            MeasurementResult {
                started_at,
                result,
                previous,
            }
        });
        MeasurementSummary {
            busy,
            active,
            latest,
        }
    }

    fn with_run<T>(&self, id: &str, read: impl FnOnce(&Run) -> T) -> Result<T, ApiError> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|run| run.task.id == id)
            .map(read)
            .ok_or_else(|| ApiError::new("MEASUREMENT_EXPIRED", "Run the test again"))
    }
}

#[utoipa::path(post, path = "/api/v1/measurements", operation_id = "start_measurement", request_body = MeasurementRequest, responses((status = 202, body = MeasurementStarted), (status = 409, body = CoreError)))]
pub(crate) async fn start(
    State(state): State<AppState>,
    ApiJson(target): ApiJson<MeasurementRequest>,
) -> Result<(StatusCode, Json<MeasurementStarted>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(state.measurements.start(state.node, target).await?),
    ))
}

#[utoipa::path(get, path = "/api/v1/measurements", operation_id = "measurement_summary", params(ServiceConnectionKey), responses((status = 200, body = MeasurementSummary)))]
pub(crate) async fn summary(
    State(state): State<AppState>,
    Query(key): Query<ServiceConnectionKey>,
) -> Json<MeasurementSummary> {
    Json(
        state
            .measurements
            .summary(&key, state.node.measurement_busy().await),
    )
}

#[utoipa::path(get, path = "/api/v1/measurements/{id}", operation_id = "measurement_status", params(("id" = String, Path)), responses((status = 200, body = MeasurementStatus), (status = 404, body = CoreError)))]
pub(crate) async fn status(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<MeasurementStatus>, ApiError> {
    Ok(Json(
        state
            .measurements
            .with_run(&id, |run| run.status.borrow().clone())?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/measurements/{id}", operation_id = "cancel_measurement", params(("id" = String, Path)), responses((status = 204), (status = 404, body = CoreError)))]
pub(crate) async fn cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state
        .measurements
        .with_run(&id, |run| run.cancellation.cancel())?;
    Ok(StatusCode::NO_CONTENT)
}
