//! Desktop node ownership and the files used by local management clients.
use std::{
    fs::{File, TryLockError},
    io::{self, Write},
    path::Path,
};

use anyhow::{Context, Result, bail};
use locall_core::store;
use url::Url;

const ADDRESS: &str = "management.url";
const TOKEN: &str = "local-management.token";
const LOCK: &str = "node.lock";

pub struct HostLock<'a> {
    dir: &'a Path,
    _file: File,
}

impl<'a> HostLock<'a> {
    pub fn acquire(dir: &'a Path) -> Result<Self> {
        Ok(Self::new(dir, lock_data_dir(dir)?))
    }

    pub fn try_acquire(dir: &'a Path) -> Result<Option<Self>> {
        Ok(try_lock_file(dir)?.map(|file| Self::new(dir, file)))
    }

    fn new(dir: &'a Path, file: File) -> Self {
        let owner = Self { dir, _file: file };
        // Clear files left by an interrupted process only after taking its lock.
        owner.withdraw();
        owner
    }

    pub fn publish(&self, address: &str, token: &str) -> io::Result<()> {
        write_private(&self.dir.join(TOKEN), token.as_bytes())?;
        // Clients treat the address as the readiness signal.
        write_private(&self.dir.join(ADDRESS), address.as_bytes())
    }

    fn withdraw(&self) {
        let _ = std::fs::remove_file(self.dir.join(ADDRESS));
        let _ = std::fs::remove_file(self.dir.join(TOKEN));
    }
}

impl Drop for HostLock<'_> {
    fn drop(&mut self) {
        self.withdraw();
    }
}

/// Offline initialization and recovery need exclusive access, without publishing a host.
pub fn lock_data_dir(dir: &Path) -> Result<File> {
    try_lock_file(dir)?
        .ok_or(TryLockError::WouldBlock)
        .context(tr!("runtime.locked"))
}

fn try_lock_file(directory: &Path) -> Result<Option<File>> {
    store::create_data_dir(directory).context(tr!("runtime.create"))?;
    let file = store::private_write_options()
        .create(true)
        .truncate(false)
        .read(true)
        .open(directory.join(LOCK))
        .context(tr!("runtime.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(error) => Err(error).context(tr!("runtime.locked")),
    }
}

pub fn has_lock_file(dir: &Path) -> io::Result<bool> {
    dir.join(LOCK).try_exists()
}

pub fn running(data_dir: &Path) -> Result<bool> {
    if !has_lock_file(data_dir)? {
        return Ok(false);
    }
    Ok(try_lock_file(data_dir)?.is_none())
}

pub fn ready(dir: &Path) -> bool {
    dir.join(ADDRESS).is_file()
}

pub fn token(dir: &Path) -> Result<String> {
    std::fs::read_to_string(dir.join(TOKEN)).context(tr!("auth.credentials"))
}

pub fn address(data_dir: &Path) -> Result<Url> {
    let saved = std::fs::read_to_string(data_dir.join(ADDRESS)).context(tr!("start.starting"))?;
    management_origin(&saved)
}

pub(crate) fn management_origin(value: &str) -> Result<Url> {
    let mut url = Url::parse(value.trim()).context(tr!("auth.address"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!(tr!("auth.address"));
    }
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Publish the complete file with fresh owner-only permissions, including on upgrade.
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    file.write_all(bytes)?;
    file.persist(path)?;
    Ok(())
}

#[test]
fn readiness_belongs_to_the_process_holding_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    {
        let owner = HostLock::acquire(path).unwrap();
        assert!(!ready(path));
        owner.publish("http://127.0.0.1:13131", "local").unwrap();
        assert!(running(path).unwrap());
        assert!(HostLock::try_acquire(path).unwrap().is_none());
        assert_eq!(address(path).unwrap().port(), Some(13131));
        assert_eq!(token(path).unwrap(), "local");
    }
    assert!(!ready(path));
    assert!(token(path).is_err());
}
