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
mod sessions;
mod share_links;

pub use api::{UsedServiceView, openapi};
pub use config::ManageConfig;
pub use entries::{EntryAccess, EntryView, EntryViews};
pub use hosting::{DesktopHost, HostingState, SettingsView};
pub use measurements::{MeasurementStarted, MeasurementStatus};
pub use sessions::SESSION_HEADER;
pub use share_links::ShareOfferView;

use axum::{
    Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, Method, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower_http::{
    cors::CorsLayer,
    services::{ServeDir, ServeFile},
};

use http_error::ApiError;
use locall_core::Node;

#[derive(Clone)]
pub(crate) struct AppState {
    pub node: Node,
    sessions: Arc<sessions::Sessions>,
    pub config: ManageConfig,
    pub(crate) host_shutdown: Option<CancellationToken>,
    pub(crate) measurements: Arc<measurements::Measurements>,
}

#[derive(Clone)]
pub struct Management {
    state: AppState,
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

impl Management {
    pub async fn new(node: Node, config: ManageConfig) -> Result<Self, ManageError> {
        config.validate().map_err(ManageError::Config)?;
        Ok(Self {
            state: AppState {
                sessions: Arc::new(sessions::Sessions::new(&node).await?),
                node,
                config,
                host_shutdown: None,
                measurements: Arc::default(),
            },
        })
    }

    pub fn router(&self) -> Router {
        let config = &self.state.config;
        let origins: Vec<HeaderValue> = config
            .allowed_origins
            .iter()
            .filter_map(|origin| origin.parse().ok())
            .collect();
        let cors = CorsLayer::new()
            .allow_origin(origins)
            .allow_credentials(true)
            .expose_headers([axum::http::HeaderName::from_static(SESSION_HEADER)])
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ])
            .allow_headers([
                header::CONTENT_TYPE,
                axum::http::HeaderName::from_static(SESSION_HEADER),
                axum::http::HeaderName::from_static("x-locall-request"),
            ]);
        let web = ServeDir::new(&config.web_dir)
            .fallback(ServeFile::new(config.web_dir.join("index.html")));
        Router::new()
            .nest(
                "/api/v1",
                self.state.sessions.protect(api::routes(), config),
            )
            .fallback_service(web)
            .layer(DefaultBodyLimit::max(64 * 1024))
            .layer(middleware::from_fn_with_state(
                self.state.clone(),
                request_policy,
            ))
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
        self.state.config.listen = address;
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
        let _cleanup = self.state.sessions.cleanup_task();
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
        result.map_err(ManageError::Io)
    }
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
    let old_cookie = state.sessions.retired_cookie(&request);
    let mut response = next.run(request).await;
    if let Some(expired) = old_cookie {
        response.headers_mut().append(header::SET_COOKIE, expired);
    }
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
