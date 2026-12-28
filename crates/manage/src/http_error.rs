use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use locall_core::CoreError;

use crate::auth::AuthError;

pub struct ApiError(pub CoreError);

impl ApiError {
    pub fn new(code: &str, message: &str) -> Self {
        Self(CoreError::new(code, message))
    }

    pub fn internal() -> Self {
        Self(CoreError::internal())
    }
}

impl From<CoreError> for ApiError {
    fn from(error: CoreError) -> Self {
        Self(error)
    }
}

impl From<AuthError> for ApiError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::InvalidPassword => {
                Self::new("INVALID_ARGUMENT", "Use a password of 12 to 1,024 bytes")
            }
            AuthError::AlreadyInitialized => {
                Self::new("MANAGEMENT_FORBIDDEN", "Admin account already set up")
            }
            AuthError::NotInitialized => {
                Self::new("MANAGEMENT_FORBIDDEN", "Set up the admin account first")
            }
            AuthError::RateLimited => Self::new(
                "RESOURCE_LIMIT",
                "Too many sign-in attempts. Try again later",
            ),
            other => {
                tracing::error!(error = %other, "management authentication failed");
                Self::internal()
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = status_for_code(&self.0.code);
        (status, Json(self.0)).into_response()
    }
}

pub fn status_for_code(code: &str) -> StatusCode {
    match code {
        "INVALID_ARGUMENT" | "PROGRAM_UNSUPPORTED" | "SHARE_INVALID" => StatusCode::BAD_REQUEST,
        "AUTH_REQUIRED" => StatusCode::UNAUTHORIZED,
        "MANAGEMENT_FORBIDDEN"
        | "PAIR_REQUIRED"
        | "GRANT_REQUIRED"
        | "ADAPTER_REJECTED"
        | "PATH_EXCLUDED" => StatusCode::FORBIDDEN,
        "NOT_FOUND" | "MEASUREMENT_EXPIRED" | "ADAPTER_MISSING" => StatusCode::NOT_FOUND,
        "INVITE_EXPIRED" | "SHARE_EXPIRED" | "SHARE_REVOKED" | "SHARE_ENDED" | "SHARE_CLOSED" => {
            StatusCode::GONE
        }
        "INVITE_USED"
        | "SHARE_FULL"
        | "PAIRING_ENDED"
        | "PAIRING_PENDING"
        | "GRANT_STALE"
        | "SERVICE_RULE_CHANGED"
        | "ENDPOINT_CHANGED"
        | "PORT_IN_USE"
        | "ENTRY_PAUSED"
        | "SERVICE_DISABLED"
        | "PROVIDER_DISABLED"
        | "MEASUREMENT_BUSY"
        | "LINK_CHECK_BUSY"
        | "PATH_SESSION_GONE"
        | "ADAPTER_APPROVAL_REQUIRED"
        | "GROUP_CONFLICT"
        | "ADAPTER_IN_USE"
        | "ADAPTER_UNSUPPORTED"
        | "VERSION_UNSUPPORTED" => StatusCode::CONFLICT,
        "ADAPTER_SCRIPT" | "ADAPTER_SCRIPT_TIMEOUT" => StatusCode::UNPROCESSABLE_ENTITY,
        "RESOURCE_LIMIT" => StatusCode::TOO_MANY_REQUESTS,
        "PEER_UNAVAILABLE"
        | "PATH_UNAVAILABLE"
        | "UDP_NO_CANDIDATE"
        | "UDP_PROBE_TIMEOUT"
        | "PATH_RETIRED"
        | "PATH_PROBE_TIMEOUT"
        | "UDP_LINK_UNAVAILABLE"
        | "RELAY_LINK_UNAVAILABLE"
        | "TCP_LINK_UNAVAILABLE"
        | "TCP_CHANNEL_GONE"
        | "TCP_PATH_LIMIT"
        | "TCP_PATH_PENDING"
        | "TCP_NO_ADDRESS"
        | "TCP_NO_PUBLIC_CANDIDATE"
        | "TCP_DIAL_REFUSED"
        | "TCP_BIND_FAILED"
        | "TCP_DIAL_FAILED"
        | "TCP_ACCEPT_FAILED"
        | "TCP_HANDSHAKE_FAILED"
        | "TCP_VALIDATION_FAILED"
        | "EGRESS_UNAVAILABLE"
        | "CORE_STOPPED"
        | "HOST_UNAVAILABLE"
        | "IDENTITY_UNAVAILABLE"
        | "PROGRAM_SCAN_FAILED"
        | "DISCOVERY_UNAVAILABLE"
        | "LAN_UNAVAILABLE"
        | "INVITE_NOT_READY" => StatusCode::SERVICE_UNAVAILABLE,
        "CONNECT_TIMEOUT" | "TCP_SIGNAL_TIMEOUT" | "TCP_DIAL_TIMEOUT" | "TCP_HANDSHAKE_TIMEOUT" => {
            StatusCode::GATEWAY_TIMEOUT
        }
        "TARGET_UNAVAILABLE" | "TARGET_MAPPING_REQUIRED" | "ADAPTER_FETCH_FAILED" => {
            StatusCode::BAD_GATEWAY
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
