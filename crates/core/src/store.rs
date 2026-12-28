use crate::{CoreError, Result};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::{
    fs::OpenOptions,
    path::{Path, PathBuf},
};

pub fn database_path(data_dir: &Path) -> PathBuf {
    data_dir.join("locall.sqlite3")
}

/// Callers choose exclusive creation, replacement or locking. Only newly created
/// files receive this mode. Existing identities are still checked when opened.
pub fn private_write_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

pub async fn open(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?;
    sqlx::migrate!().run(&pool).await.map_err(|error| {
        tracing::error!(%error, "database migration failed");
        CoreError::new(
            "STORAGE_FAILURE",
            "Database migration failed. Keep the data and check your Locall version",
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|_| {
            CoreError::new("STORAGE_FAILURE", "Could not set database file permissions")
        })?;
    }
    Ok(pool)
}

pub async fn metadata(pool: &SqlitePool, key: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT value FROM metadata WHERE key=?")
        .bind(key)
        .fetch_optional(pool)
        .await?)
}

pub async fn set_metadata(pool: &SqlitePool, key: &str, value: &str) -> Result<()> {
    sqlx::query("INSERT INTO metadata(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
        .bind(key).bind(value).execute(pool).await?;
    Ok(())
}
