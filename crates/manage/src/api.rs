use axum::{
    Json, Router,
    extract::{
        ConnectInfo, Extension, FromRequest, Path, Query, Request, State, rejection::JsonRejection,
    },
    http::{StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use locall_core::{
    CoreError, CreateService, CreatedInvitation, Device, Entry, Grant, GrantRequest, LinkCheck,
    LinkHistory, LinkReport, ListeningProgram, NetworkInterfaces, NodeView, Pairing, PairingWindow,
    PathAction, PathResult, PortConflict, ProgramSelector, ProgramTargetMapping, Protocol,
    ProvidedService, RelayProbe, RemoteService, Service, ServiceDirection, ServicePaths,
    ServicePreview, ServiceTransport, Settings, UpdateDevice, UpdateEntry, UpdateService,
    UpdateServiceTuning, UpdateSettings, UseService, UsedService, node::PairingScope,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use utoipa::{IntoParams, OpenApi, ToSchema};

use crate::{
    AppState, EntryView, EntryViews, adapters,
    auth::{AuthSession, Credentials},
    diagnostics::Diagnostics,
    hosting::{HostingState, SettingsView},
    http_error::ApiError,
    matches_setup_token, measurements, program_icons, share_links,
};

pub(crate) fn routes() -> Router<AppState> {
    let protected = Router::new()
        .merge(adapters::routes())
        .merge(share_links::routes())
        .route("/password", put(change_password))
        .route("/node", get(node))
        .route("/runtime/start", post(start))
        .route("/runtime/restart", post(restart))
        .route("/runtime/stop", post(stop))
        .route("/links", get(links))
        .route("/links/history", get(link_history))
        .route("/links/paths", get(service_paths))
        .route("/links/paths/{session}", post(path_action))
        .route("/links/relays/{host}/probe", post(probe_relay))
        .route("/links/check/{peer_id}", post(check_link))
        .route("/links/reprobe", post(reprobe_links))
        .route(
            "/measurements",
            get(measurements::summary).post(measurements::start),
        )
        .route(
            "/measurements/{id}",
            get(measurements::status).delete(measurements::cancel),
        )
        .route("/host/stop", post(stop_host))
        .route("/services", get(services).post(create_service))
        .route(
            "/services/{service_id}",
            axum::routing::patch(update_service).delete(delete_service),
        )
        .route("/services/{service_id}/preview", post(preview_service))
        .route(
            "/services/{service_id}/transport",
            get(service_transport).patch(update_service_transport),
        )
        .route("/listening-ports", get(listening_ports))
        .route("/programs", get(programs))
        .route("/service-icons", get(service_icons))
        .route(
            "/services/{service_id}/program-targets",
            get(program_targets).put(map_program_targets),
        )
        .route("/services/{service_id}/grants", get(grants))
        .route(
            "/services/{service_id}/grants/{peer_id}",
            put(grant).delete(revoke),
        )
        .route("/devices", get(devices))
        .route(
            "/devices/{peer_id}",
            axum::routing::patch(update_device).delete(delete_device),
        )
        .route(
            "/devices/{peer_id}/addresses",
            axum::routing::put(set_device_addresses),
        )
        .route("/invitations", post(create_invitation))
        .route(
            "/invitations/{invitation_id}",
            axum::routing::delete(revoke_invitation),
        )
        .route("/pairings", get(pairings).post(begin_pairing))
        .route(
            "/pairings/window",
            get(pairing_window)
                .post(open_pairing_window)
                .delete(close_pairing_window),
        )
        .route(
            "/pairings/{pairing_id}",
            get(pairing).delete(cancel_pairing),
        )
        .route("/pairings/{pairing_id}/confirm", post(confirm_pairing))
        .route("/remote-services", get(remote_services))
        .route("/entries", get(entries).post(create_entry))
        .route("/entries/{entry_id}/connect", post(connect_entry))
        .route("/entries/available-port", get(available_entry_port))
        .route(
            "/entries/{entry_id}",
            axum::routing::patch(update_entry).delete(delete_entry),
        )
        .route("/settings/interfaces", get(network_interfaces))
        .route("/settings", get(settings).patch(update_settings))
        .route("/hosting", get(hosting).patch(update_hosting))
        .route("/diagnostics", get(diagnostics))
        .route("/diagnostics/export", get(export_diagnostics))
        .route("/openapi.json", get(openapi_document))
        .route_layer(middleware::from_fn(crate::require_admin));
    Router::new()
        .merge(protected)
        .route("/setup", get(setup_status).post(setup))
        .route("/session", get(session_status).post(login).delete(logout))
        .route("/session/local", post(local_login))
        .fallback(|| async { ApiError::new("NOT_FOUND", "Management endpoint not found") })
}

pub(crate) struct ApiJson<T>(pub(crate) T);
pub(crate) struct OptionalApiJson<T>(T);

impl<S, T> FromRequest<S> for OptionalApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Default,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let input = Option::<Json<T>>::from_request(request, state)
            .await
            .map_err(|_| {
                ApiError::new(
                    "INVALID_ARGUMENT",
                    "Check the JSON fields, types and request body",
                )
            })?;
        Ok(Self(input.map(|Json(value)| value).unwrap_or_default()))
    }
}

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(value) =
            Json::<T>::from_request(request, state)
                .await
                .map_err(|error: JsonRejection| {
                    let message = match error {
                        JsonRejection::MissingJsonContentType(_) => {
                            "The request must use application/json"
                        }
                        _ => "Check the JSON fields, types and request body",
                    };
                    ApiError::new("INVALID_ARGUMENT", message)
                })?;
        Ok(Self(value))
    }
}

#[derive(Serialize, ToSchema)]
pub struct SetupStatus {
    pub initialized: bool,
}
#[derive(Serialize, ToSchema)]
pub struct SessionStatus {
    pub authenticated: bool,
    pub local: bool,
}

#[derive(Serialize, ToSchema)]
pub struct AvailablePort {
    pub port: u16,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct PortQuery {
    protocol: Option<locall_core::Protocol>,
}

#[utoipa::path(get, path = "/api/v1/entries/available-port", params(PortQuery), responses((status = 200, body = AvailablePort)))]
async fn available_entry_port(
    Query(query): Query<PortQuery>,
) -> Result<Json<AvailablePort>, ApiError> {
    let addr = (std::net::Ipv4Addr::LOCALHOST, 0);
    let port = match query.protocol.unwrap_or_default() {
        locall_core::Protocol::Tcp => {
            std::net::TcpListener::bind(addr).and_then(|s| s.local_addr())
        }
        locall_core::Protocol::Udp => std::net::UdpSocket::bind(addr).and_then(|s| s.local_addr()),
    }
    .map_err(|_| ApiError::new("HOST_UNAVAILABLE", "No local port available"))?
    .port();
    Ok(Json(AvailablePort { port }))
}
#[derive(Deserialize, ToSchema)]
pub struct SetupRequest {
    pub setup_token: String,
    pub node_name: String,
    pub password: String,
}
#[derive(Deserialize, ToSchema)]
pub struct PasswordRequest {
    #[serde(default)]
    pub current_password: String,
    pub new_password: String,
}
#[derive(Deserialize, ToSchema)]
pub struct PairingRequest {
    #[serde(alias = "text")]
    pub invitation: Option<String>,
    pub nearby_peer_id: Option<String>,
    pub address: Option<String>,
}

#[derive(Deserialize, Default, ToSchema)]
pub struct InvitationRequest {
    #[serde(default)]
    pub lan: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct MapProgramTargets {
    pub mappings: Vec<ProgramTargetMapping>,
}

#[derive(Serialize, ToSchema)]
pub struct UsedServiceView {
    pub entries: Vec<EntryView>,
    pub conflicts: Vec<PortConflict>,
}

impl UsedServiceView {
    pub(crate) async fn from_used(state: &AppState, used: UsedService) -> Result<Self, ApiError> {
        Ok(Self {
            entries: EntryViews::changed(&state.node, used.entries).await?,
            conflicts: used.conflicts,
        })
    }
}

#[derive(Deserialize, ToSchema)]
pub struct LocalSessionRequest {
    pub token: String,
}

#[derive(Deserialize, ToSchema)]
pub struct HostingRequest {
    pub enabled: bool,
}

#[utoipa::path(post, path = "/api/v1/session/local", request_body = LocalSessionRequest, responses((status = 200, body = SessionStatus), (status = 403, body = CoreError)))]
async fn local_login(
    State(state): State<AppState>,
    mut auth: AuthSession,
    connection: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    ApiJson(input): ApiJson<LocalSessionRequest>,
) -> Result<Json<SessionStatus>, ApiError> {
    let loopback = connection.map_or(
        state.config.listen.ip().is_loopback(),
        |Extension(ConnectInfo(peer))| peer.ip().is_loopback(),
    );
    if !loopback || !matches_setup_token(state.local_token.as_ref(), &input.token) {
        return Err(ApiError::new(
            "MANAGEMENT_FORBIDDEN",
            "Open the dashboard from Locall on this device",
        ));
    }
    let mut setup = state.setup_token.lock().await;
    let administrator = match state.auth.administrator().await? {
        Some(administrator) => administrator,
        None => state.auth.initialize(crate::random_setup_token()).await?,
    };
    *setup = None;
    auth.login(&administrator)
        .await
        .map_err(|_| ApiError::internal())?;
    auth.session
        .insert("local_management", true)
        .await
        .map_err(|_| ApiError::internal())?;
    Ok(Json(SessionStatus {
        authenticated: true,
        local: true,
    }))
}

#[utoipa::path(get, path = "/api/v1/setup", responses((status = 200, body = SetupStatus)))]
async fn setup_status(State(state): State<AppState>) -> Result<Json<SetupStatus>, ApiError> {
    Ok(Json(SetupStatus {
        initialized: state.auth.administrator().await?.is_some(),
    }))
}

#[utoipa::path(post, path = "/api/v1/setup", request_body = SetupRequest, responses((status = 200, body = SessionStatus), (status = 403, body = CoreError)))]
async fn setup(
    State(state): State<AppState>,
    mut auth: AuthSession,
    ApiJson(input): ApiJson<SetupRequest>,
) -> Result<Json<SessionStatus>, ApiError> {
    state.auth.check_attempt()?;
    let mut token = state.setup_token.lock().await;
    let expected = token
        .as_deref()
        .ok_or_else(|| ApiError::new("MANAGEMENT_FORBIDDEN", "Admin account already set up"))?;
    if !matches_setup_token(expected, &input.setup_token) {
        return Err(ApiError::new(
            "MANAGEMENT_FORBIDDEN",
            "Invalid setup token. Check the terminal running Locall",
        ));
    }
    // Validate before the first state change; the core validates the node name itself.
    if !(12..=1024).contains(&input.password.len()) {
        return Err(crate::auth::AuthError::InvalidPassword.into());
    }
    state
        .node
        .update_settings(UpdateSettings {
            node_name: Some(input.node_name),
            ..Default::default()
        })
        .await?;
    let administrator = state.auth.initialize(input.password).await?;
    *token = None;
    auth.login(&administrator).await.map_err(|error| {
        tracing::error!(error = %error, "setup login failed");
        ApiError::internal()
    })?;
    Ok(Json(SessionStatus {
        authenticated: true,
        local: false,
    }))
}

#[utoipa::path(get, path = "/api/v1/session", responses((status = 200, body = SessionStatus)))]
async fn session_status(auth: AuthSession) -> Result<Json<SessionStatus>, ApiError> {
    let authenticated = auth.user.is_some();
    let local = authenticated
        && auth
            .session
            .get::<bool>("local_management")
            .await
            .map_err(|_| ApiError::internal())?
            .unwrap_or(false);
    Ok(Json(SessionStatus {
        authenticated,
        local,
    }))
}

#[utoipa::path(post, path = "/api/v1/session", request_body = Credentials, responses((status = 200, body = SessionStatus), (status = 401, body = CoreError), (status = 429, body = CoreError)))]
async fn login(
    State(state): State<AppState>,
    mut auth: AuthSession,
    ApiJson(input): ApiJson<Credentials>,
) -> Result<Json<SessionStatus>, ApiError> {
    state.auth.check_attempt()?;
    let user = auth
        .authenticate(input)
        .await
        .map_err(|error| {
            tracing::error!(error = %error, "login backend failed");
            ApiError::internal()
        })?
        .ok_or_else(|| {
            ApiError::new(
                "AUTH_REQUIRED",
                "Incorrect password or no admin password set on this device",
            )
        })?;
    auth.login(&user).await.map_err(|error| {
        tracing::error!(error = %error, "session login failed");
        ApiError::internal()
    })?;
    auth.session
        .insert("local_management", false)
        .await
        .map_err(|_| ApiError::internal())?;
    Ok(Json(SessionStatus {
        authenticated: true,
        local: false,
    }))
}

#[utoipa::path(delete, path = "/api/v1/session", responses((status = 204)))]
async fn logout(mut auth: AuthSession) -> Result<StatusCode, ApiError> {
    auth.logout().await.map_err(|error| {
        tracing::error!(error = %error, "session logout failed");
        ApiError::internal()
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(put, path = "/api/v1/password", request_body = PasswordRequest, responses(
    (status = 200, body = SessionStatus),
    (status = 400, body = CoreError),
    (status = 401, body = CoreError),
    (status = 429, body = CoreError),
))]
async fn change_password(
    State(state): State<AppState>,
    mut auth: AuthSession,
    ApiJson(input): ApiJson<PasswordRequest>,
) -> Result<Json<SessionStatus>, ApiError> {
    state.auth.check_attempt()?;
    let local = auth
        .session
        .get::<bool>("local_management")
        .await
        .map_err(|_| ApiError::internal())?
        .unwrap_or(false);
    if !local
        && auth
            .authenticate(Credentials {
                password: input.current_password,
            })
            .await
            .map_err(|_| ApiError::internal())?
            .is_none()
    {
        return Err(ApiError::new(
            "INVALID_ARGUMENT",
            "Incorrect current password",
        ));
    }
    state.auth.replace_password(input.new_password).await?;
    if local {
        let administrator = state
            .auth
            .administrator()
            .await?
            .ok_or_else(ApiError::internal)?;
        auth.login(&administrator)
            .await
            .map_err(|_| ApiError::internal())?;
        return Ok(Json(SessionStatus {
            authenticated: true,
            local: true,
        }));
    }
    auth.logout().await.map_err(|_| ApiError::internal())?;
    Ok(Json(SessionStatus {
        authenticated: false,
        local: false,
    }))
}

#[utoipa::path(get, path = "/api/v1/node", responses((status = 200, body = NodeView)))]
async fn node(State(state): State<AppState>) -> Result<Json<NodeView>, ApiError> {
    Ok(Json(state.node.snapshot().await?))
}
#[utoipa::path(post, path = "/api/v1/runtime/start", responses((status = 200, body = NodeView)))]
async fn start(State(state): State<AppState>) -> Result<Json<NodeView>, ApiError> {
    set_forwarding(state, true).await
}
// Rebind the transport without changing the host's persisted startup intent.
#[utoipa::path(post, path = "/api/v1/runtime/restart", responses((status = 200, body = NodeView)))]
async fn restart(State(state): State<AppState>) -> Result<Json<NodeView>, ApiError> {
    state.node.stop_runtime().await?;
    state.node.reconcile_runtime().await?;
    Ok(Json(state.node.snapshot().await?))
}

#[utoipa::path(post, path = "/api/v1/runtime/stop", responses((status = 200, body = NodeView)))]
async fn stop(State(state): State<AppState>) -> Result<Json<NodeView>, ApiError> {
    set_forwarding(state, false).await
}

async fn set_forwarding(state: AppState, enabled: bool) -> Result<Json<NodeView>, ApiError> {
    state
        .apply_settings(UpdateSettings {
            keep_running: Some(enabled),
            ..Default::default()
        })
        .await?;
    Ok(Json(state.node.snapshot().await?))
}

#[utoipa::path(post, path = "/api/v1/host/stop", responses((status = 204), (status = 403, body = CoreError), (status = 503, body = CoreError)))]
async fn stop_host(
    State(state): State<AppState>,
    auth: AuthSession,
) -> Result<StatusCode, ApiError> {
    if auth
        .session
        .get::<bool>("local_management")
        .await
        .map_err(|_| ApiError::internal())?
        != Some(true)
    {
        return Err(ApiError::new(
            "MANAGEMENT_FORBIDDEN",
            "Stop Locall on this device",
        ));
    }
    let shutdown = state.host_shutdown.ok_or_else(|| {
        ApiError::new(
            "HOST_UNAVAILABLE",
            "The operating system manages this app’s lifecycle",
        )
    })?;
    shutdown.cancel();
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/listening-ports", responses((status = 200, body = BTreeMap<String, Vec<Protocol>>)))]
async fn listening_ports(
    State(state): State<AppState>,
) -> Result<Json<BTreeMap<String, Vec<Protocol>>>, ApiError> {
    Ok(Json(state.node.listening_ports().await?))
}

#[derive(Serialize, ToSchema)]
struct ListeningProgramView {
    #[serde(flatten)]
    program: ListeningProgram,
    selector: ProgramSelector,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/programs", responses((status = 200, body = [ListeningProgramView])))]
async fn programs(
    State(state): State<AppState>,
) -> Result<Json<Vec<ListeningProgramView>>, ApiError> {
    let programs = state.node.listening_programs().await?;
    let icons = program_icons::load(
        programs
            .iter()
            .map(|program| program.executable.clone())
            .collect(),
    )
    .await;
    Ok(Json(
        programs
            .into_iter()
            .map(|program| ListeningProgramView {
                icon: icons.get(&program.executable).cloned(),
                selector: program.selector(),
                program,
            })
            .collect(),
    ))
}

#[utoipa::path(get, path = "/api/v1/service-icons", responses((status = 200, body = BTreeMap<String, String>)))]
async fn service_icons(
    State(state): State<AppState>,
) -> Result<Json<BTreeMap<String, String>>, ApiError> {
    let programs: Vec<_> = state
        .node
        .services()
        .await?
        .into_iter()
        .filter_map(|service| Some((service.id, service.program?.executable)))
        .collect();
    let icons = program_icons::load(
        programs
            .iter()
            .map(|(_, executable)| executable.clone())
            .collect(),
    )
    .await;
    Ok(Json(
        programs
            .into_iter()
            .filter_map(|(id, executable)| Some((id, icons.get(&executable)?.clone())))
            .collect(),
    ))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct TransportQuery {
    peer_id: Option<String>,
}

#[utoipa::path(get, path="/api/v1/services/{service_id}/transport", params(("service_id"=String,Path),TransportQuery), responses((status=200,body=ServiceTransport)))]
async fn service_transport(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<TransportQuery>,
) -> Result<Json<ServiceTransport>, ApiError> {
    Ok(Json(
        state
            .node
            .service_transport(id, query.peer_id, None)
            .await?,
    ))
}

#[utoipa::path(patch, path="/api/v1/services/{service_id}/transport", params(("service_id"=String,Path),TransportQuery), request_body=UpdateServiceTuning, responses((status=200,body=ServiceTransport)))]
async fn update_service_transport(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<TransportQuery>,
    ApiJson(patch): ApiJson<UpdateServiceTuning>,
) -> Result<Json<ServiceTransport>, ApiError> {
    Ok(Json(
        state
            .node
            .service_transport(id, query.peer_id, Some(patch))
            .await?,
    ))
}

#[utoipa::path(get, path = "/api/v1/services/{service_id}/program-targets", params(("service_id" = String, Path)), responses((status = 200, body = [String])))]
async fn program_targets(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<String>>, ApiError> {
    Ok(Json(state.node.program_targets(&id).await?))
}
#[utoipa::path(put, path = "/api/v1/services/{service_id}/program-targets", params(("service_id" = String, Path)), request_body = MapProgramTargets, responses((status = 204)))]
async fn map_program_targets(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<MapProgramTargets>,
) -> Result<StatusCode, ApiError> {
    state.node.map_program_targets(&id, input.mappings).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/services", responses((status = 200, body = [ProvidedService])))]
async fn services(State(state): State<AppState>) -> Result<Json<Vec<ProvidedService>>, ApiError> {
    Ok(Json(state.node.provided_services().await?))
}
#[utoipa::path(post, path = "/api/v1/services", request_body = CreateService, responses((status = 201, body = Service)))]
async fn create_service(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<CreateService>,
) -> Result<(StatusCode, Json<Service>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(state.node.create_service(input).await?),
    ))
}
#[utoipa::path(post, path = "/api/v1/services/{service_id}/preview", params(("service_id" = String, Path)), request_body = UpdateService, responses((status = 200, body = ServicePreview)))]
async fn preview_service(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateService>,
) -> Result<Json<ServicePreview>, ApiError> {
    Ok(Json(state.node.preview_service_update(&id, input).await?))
}
#[utoipa::path(patch, path = "/api/v1/services/{service_id}", params(("service_id" = String, Path)), request_body = UpdateService, responses((status = 200, body = Service)))]
async fn update_service(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateService>,
) -> Result<Json<Service>, ApiError> {
    Ok(Json(state.node.update_service(&id, input).await?))
}
#[utoipa::path(delete, path = "/api/v1/services/{service_id}", params(("service_id" = String, Path)), responses((status = 204)))]
async fn delete_service(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.delete_service(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(get, path = "/api/v1/services/{service_id}/grants", params(("service_id" = String, Path)), responses((status = 200, body = [Grant])))]
async fn grants(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Grant>>, ApiError> {
    Ok(Json(state.node.grants(&id).await?))
}
#[utoipa::path(put, path = "/api/v1/services/{service_id}/grants/{peer_id}", request_body = GrantRequest, params(("service_id" = String, Path), ("peer_id" = String, Path)), responses((status = 200, body = Grant)))]
async fn grant(
    State(state): State<AppState>,
    Path((service, peer)): Path<(String, String)>,
    ApiJson(input): ApiJson<GrantRequest>,
) -> Result<Json<Grant>, ApiError> {
    Ok(Json(
        state.node.set_grant(&service, &peer, Some(input)).await?,
    ))
}
#[utoipa::path(delete, path = "/api/v1/services/{service_id}/grants/{peer_id}", params(("service_id" = String, Path), ("peer_id" = String, Path)), responses((status = 204)))]
async fn revoke(
    State(state): State<AppState>,
    Path((service, peer)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    state.node.set_grant(&service, &peer, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/devices", responses((status = 200, body = [Device])))]
async fn devices(State(state): State<AppState>) -> Result<Json<Vec<Device>>, ApiError> {
    Ok(Json(state.node.devices().await?))
}
#[utoipa::path(patch, path = "/api/v1/devices/{peer_id}", params(("peer_id" = String, Path)), request_body = UpdateDevice, responses((status = 200, body = Device)))]
async fn update_device(
    State(state): State<AppState>,
    Path(peer): Path<String>,
    ApiJson(input): ApiJson<UpdateDevice>,
) -> Result<Json<Device>, ApiError> {
    Ok(Json(state.node.set_device_alias(&peer, input.alias).await?))
}
#[utoipa::path(put, path = "/api/v1/devices/{peer_id}/addresses", params(("peer_id" = String, Path)), request_body = [String], responses((status = 200, body = Device)))]
async fn set_device_addresses(
    State(state): State<AppState>,
    Path(peer): Path<String>,
    ApiJson(addresses): ApiJson<Vec<String>>,
) -> Result<Json<Device>, ApiError> {
    Ok(Json(
        state.node.set_device_addresses(&peer, addresses).await?,
    ))
}
#[utoipa::path(delete, path = "/api/v1/devices/{peer_id}", params(("peer_id" = String, Path)), responses((status = 204)))]
async fn delete_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.delete_device(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(post, path = "/api/v1/invitations", request_body = Option<InvitationRequest>, responses((status = 200, body = CreatedInvitation)))]
async fn create_invitation(
    State(state): State<AppState>,
    OptionalApiJson(input): OptionalApiJson<InvitationRequest>,
) -> Result<Json<CreatedInvitation>, ApiError> {
    Ok(Json(state.node.create_invitation_for(input.lan).await?))
}
#[utoipa::path(delete, path = "/api/v1/invitations/{invitation_id}", params(("invitation_id" = String, Path)), responses((status = 204)))]
async fn revoke_invitation(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.revoke_invitation(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(post, path = "/api/v1/pairings", request_body = PairingRequest, responses((status = 200, body = Pairing)))]
async fn begin_pairing(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<PairingRequest>,
) -> Result<Json<Pairing>, ApiError> {
    let pairing = match (input.invitation, input.nearby_peer_id, input.address) {
        (Some(text), None, None) => state.node.begin_pairing(&text).await?,
        (None, Some(id), None) => state.node.pair_nearby(&id).await?,
        (None, None, Some(address)) => state.node.pair_by_address(&address).await?,
        _ => return Err(CoreError::invalid("Choose one pairing method").into()),
    };
    Ok(Json(pairing))
}

#[utoipa::path(get, path = "/api/v1/pairings/window", responses((status = 200, body = PairingWindow)))]
async fn pairing_window(State(state): State<AppState>) -> Result<Json<PairingWindow>, ApiError> {
    Ok(Json(state.node.pairing_window().await?))
}

#[utoipa::path(post, path = "/api/v1/pairings/window", responses((status = 200, body = PairingWindow)))]
async fn open_pairing_window(
    State(state): State<AppState>,
) -> Result<Json<PairingWindow>, ApiError> {
    Ok(Json(state.node.open_pairing_window().await?))
}

#[utoipa::path(delete, path = "/api/v1/pairings/window", responses((status = 200, body = PairingWindow)))]
async fn close_pairing_window(
    State(state): State<AppState>,
) -> Result<Json<PairingWindow>, ApiError> {
    Ok(Json(state.node.close_pairing_window().await?))
}

#[derive(Deserialize, IntoParams)]
struct PairingsQuery {
    invitation_id: Option<String>,
    #[serde(default)]
    pending: bool,
}

#[utoipa::path(get, path = "/api/v1/pairings", params(PairingsQuery), responses((status = 200, body = [Pairing])))]
async fn pairings(
    State(state): State<AppState>,
    Query(query): Query<PairingsQuery>,
) -> Result<Json<Vec<Pairing>>, ApiError> {
    let scope = match query.invitation_id {
        Some(id) => PairingScope::Invitation(id),
        None if query.pending => PairingScope::Pending,
        None => PairingScope::History,
    };
    Ok(Json(state.node.pairings(scope).await?))
}
#[utoipa::path(get, path = "/api/v1/pairings/{pairing_id}", params(("pairing_id" = String, Path)), responses((status = 200, body = Pairing)))]
async fn pairing(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Pairing>, ApiError> {
    Ok(Json(state.node.pairing(&id).await?))
}
#[utoipa::path(post, path = "/api/v1/pairings/{pairing_id}/confirm", params(("pairing_id" = String, Path)), responses((status = 200, body = Pairing)))]
async fn confirm_pairing(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Pairing>, ApiError> {
    Ok(Json(state.node.confirm_pairing(&id).await?))
}
#[utoipa::path(delete, path = "/api/v1/pairings/{pairing_id}", params(("pairing_id" = String, Path)), responses((status = 204)))]
async fn cancel_pairing(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.cancel_pairing(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize, IntoParams)]
struct RemoteDirectoryQuery {
    peer_id: Option<String>,
    #[serde(default)]
    refresh: bool,
}

#[utoipa::path(get, path = "/api/v1/remote-services", params(RemoteDirectoryQuery), responses((status = 200, body = [RemoteService])))]
async fn remote_services(
    State(state): State<AppState>,
    Query(query): Query<RemoteDirectoryQuery>,
) -> Result<Json<Vec<RemoteService>>, ApiError> {
    Ok(Json(
        state
            .node
            .remote_directory(query.peer_id.as_deref(), query.refresh)
            .await?,
    ))
}

#[utoipa::path(get, path = "/api/v1/entries", responses((status = 200, body = [EntryView])))]
async fn entries(State(state): State<AppState>) -> Result<Json<Vec<EntryView>>, ApiError> {
    Ok(Json(
        EntryViews::list(&state.node)
            .await?
            .map(|views| views.entries)
            .unwrap_or_default(),
    ))
}
#[utoipa::path(post, path = "/api/v1/entries", request_body = UseService, responses((status = 201, body = UsedServiceView)))]
async fn create_entry(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<UseService>,
) -> Result<(StatusCode, Json<UsedServiceView>), ApiError> {
    let used = state.node.use_shared_service(input).await?;
    Ok((
        StatusCode::CREATED,
        Json(UsedServiceView::from_used(&state, used).await?),
    ))
}
#[utoipa::path(patch, path = "/api/v1/entries/{entry_id}", params(("entry_id" = String, Path)), request_body = UpdateEntry, responses((status = 200, body = EntryView)))]
async fn update_entry(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateEntry>,
) -> Result<Json<EntryView>, ApiError> {
    let entry = state.node.update_entry(&id, input).await?;
    Ok(Json(
        EntryViews::changed(&state.node, vec![entry])
            .await?
            .remove(0),
    ))
}
#[utoipa::path(delete, path = "/api/v1/entries/{entry_id}", params(("entry_id" = String, Path)), responses((status = 204)))]
async fn delete_entry(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.delete_entry(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
#[utoipa::path(post, path = "/api/v1/entries/{entry_id}/connect", params(("entry_id" = String, Path)), responses((status = 204)))]
async fn connect_entry(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.node.connect_entry(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/settings/interfaces", responses((status = 200, body = NetworkInterfaces)))]
async fn network_interfaces(State(state): State<AppState>) -> Json<NetworkInterfaces> {
    Json(state.node.network_interfaces().await)
}

#[utoipa::path(get, path = "/api/v1/settings", responses((status = 200, body = SettingsView)))]
async fn settings(State(state): State<AppState>) -> Result<Json<SettingsView>, ApiError> {
    Ok(Json(
        state.settings_view(state.node.settings().await?).await,
    ))
}
#[utoipa::path(patch, path = "/api/v1/settings", request_body = UpdateSettings, responses((status = 200, body = SettingsView)))]
async fn update_settings(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<UpdateSettings>,
) -> Result<Json<SettingsView>, ApiError> {
    let settings = state.apply_settings(input).await?;
    Ok(Json(state.settings_view(settings).await))
}

#[utoipa::path(get, path = "/api/v1/hosting", responses((status = 200, body = HostingState)))]
async fn hosting(State(state): State<AppState>) -> Result<Json<HostingState>, ApiError> {
    if let Some(host) = &state.config.desktop_host {
        return Ok(Json(host.status().await?));
    }
    let supported = state.config.native_host && cfg!(target_os = "android");
    Ok(Json(HostingState {
        supported,
        enabled: state.node.settings().await?.start_on_boot,
        reason: (!supported).then(|| "This device does not support automatic startup".into()),
    }))
}

#[utoipa::path(patch, path = "/api/v1/hosting", request_body = HostingRequest, responses((status = 200, body = HostingState)))]
async fn update_hosting(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<HostingRequest>,
) -> Result<Json<HostingState>, ApiError> {
    let updated = state
        .apply_settings(UpdateSettings {
            start_on_boot: Some(input.enabled),
            ..Default::default()
        })
        .await?;
    Ok(Json(HostingState {
        supported: true,
        enabled: updated.start_on_boot,
        reason: None,
    }))
}

#[utoipa::path(get, path = "/api/v1/links", responses((status = 200, body = LinkReport), (status = 503, body = CoreError)))]
async fn links(State(state): State<AppState>) -> Result<Json<LinkReport>, ApiError> {
    Ok(Json(state.node.link_report().await?))
}

#[utoipa::path(get, path = "/api/v1/links/paths", responses((status = 200, body = [ServicePaths]), (status = 503, body = CoreError)))]
async fn service_paths(State(state): State<AppState>) -> Result<Json<Vec<ServicePaths>>, ApiError> {
    Ok(Json(state.node.service_paths().await?))
}

#[utoipa::path(post, path = "/api/v1/links/paths/{session}", params(("session" = String, Path)), request_body = PathAction, responses((status = 200, body = PathResult), (status = 400, body = CoreError), (status = 403, body = CoreError), (status = 409, body = CoreError), (status = 503, body = CoreError)))]
async fn path_action(
    State(state): State<AppState>,
    Path(session): Path<String>,
    ApiJson(action): ApiJson<PathAction>,
) -> Result<Json<PathResult>, ApiError> {
    Ok(Json(state.node.path_action(&session, action).await?))
}

#[utoipa::path(post, path = "/api/v1/links/relays/{host}/probe", params(("host" = String, Path)), responses((status = 200, body = RelayProbe), (status = 400, body = CoreError), (status = 409, body = CoreError), (status = 503, body = CoreError)))]
async fn probe_relay(
    State(state): State<AppState>,
    Path(host): Path<String>,
) -> Result<Json<RelayProbe>, ApiError> {
    Ok(Json(state.node.probe_relay(&host).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct HistoryQuery {
    peer_id: String,
    service_id: Option<String>,
    direction: Option<ServiceDirection>,
}

#[utoipa::path(get, path = "/api/v1/links/history", params(HistoryQuery), responses((status = 200, body = LinkHistory), (status = 400, body = CoreError), (status = 403, body = CoreError), (status = 503, body = CoreError)))]
async fn link_history(
    State(state): State<AppState>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<LinkHistory>, ApiError> {
    let service = match (query.service_id, query.direction) {
        (None, None) => None,
        (Some(id), Some(direction)) if !id.is_empty() => Some((id, direction)),
        _ => return Err(CoreError::invalid("Specify service_id and direction together").into()),
    };
    Ok(Json(
        state.node.link_history(&query.peer_id, service).await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/links/check/{peer_id}", params(("peer_id" = String, Path)), responses((status = 200, body = LinkCheck), (status = 403, body = CoreError), (status = 409, body = CoreError), (status = 503, body = CoreError)))]
async fn check_link(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<LinkCheck>, ApiError> {
    Ok(Json(state.node.check_link(&id).await?))
}

#[utoipa::path(post, path = "/api/v1/links/reprobe", responses((status = 204), (status = 503, body = CoreError)))]
async fn reprobe_links(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    state.node.reprobe_links().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/diagnostics", responses((status = 200, body = Diagnostics)))]
async fn diagnostics(State(state): State<AppState>) -> Result<Json<Diagnostics>, ApiError> {
    Ok(Json(Diagnostics::collect(&state.node).await?))
}
#[utoipa::path(get, path = "/api/v1/diagnostics/export", responses((status = 200, body = Diagnostics)))]
async fn export_diagnostics(state: State<AppState>) -> Result<Response, ApiError> {
    Ok((
        [(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"locall-diagnostics.json\"",
        )],
        diagnostics(state).await?,
    )
        .into_response())
}
#[utoipa::path(get, path = "/api/v1/openapi.json", responses((status = 200, description = "Generated OpenAPI document")))]
async fn openapi_document() -> Json<utoipa::openapi::OpenApi> {
    Json(openapi())
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "locall management API",
        version = "0.1.0",
        description = "Single-node management. Authenticated routes use a persistent HttpOnly session cookie. Mutating requests require X-Locall-Request: 1. All timestamps are UTC milliseconds."
    ),
    paths(
        setup_status,
        setup,
        session_status,
        local_login,
        login,
        logout,
        change_password,
        node,
        start,
        restart,
        stop,
        stop_host,
        links,
        link_history,
        service_paths,
        path_action,
        probe_relay,
        check_link,
        reprobe_links,
        measurements::start,
        measurements::summary,
        service_transport,
        update_service_transport,
        measurements::status,
        measurements::cancel,
        adapters::list_adapters,
        adapters::install_adapter,
        adapters::fetch_adapter,
        adapters::export_adapter,
        adapters::remove_adapter,
        adapters::adapter_instances,
        adapters::client_script,
        adapters::approve_client_script,
        services,
        create_service,
        listening_ports,
        programs,
        service_icons,
        program_targets,
        map_program_targets,
        preview_service,
        update_service,
        delete_service,
        grants,
        grant,
        revoke,
        devices,
        update_device,
        set_device_addresses,
        delete_device,
        create_invitation,
        revoke_invitation,
        share_links::create,
        share_links::list,
        share_links::preview,
        share_links::claim,
        share_links::close,
        share_links::revoke_claim,
        share_links::end,
        begin_pairing,
        pairing_window,
        open_pairing_window,
        close_pairing_window,
        pairings,
        pairing,
        confirm_pairing,
        cancel_pairing,
        remote_services,
        entries,
        available_entry_port,
        connect_entry,
        create_entry,
        update_entry,
        delete_entry,
        settings,
        network_interfaces,
        update_settings,
        hosting,
        update_hosting,
        diagnostics,
        export_diagnostics,
        openapi_document
    ),
    components(schemas(
        CoreError,
        SetupStatus,
        SetupRequest,
        SessionStatus,
        Credentials,
        PasswordRequest,
        PairingRequest,
        InvitationRequest,
        LocalSessionRequest,
        HostingRequest,
        HostingState,
        NodeView,
        Service,
        ProvidedService,
        CreateService,
        UpdateService,
        ServicePreview,
        GrantRequest,
        Grant,
        Device,
        UpdateDevice,
        CreatedInvitation,
        Pairing,
        RemoteService,
        Entry,
        EntryView,
        AvailablePort,
        UseService,
        UsedServiceView,
        MapProgramTargets,
        UpdateEntry,
        Settings,
        UpdateSettings,
        SettingsView,
        Diagnostics
    ))
)]
struct ApiDocument;

pub fn openapi() -> utoipa::openapi::OpenApi {
    ApiDocument::openapi()
}
