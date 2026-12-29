use crate::{CoreError, Result};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
};

pub fn database_path(data_dir: &Path) -> PathBuf {
    data_dir.join("locall.sqlite3")
}

pub fn create_data_dir(path: &Path) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(true).create(path)
}

/// Only newly created files receive this mode. Existing identities are checked on read.
pub fn private_write_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

// SQLite derives new journal file modes from the main file. Repair existing
// files before opening the pool, including sidecars left by an unclean shutdown.
#[cfg(unix)]
fn restrict_database_files(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let metadata = match fs::symlink_metadata(&name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !metadata.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if metadata.permissions().mode() & 0o077 != 0 {
            private_write_options()
                .open(name)?
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

/// Connect to an existing node without initializing it or running migrations.
pub async fn connect(path: &Path) -> sqlx::Result<SqlitePool> {
    #[cfg(unix)]
    restrict_database_files(path)?;
    let options = SqliteConnectOptions::new()
        .filename(path)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(5));
    SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
}

pub async fn open(path: &Path) -> Result<SqlitePool> {
    if !path.exists() {
        private_write_options()
            .create_new(true)
            .open(path)
            .map_err(sqlx::Error::Io)?;
    }
    let pool = connect(path).await?;
    sqlx::migrate!().run(&pool).await.map_err(|error| {
        tracing::error!(%error, "database migration failed");
        CoreError::new(
            "STORAGE_FAILURE",
            "Database migration failed. Keep the data and check your Locall version",
        )
    })?;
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

#[cfg(unix)]
#[tokio::test]
async fn database_files_stay_private_in_an_existing_directory() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    create_data_dir(dir.path()).unwrap();
    let path = database_path(dir.path());
    let pool = open(&path).await.unwrap();
    let names = ["locall.sqlite3", "locall.sqlite3-wal", "locall.sqlite3-shm"];
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    for name in names {
        let file = dir.path().join(name);
        assert_eq!(mode(&file), 0o600);
        fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
    }
    restrict_database_files(&path).unwrap();
    for name in names {
        assert_eq!(mode(&dir.path().join(name)), 0o600);
    }
    assert_eq!(mode(dir.path()), 0o755);
    pool.close().await;
}
