use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CoreError {
    pub code: String,
    pub message: String,
}

impl CoreError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("INVALID_ARGUMENT", message)
    }
    pub(crate) fn port_in_use() -> Self {
        Self::new("PORT_IN_USE", "Local port already in use")
    }
    pub(crate) fn provider_disabled() -> Self {
        Self::new("PROVIDER_DISABLED", "The provider disabled this service")
    }
    pub(crate) fn service_disabled() -> Self {
        Self::new(
            "SERVICE_DISABLED",
            "Enable this service on this device first",
        )
    }
    pub(crate) fn endpoint_changed() -> Self {
        Self::new(
            "ENDPOINT_CHANGED",
            "The shared target changed. Reconnect to the service",
        )
    }
    pub fn not_found() -> Self {
        Self::new("NOT_FOUND", "Item not found")
    }
    pub fn internal() -> Self {
        Self::new(
            "INTERNAL_ERROR",
            "Could not complete the operation. Refresh and try again",
        )
    }
    pub fn storage(error: sqlx::Error) -> Self {
        tracing::error!(error = %error, "database operation failed");
        Self::new(
            "STORAGE_FAILURE",
            "Database operation failed. Check the data directory and restart Locall",
        )
    }
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for CoreError {}
impl From<sqlx::Error> for CoreError {
    fn from(value: sqlx::Error) -> Self {
        Self::storage(value)
    }
}
