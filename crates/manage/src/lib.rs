mod adapters;
mod api;
pub mod auth;
pub mod config;
mod diagnostics;
mod entries;
mod hosting;
mod http_error;
mod measurements;
mod program_icons;
mod share_links;

pub use api::openapi;
pub use config::ManageConfig;
pub use entries::{EntryAccess, EntryView, EntryViews};
pub use hosting::{DesktopHost, SettingsView};
pub use measurements::{MeasurementStarted, MeasurementStatus};

use axum::{
    Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, Method, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use axum_login::AuthManagerLayerBuilder;
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{path::Path, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tower_http::{
    cors::CorsLayer,
    services::{ServeDir, ServeFile},
};
use tower_sessions::{ExpiredDeletion, Expiry, SessionManagerLayer, cookie::SameSite};
use tower_sessions_sqlx_store::SqliteStore;

use auth::{AuthSession, Backend};
use http_error::ApiError;
use locall_core::Node;

#[derive(Clone)]
pub(crate) struct AppState {
    pub node: Node,
    pub auth: Backend,
    pub setup_token: Arc<Mutex<Option<String>>>,
    pub local_token: Arc<String>,
    pub config: ManageConfig,
    pub(crate) host_shutdown: Option<CancellationToken>,
    pub(crate) measurements: Arc<measurements::Measurements>,
}

#[derive(Clone)]
pub struct Management {
    state: AppState,
    store: SqliteStore,
}

#[derive(Debug, thiserror::Error)]
pub enum ManageError {
    #[error("{0}")]
    Config(String),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Auth(#[from] auth::AuthError),
    #[error("session store initialization failed: {0}")]
    Sessions(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("management task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

pub async fn management_pool(database_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(database_path)
                .foreign_keys(true)
                .busy_timeout(Duration::from_secs(5)),
        )
        .await
}

impl Management {
    pub async fn new(node: Node, config: ManageConfig) -> Result<Self, ManageError> {
        config.validate().map_err(ManageError::Config)?;
        let pool = management_pool(&node.database_path()).await?;
        let auth = Backend::new(pool.clone());
        let setup_token = if auth.administrator().await?.is_none() {
            Some(random_setup_token())
        } else {
            None
        };
        let store = SqliteStore::new(pool);
        store
            .migrate()
            .await
            .map_err(|error| ManageError::Sessions(error.to_string()))?;
        let local_token = Arc::new(load_local_token(&node.database_path())?);
        Ok(Self {
            state: AppState {
                node,
                auth,
                setup_token: Arc::new(Mutex::new(setup_token)),
                local_token,
                config,
                host_shutdown: None,
                measurements: Arc::default(),
            },
            store,
        })
    }

    /// Only the process host receives this value, never GET /setup or diagnostic output.
    pub async fn setup_token(&self) -> Option<String> {
        self.state.setup_token.lock().await.clone()
    }

    pub fn local_token(&self) -> String {
        self.state.local_token.as_ref().clone()
    }

    pub fn router(&self) -> Router {
        let config = &self.state.config;
        let session_layer = SessionManagerLayer::new(self.store.clone())
            .with_name(format!(
                "locall_{}",
                self.state
                    .node
                    .device_id()
                    .chars()
                    .take(12)
                    .collect::<String>()
            ))
            .with_secure(config.is_https())
            .with_http_only(true)
            .with_same_site(SameSite::Lax)
            .with_expiry(Expiry::OnInactivity(time::Duration::hours(
                config.session_hours.into(),
            )));
        let auth_layer =
            AuthManagerLayerBuilder::new(self.state.auth.clone(), session_layer).build();
        let origins: Vec<HeaderValue> = config
            .allowed_origins
            .iter()
            .filter_map(|origin| origin.parse().ok())
            .collect();
        let cors = CorsLayer::new()
            .allow_origin(origins)
            .allow_credentials(true)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ])
            .allow_headers([
                header::CONTENT_TYPE,
                axum::http::HeaderName::from_static("x-locall-request"),
            ]);
        let web = ServeDir::new(&config.web_dir)
            .fallback(ServeFile::new(config.web_dir.join("index.html")));
        Router::new()
            .nest("/api/v1", api::routes())
            .fallback_service(web)
            .layer(DefaultBodyLimit::max(64 * 1024))
            .layer(middleware::from_fn_with_state(
                self.state.clone(),
                request_policy,
            ))
            .layer(auth_layer)
            .layer(cors)
            .with_state(self.state.clone())
    }

    /// Binds before returning, including port zero for an embedded mobile host.
    /// The returned task owns only management HTTP, never the node's forwarding lifecycle.
    pub async fn bind(
        mut self,
        shutdown: CancellationToken,
    ) -> Result<
        (
            std::net::SocketAddr,
            tokio::task::JoinHandle<Result<(), ManageError>>,
        ),
        ManageError,
    > {
        let config = &self.state.config;
        let tls = if let (Some(certificate), Some(private_key)) =
            (&config.tls_certificate, &config.tls_private_key)
        {
            // iroh and axum-server may enable different providers. Pick one explicitly;
            // an already installed application provider remains valid and is retained.
            let _ = rustls::crypto::ring::default_provider().install_default();
            Some(
                axum_server::tls_rustls::RustlsConfig::from_pem_file(certificate, private_key)
                    .await?,
            )
        } else {
            None
        };
        let listener = std::net::TcpListener::bind(config.listen)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        if self.state.config.desktop_host.is_some() {
            self.state.host_shutdown = Some(shutdown.clone());
        }
        let task = tokio::spawn(self.serve_bound(listener, tls, shutdown));
        Ok((address, task))
    }

    pub async fn serve(self, shutdown: CancellationToken) -> Result<(), ManageError> {
        let (_, task) = self.bind(shutdown).await?;
        task.await?
    }

    async fn serve_bound(
        self,
        listener: std::net::TcpListener,
        tls: Option<axum_server::tls_rustls::RustlsConfig>,
        shutdown: CancellationToken,
    ) -> Result<(), ManageError> {
        let config = self.state.config.clone();
        let router = self.router();
        let cleanup = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(
            self.store
                .clone()
                .continuously_delete_expired(Duration::from_secs(60)),
        ));
        let result = if let Some(tls) = tls {
            let handle = axum_server::Handle::new();
            let shutdown_handle = handle.clone();
            let grace = config.shutdown_grace();
            let shutdown_task = tokio::spawn(async move {
                shutdown.cancelled().await;
                shutdown_handle.graceful_shutdown(Some(grace));
            });
            let result = axum_server::from_tcp_rustls(listener, tls)?
                .handle(handle)
                .serve(router.into_make_service_with_connect_info::<std::net::SocketAddr>())
                .await;
            shutdown_task.abort();
            result
        } else {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
        };
        cleanup.abort();
        let _ = cleanup.await;
        result.map_err(ManageError::Io)
    }
}

fn random_setup_token() -> String {
    rand::random::<[u8; 32]>()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn load_local_token(database: &Path) -> Result<String, ManageError> {
    use std::io::Write;
    let path = database.with_file_name("local-management.token");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(mut file) => {
            let token = random_setup_token();
            file.write_all(token.as_bytes())?;
            Ok(token)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let token = std::fs::read_to_string(path)?;
            if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(ManageError::Config(
                    "Local management credentials unavailable. Check the data directory".into(),
                ));
            }
            Ok(token)
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn matches_setup_token(expected: &str, provided: &str) -> bool {
    expected.as_bytes().ct_eq(provided.as_bytes()).into()
}

pub(crate) async fn require_admin(auth: AuthSession, request: Request, next: Next) -> Response {
    if auth.user.is_none() {
        return ApiError::new("AUTH_REQUIRED", "Sign in to this device").into_response();
    }
    next.run(request).await
}

async fn request_policy(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if request.uri().path().starts_with("/api/") {
        if !matches!(
            *request.method(),
            Method::GET | Method::HEAD | Method::OPTIONS
        ) && request
            .headers()
            .get("x-locall-request")
            .and_then(|v| v.to_str().ok())
            != Some("1")
        {
            return ApiError::new(
                "MANAGEMENT_FORBIDDEN",
                "Write requests require the X-Locall-Request header",
            )
            .into_response();
        }
        if let Some(origin) = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
        {
            let scheme = if state.config.is_https() {
                "https"
            } else {
                "http"
            };
            let same_origin = request
                .headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|host| origin == format!("{scheme}://{host}"));
            if !same_origin
                && !state
                    .config
                    .allowed_origins
                    .iter()
                    .any(|allowed| allowed == origin)
            {
                return ApiError::new(
                    "MANAGEMENT_FORBIDDEN",
                    "This page cannot manage the current device",
                )
                .into_response();
            }
        }
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    response
}
