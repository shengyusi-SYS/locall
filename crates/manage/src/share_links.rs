use crate::{
    AppState, EntryAccess, EntryView,
    api::{ApiJson, UsedServiceView},
    http_error::ApiError,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use locall_core::{CreateShareLink, CreatedShareLink, EntryPort, Node, ShareLink, ShareOffer};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/share-links", get(list).post(create))
        .route("/share-links/preview", post(preview))
        .route("/share-links/claim", post(claim))
        .route("/share-links/{link_id}/close", post(close))
        .route(
            "/share-links/{link_id}/claims/{peer_id}",
            delete(revoke_claim),
        )
        .route("/share-links/{link_id}", delete(end))
}

#[derive(Deserialize, IntoParams)]
pub(crate) struct LinkQuery {
    service_id: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct SharePreview {
    invitation: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ShareRequest {
    invitation: String,
    #[serde(default)]
    ports: Vec<EntryPort>,
}

#[utoipa::path(get, path = "/api/v1/share-links", params(LinkQuery), responses((status = 200, body = [ShareLink])))]
async fn list(
    State(state): State<AppState>,
    Query(input): Query<LinkQuery>,
) -> Result<Json<Vec<ShareLink>>, ApiError> {
    Ok(Json(
        state.node.share_links(input.service_id.as_deref()).await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/share-links", request_body = CreateShareLink, responses((status = 200, body = CreatedShareLink)))]
async fn create(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<CreateShareLink>,
) -> Result<Json<CreatedShareLink>, ApiError> {
    Ok(Json(state.node.create_share_link(input).await?))
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct ShareOfferView {
    #[serde(flatten)]
    pub offer: ShareOffer,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_entry: Option<EntryView>,
}

async fn ready_entry(node: &Node, offer: &ShareOffer) -> locall_core::Result<Option<EntryView>> {
    let service = &offer.service;
    let [endpoint] = service.endpoints.as_slice() else {
        return Ok(None);
    };
    if !offer.already_authorized || service.adapter.is_some() {
        return Ok(None);
    }
    let Some(entry) = node.entries().await?.into_iter().find(|entry| {
        entry.peer_id == service.peer_id
            && entry.service_id == service.id
            && entry.endpoint_id == endpoint.id
            && entry.protocol == endpoint.protocol
    }) else {
        return Ok(None);
    };
    let view = EntryView::new(
        entry,
        &node.snapshot().await?,
        Some(service),
        Some(&offer.provider_name),
    );
    Ok((view.access == EntryAccess::Ready).then_some(view))
}

#[utoipa::path(post, path = "/api/v1/share-links/preview", request_body = SharePreview, responses((status = 200, body = ShareOfferView)))]
async fn preview(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<SharePreview>,
) -> Result<Json<ShareOfferView>, ApiError> {
    let offer = state.node.preview_share_link(&input.invitation).await?;
    let ready_entry = ready_entry(&state.node, &offer).await?;
    Ok(Json(ShareOfferView { offer, ready_entry }))
}

#[utoipa::path(post, path = "/api/v1/share-links/claim", request_body = ShareRequest, responses((status = 200, body = UsedServiceView)))]
async fn claim(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<ShareRequest>,
) -> Result<Json<UsedServiceView>, ApiError> {
    let used = state
        .node
        .claim_share_link(&input.invitation, input.ports)
        .await?;
    Ok(Json(UsedServiceView::from_used(&state, used).await?))
}

#[utoipa::path(post, path = "/api/v1/share-links/{link_id}/close", params(("link_id" = String, Path)), responses((status = 204)))]
async fn close(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.close_share_link(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/share-links/{link_id}/claims/{peer_id}", params(("link_id" = String, Path), ("peer_id" = String, Path)), responses((status = 204)))]
async fn revoke_claim(
    State(state): State<AppState>,
    Path((id, peer)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    state.node.revoke_share_claim(&id, &peer).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/share-links/{link_id}", params(("link_id" = String, Path)), responses((status = 204)))]
async fn end(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.end_share_link(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
