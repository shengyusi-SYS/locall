//! Management login, launch tickets and the binding checked on every privileged request.
use axum::{
    Json, Router,
    extract::{ConnectInfo, Extension, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use axum_login::AuthManagerLayerBuilder;
use locall_core::{CoreError, Node, UpdateSettings, store};
use moka::future::Cache;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use tower_sessions::{
    ExpiredDeletion, Expiry, SessionManagerLayer,
    cookie::{Cookie, SameSite},
};
use tower_sessions_sqlx_store::SqliteStore;
use utoipa::ToSchema;

use crate::{
    AppState, ManageConfig, ManageError, Management,
    api::ApiJson,
    auth::{Administrator, AuthSession, Backend, Credentials, validate_new_password},
    http_error::ApiError,
};

pub const SESSION_HEADER: &str = "x-locall-session";
const BINDING: &str = "management";

pub(super) struct Sessions {
    backend: Backend,
    store: SqliteStore,
    setup_token: Mutex<Option<String>>,
    local_token: String,
    launch_tickets: Cache<String, ()>,
    retired_cookie_name: String,
}

impl Management {
    /// Only the process host receives this value, never GET /setup or diagnostic output.
    pub async fn setup_token(&self) -> Option<String> {
        self.state.sessions.setup_token.lock().await.clone()
    }

    pub fn local_token(&self) -> String {
        self.state.sessions.local_token.clone()
    }
}

impl Sessions {
    pub(super) async fn new(node: &Node) -> Result<Self, ManageError> {
        let pool = store::connect(&node.database_path()).await?;
        let backend = Backend::new(pool.clone());
        let setup_token = backend.administrator().await?.is_none().then(random_secret);
        let store = SqliteStore::new(pool);
        store
            .migrate()
            .await
            .map_err(|error| ManageError::Sessions(error.to_string()))?;
        Ok(Self {
            backend,
            store,
            setup_token: Mutex::new(setup_token),
            local_token: random_secret(),
            launch_tickets: Cache::builder()
                .time_to_live(Duration::from_secs(60))
                .max_capacity(64)
                .build(),
            retired_cookie_name: format!("locall_{}", &node.device_id()[..12]),
        })
    }

    pub(super) fn cleanup_task(&self) -> impl Drop + use<> {
        tokio_util::task::AbortOnDropHandle::new(tokio::spawn(
            self.store
                .clone()
                .continuously_delete_expired(Duration::from_secs(60)),
        ))
    }

    pub(super) fn protect(
        &self,
        routes: Router<AppState>,
        config: &ManageConfig,
    ) -> Router<AppState> {
        let cookies = SessionManagerLayer::new(self.store.clone())
            .with_name(format!("locall_session_{}", config.listen.port()))
            .with_path("/api/v1")
            .with_secure(config.is_https())
            .with_http_only(true)
            .with_same_site(SameSite::Lax)
            .with_expiry(Expiry::OnInactivity(time::Duration::hours(
                config.session_hours.into(),
            )));
        // All node operations require a bound session. Only these login routes are public.
        let protected = routes
            .route("/password", put(change_password))
            .route("/session", delete(logout))
            .route_layer(middleware::from_fn(require_admin));
        Router::new()
            .route("/setup", get(setup_status).post(setup))
            .route("/session", get(session_status).post(login))
            .route("/session/local", post(local_login))
            .route("/session/launch", post(launch))
            .merge(protected)
            .fallback(|| async { ApiError::new("NOT_FOUND", "Management endpoint not found") })
            .layer(AuthManagerLayerBuilder::new(self.backend.clone(), cookies).build())
    }

    pub(super) fn retired_cookie(&self, request: &Request) -> Option<HeaderValue> {
        if !request.uri().path().starts_with("/api/v1/session") {
            return None;
        }
        let cookies = request.headers().get(header::COOKIE)?.to_str().ok()?;
        let mut cookie = Cookie::split_parse(cookies)
            .flatten()
            .find(|c| c.name() == self.retired_cookie_name)?;
        cookie.set_path("/");
        cookie.make_removal();
        HeaderValue::from_str(&cookie.to_string()).ok()
    }

    async fn issue_ticket(&self, token: &str) -> Result<LaunchTicket, ApiError> {
        if !matches_secret(&self.local_token, token) {
            return Err(local_only());
        }
        let ticket = random_secret();
        self.launch_tickets.insert(ticket.clone(), ()).await;
        Ok(LaunchTicket { ticket })
    }

    async fn accept_local(&self, token: &str) -> Result<(), ApiError> {
        if matches_secret(&self.local_token, token)
            || self.launch_tickets.remove(token).await.is_some()
        {
            return Ok(());
        }
        Err(local_only())
    }
}

fn random_secret() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

fn matches_secret(expected: &str, provided: &str) -> bool {
    expected.as_bytes().ct_eq(provided.as_bytes()).into()
}

// Cookies are shared across ports. The second half is issued only on sign-in,
// never by reading a session or by presenting its cookie alone.
#[derive(Serialize, Deserialize)]
struct Binding {
    local: bool,
    proof: String,
}

#[derive(Clone, Default, Serialize, ToSchema)]
pub struct SessionStatus {
    pub authenticated: bool,
    pub local: bool,
}

impl SessionStatus {
    async fn login(
        mut auth: AuthSession,
        user: &Administrator,
        local: bool,
    ) -> Result<Response, ApiError> {
        // axum-login cycles the ID on the first login. Reauthentication (including
        // a change in privileges) must also leave the previous pair unusable.
        if auth.user.is_some() {
            auth.session
                .cycle_id()
                .await
                .map_err(|_| ApiError::internal())?;
        }
        auth.login(user).await.map_err(|error| {
            tracing::error!(error = %error, "session login failed");
            ApiError::internal()
        })?;
        let binding = Binding {
            local,
            proof: random_secret(),
        };
        auth.session
            .insert(BINDING, &binding)
            .await
            .map_err(|_| ApiError::internal())?;
        let mut proof = HeaderValue::from_str(&binding.proof).expect("hex session proof");
        proof.set_sensitive(true);
        Ok((
            [(SESSION_HEADER, proof)],
            Json(Self {
                authenticated: true,
                local,
            }),
        )
            .into_response())
    }

    async fn current(auth: &AuthSession, headers: &HeaderMap) -> Result<Self, ApiError> {
        if auth.user.is_some()
            && let Some(proof) = headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok())
            && let Some(binding) = auth
                .session
                .get::<Binding>(BINDING)
                .await
                .map_err(|_| ApiError::internal())?
            && matches_secret(&binding.proof, proof)
        {
            return Ok(Self {
                authenticated: true,
                local: binding.local,
            });
        }
        Ok(Self::default())
    }
}

async fn require_admin(
    auth: AuthSession,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let session = SessionStatus::current(&auth, request.headers()).await?;
    if !session.authenticated {
        return Err(ApiError::new("AUTH_REQUIRED", "Sign in to this device"));
    }
    request.extensions_mut().insert(session);
    Ok(next.run(request).await)
}

#[derive(Serialize, ToSchema)]
pub struct SetupStatus {
    pub initialized: bool,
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
pub struct LocalSessionRequest {
    pub token: String,
}

type Connection = Option<Extension<ConnectInfo<std::net::SocketAddr>>>;

fn require_loopback(state: &AppState, connection: Connection) -> Result<(), ApiError> {
    let address = connection.map_or(state.config.listen, |Extension(ConnectInfo(peer))| peer);
    if !address.ip().is_loopback() {
        return Err(local_only());
    }
    Ok(())
}

fn local_only() -> ApiError {
    ApiError::new(
        "MANAGEMENT_FORBIDDEN",
        "Open the dashboard from Locall on this device",
    )
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct LaunchTicket {
    pub ticket: String,
}

/// Only the process host can mint a ticket. Neither a browser session nor a
/// previous ticket is sufficient. Tickets expire in memory on restart.
#[utoipa::path(post, path = "/api/v1/session/launch", request_body = LocalSessionRequest, responses((status = 200, body = LaunchTicket), (status = 403, body = CoreError)))]
async fn launch(
    State(state): State<AppState>,
    connection: Connection,
    ApiJson(input): ApiJson<LocalSessionRequest>,
) -> Result<Json<LaunchTicket>, ApiError> {
    require_loopback(&state, connection)?;
    Ok(Json(state.sessions.issue_ticket(&input.token).await?))
}

#[utoipa::path(post, path = "/api/v1/session/local", request_body = LocalSessionRequest, responses((status = 200, body = SessionStatus), (status = 403, body = CoreError)))]
async fn local_login(
    State(state): State<AppState>,
    auth: AuthSession,
    connection: Connection,
    headers: HeaderMap,
    ApiJson(input): ApiJson<LocalSessionRequest>,
) -> Result<Response, ApiError> {
    require_loopback(&state, connection)?;
    state.sessions.accept_local(&input.token).await?;
    let current = SessionStatus::current(&auth, &headers).await?;
    if current.local {
        return Ok(Json(current).into_response());
    }
    let mut setup = state.sessions.setup_token.lock().await;
    let administrator = match auth.backend.administrator().await? {
        Some(administrator) => administrator,
        None => auth.backend.initialize(random_secret()).await?,
    };
    *setup = None;
    SessionStatus::login(auth, &administrator, true).await
}

#[utoipa::path(get, path = "/api/v1/setup", responses((status = 200, body = SetupStatus)))]
async fn setup_status(auth: AuthSession) -> Result<Json<SetupStatus>, ApiError> {
    Ok(Json(SetupStatus {
        initialized: auth.backend.administrator().await?.is_some(),
    }))
}

#[utoipa::path(post, path = "/api/v1/setup", request_body = SetupRequest, responses((status = 200, body = SessionStatus), (status = 403, body = CoreError)))]
async fn setup(
    State(state): State<AppState>,
    auth: AuthSession,
    ApiJson(input): ApiJson<SetupRequest>,
) -> Result<Response, ApiError> {
    auth.backend.check_attempt()?;
    let mut token = state.sessions.setup_token.lock().await;
    let expected = token
        .as_deref()
        .ok_or_else(|| ApiError::new("MANAGEMENT_FORBIDDEN", "Admin account already set up"))?;
    if !matches_secret(expected, &input.setup_token) {
        return Err(ApiError::new(
            "MANAGEMENT_FORBIDDEN",
            "Invalid setup token. Check the terminal running Locall",
        ));
    }
    // Validate before the first state change; the core validates the node name itself.
    validate_new_password(&input.password)?;
    state
        .node
        .update_settings(UpdateSettings {
            node_name: Some(input.node_name),
            ..Default::default()
        })
        .await?;
    let administrator = auth.backend.initialize(input.password).await?;
    *token = None;
    SessionStatus::login(auth, &administrator, false).await
}

#[utoipa::path(get, path = "/api/v1/session", responses((status = 200, body = SessionStatus)))]
async fn session_status(
    auth: AuthSession,
    headers: HeaderMap,
) -> Result<Json<SessionStatus>, ApiError> {
    Ok(Json(SessionStatus::current(&auth, &headers).await?))
}

#[utoipa::path(post, path = "/api/v1/session", request_body = Credentials, responses((status = 200, body = SessionStatus), (status = 401, body = CoreError), (status = 429, body = CoreError)))]
async fn login(
    auth: AuthSession,
    ApiJson(input): ApiJson<Credentials>,
) -> Result<Response, ApiError> {
    auth.backend.check_attempt()?;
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
    SessionStatus::login(auth, &user, false).await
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
    mut auth: AuthSession,
    Extension(SessionStatus { local, .. }): Extension<SessionStatus>,
    ApiJson(input): ApiJson<PasswordRequest>,
) -> Result<Response, ApiError> {
    auth.backend.check_attempt()?;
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
    let administrator = auth.backend.replace_password(input.new_password).await?;
    if local {
        return SessionStatus::login(auth, &administrator, true).await;
    }
    auth.logout().await.map_err(|_| ApiError::internal())?;
    Ok(Json(SessionStatus::default()).into_response())
}
