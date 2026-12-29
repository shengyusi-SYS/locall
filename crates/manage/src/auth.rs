use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use axum_login::{AuthUser, AuthnBackend, UserId};
use serde::Deserialize;
use sqlx::{Row, SqlitePool};
use std::{num::NonZeroU32, sync::Arc};

pub const MAX_PASSWORD_BYTES: usize = 1024;

pub fn validate_new_password(password: &str) -> Result<(), AuthError> {
    if (12..=MAX_PASSWORD_BYTES).contains(&password.len()) {
        Ok(())
    } else {
        Err(AuthError::InvalidPassword)
    }
}

/// The password hash is intentionally never serialized or included in Debug output.
#[derive(Clone)]
pub struct Administrator {
    password_hash: String,
}

impl std::fmt::Debug for Administrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Administrator").field("id", &1).finish()
    }
}

impl AuthUser for Administrator {
    type Id = i64;

    fn id(&self) -> Self::Id {
        1
    }

    fn session_auth_hash(&self) -> &[u8] {
        self.password_hash.as_bytes()
    }
}

#[derive(Clone, Deserialize, utoipa::ToSchema)]
pub struct Credentials {
    pub password: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("management storage is unavailable")]
    Storage(#[from] sqlx::Error),
    #[error("password hashing failed")]
    PasswordHash,
    #[error("password worker failed")]
    Worker(#[from] tokio::task::JoinError),
    #[error("administrator already initialized")]
    AlreadyInitialized,
    #[error("administrator has not been initialized")]
    NotInitialized,
    #[error("password must contain between 12 and 1024 bytes")]
    InvalidPassword,
    #[error("too many authentication attempts; try again later")]
    RateLimited,
}

#[derive(Clone, Debug)]
pub struct Backend {
    pool: SqlitePool,
    attempts: Arc<governor::DefaultDirectRateLimiter>,
}

pub type AuthSession = axum_login::AuthSession<Backend>;

impl Backend {
    pub fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            attempts: Arc::new(governor::RateLimiter::direct(governor::Quota::per_minute(
                NonZeroU32::new(12).expect("nonzero quota"),
            ))),
        }
    }

    pub fn check_attempt(&self) -> Result<(), AuthError> {
        self.attempts.check().map_err(|_| AuthError::RateLimited)
    }

    pub async fn administrator(&self) -> Result<Option<Administrator>, AuthError> {
        let row = sqlx::query("SELECT password_hash FROM manage_admin WHERE id = 1")
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|row| Administrator {
            password_hash: row.get("password_hash"),
        }))
    }

    pub async fn initialize(&self, password: String) -> Result<Administrator, AuthError> {
        let password_hash = hash_password(password).await?;
        let result = sqlx::query(
            "INSERT INTO manage_admin (id, password_hash, updated_at) VALUES (1, ?, ?) ON CONFLICT(id) DO NOTHING",
        )
        .bind(&password_hash)
        .bind(locall_core::model::now_ms())
        .execute(&self.pool)
        .await?;
        if result.rows_affected() != 1 {
            return Err(AuthError::AlreadyInitialized);
        }
        Ok(Administrator { password_hash })
    }

    /// Used by an authenticated password change or an explicitly local recovery command.
    /// axum-login compares session_auth_hash on every request, invalidating old sessions.
    pub async fn replace_password(&self, password: String) -> Result<Administrator, AuthError> {
        let password_hash = hash_password(password).await?;
        let result =
            sqlx::query("UPDATE manage_admin SET password_hash = ?, updated_at = ? WHERE id = 1")
                .bind(&password_hash)
                .bind(locall_core::model::now_ms())
                .execute(&self.pool)
                .await?;
        if result.rows_affected() != 1 {
            return Err(AuthError::NotInitialized);
        }
        Ok(Administrator { password_hash })
    }
}

impl AuthnBackend for Backend {
    type User = Administrator;
    type Credentials = Credentials;
    type Error = AuthError;

    async fn authenticate(
        &self,
        credentials: Self::Credentials,
    ) -> Result<Option<Self::User>, Self::Error> {
        // Bound work before invoking the password hasher, including unauthenticated input.
        if credentials.password.len() > MAX_PASSWORD_BYTES {
            return Ok(None);
        }
        let Some(user) = self.administrator().await? else {
            return Ok(None);
        };
        let hash = user.password_hash.clone();
        let valid = tokio::task::spawn_blocking(move || {
            let parsed = PasswordHash::new(&hash).map_err(|_| AuthError::PasswordHash)?;
            match Argon2::default().verify_password(credentials.password.as_bytes(), &parsed) {
                Ok(()) => Ok(true),
                Err(argon2::password_hash::Error::Password) => Ok(false),
                Err(_) => Err(AuthError::PasswordHash),
            }
        })
        .await??;
        Ok(valid.then_some(user))
    }

    async fn get_user(&self, user_id: &UserId<Self>) -> Result<Option<Self::User>, Self::Error> {
        if *user_id != 1 {
            return Ok(None);
        }
        self.administrator().await
    }
}

pub async fn hash_password(password: String) -> Result<String, AuthError> {
    validate_new_password(&password)?;
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|_| AuthError::PasswordHash)
    })
    .await?
}
