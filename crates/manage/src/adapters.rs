use crate::{AppState, api::ApiJson, http_error::ApiError};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, post},
};
use locall_core::{AdapterPackage, InstalledAdapter, adapter::discovery::ServiceInstance};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use utoipa::ToSchema;

// A package can contain two scripts plus the channel manifest.
const PACKAGE_LIMIT: usize = 1024 * 1024;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/adapters", get(list_adapters).post(install_adapter))
        .route(
            "/remote-services/{peer_id}/{service_id}/script",
            get(client_script).post(approve_client_script),
        )
        .layer(DefaultBodyLimit::max(PACKAGE_LIMIT))
        .route("/adapters/fetch", post(fetch_adapter))
        .route(
            "/adapters/{digest}",
            get(export_adapter).delete(remove_adapter),
        )
        .route("/adapters/{digest}/instances", get(adapter_instances))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AdapterUrl {
    url: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct ClientScript {
    digest: String,
    source: String,
}

#[utoipa::path(get, path = "/api/v1/adapters", responses((status = 200, body = [InstalledAdapter])))]
async fn list_adapters(
    State(state): State<AppState>,
) -> Result<Json<Vec<InstalledAdapter>>, ApiError> {
    Ok(Json(state.node.adapters().await?))
}

#[utoipa::path(post, path = "/api/v1/adapters", request_body = AdapterPackage, responses((status = 200, body = InstalledAdapter)))]
async fn install_adapter(
    State(state): State<AppState>,
    ApiJson(package): ApiJson<AdapterPackage>,
) -> Result<Json<InstalledAdapter>, ApiError> {
    Ok(Json(state.node.install_adapter(package).await?))
}

#[utoipa::path(get, path = "/api/v1/adapters/{digest}", params(("digest" = String, Path)), responses((status = 200, body = AdapterPackage)))]
async fn export_adapter(
    State(state): State<AppState>,
    Path(digest): Path<String>,
) -> Result<Json<AdapterPackage>, ApiError> {
    Ok(Json(state.node.adapter(digest).await?))
}

#[utoipa::path(delete, path = "/api/v1/adapters/{digest}", params(("digest" = String, Path)), responses((status = 204)))]
async fn remove_adapter(
    State(state): State<AppState>,
    Path(digest): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.remove_adapter(digest).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/adapters/{digest}/instances", params(("digest" = String, Path)), responses((status = 200, body = [ServiceInstance])))]
async fn adapter_instances(
    State(state): State<AppState>,
    Path(digest): Path<String>,
) -> Result<Json<Vec<ServiceInstance>>, ApiError> {
    Ok(Json(state.node.adapter_instances(digest).await?))
}

/// Preview the JSON only. Installing the reviewed package is a separate request.
#[utoipa::path(post, path = "/api/v1/adapters/fetch", request_body = AdapterUrl, responses((status = 200, body = AdapterPackage)))]
async fn fetch_adapter(
    ApiJson(input): ApiJson<AdapterUrl>,
) -> Result<Json<AdapterPackage>, ApiError> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(15));
    // Android's platform verifier requires a separate JVM bridge. Use the
    // same Mozilla trust roots already shipped with iroh on that platform.
    #[cfg(target_os = "android")]
    let client = {
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(|_| ApiError::internal())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        client.tls_backend_preconfigured(config)
    };
    let response = client
        .build()
        .map_err(|_| ApiError::internal())?
        .get(input.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| {
            if error.is_builder() {
                ApiError::new("INVALID_ARGUMENT", "Enter an HTTPS URL for the adapter")
            } else if error.is_timeout() {
                ApiError::new("CONNECT_TIMEOUT", "Adapter download timed out")
            } else {
                ApiError::new(
                    "ADAPTER_FETCH_FAILED",
                    "Could not download the adapter. Check the link",
                )
            }
        })?;
    let body = Body::new(reqwest::Body::from(response));
    let bytes = to_bytes(body, PACKAGE_LIMIT).await.map_err(|_| {
        ApiError::new(
            "ADAPTER_FETCH_FAILED",
            "Cannot read the adapter. Check the network and the 1 MiB size limit",
        )
    })?;
    serde_json::from_slice(&bytes).map(Json).map_err(|_| {
        ApiError::new(
            "INVALID_ARGUMENT",
            "This link does not contain a valid adapter",
        )
    })
}

#[utoipa::path(get, path = "/api/v1/remote-services/{peer_id}/{service_id}/script", params(("peer_id" = String, Path), ("service_id" = String, Path)), responses((status = 200, body = ClientScript)))]
async fn client_script(
    State(state): State<AppState>,
    Path((peer, service)): Path<(String, String)>,
) -> Result<Json<ClientScript>, ApiError> {
    let (digest, source) = state.node.client_script(&peer, &service).await?;
    Ok(Json(ClientScript { digest, source }))
}

#[utoipa::path(post, path = "/api/v1/remote-services/{peer_id}/{service_id}/script", params(("peer_id" = String, Path), ("service_id" = String, Path)), request_body = ClientScript, responses((status = 204)))]
async fn approve_client_script(
    State(state): State<AppState>,
    Path((peer, service)): Path<(String, String)>,
    ApiJson(script): ApiJson<ClientScript>,
) -> Result<StatusCode, ApiError> {
    state
        .node
        .approve_client_script(peer, service, script.digest, script.source)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
