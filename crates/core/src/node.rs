//! Public node facade and assembly of its serialized control task.
//!
//! Each internal module implements its complete business operations on `Node`;
//! callers do not coordinate persistence, cancellation, or listener refreshes.

pub(crate) mod adapters;
pub(crate) mod addresses;
mod directory;
mod entries;
mod grants;
mod groups;
mod history;
mod listeners;
mod pairing;
pub(crate) mod programs;
mod rules;
pub(crate) mod runtime;
mod services;
pub(crate) mod settings;
mod share_links;
mod tuning;

pub(crate) use history::PairingRoute;
pub use pairing::{PairingScope, decode_invitation, verification_code};
pub use share_links::{SHARE_LINK_PREFIX, decode_share_link};

use crate::{CoreError, Result, identity, model::*, store};
use futures_util::future::BoxFuture;
use runtime::State;
use settings::read_settings;
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{RwLock, mpsc, oneshot, watch};

#[derive(Clone)]
pub struct NodeConfig {
    pub data_dir: PathBuf,
    pub name: String,
    pub secret_key: Option<[u8; 32]>,
}
impl NodeConfig {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            name: String::new(),
            secret_key: None,
        }
    }
}

#[derive(Clone)]
pub struct Node {
    pub(crate) inner: Arc<NodeInner>,
}
pub(crate) struct NodeInner {
    commands: mpsc::Sender<Operation>,
    failed: Arc<AtomicBool>,
    key: iroh::SecretKey,
    database_path: PathBuf,
    program_scan: tokio::sync::Mutex<()>,
    pub(crate) runtime: Arc<RwLock<Option<crate::transport::TransportRuntime>>>,
    pub(crate) runtime_state: watch::Receiver<RuntimeState>,
}
type Operation = Box<dyn for<'a> FnOnce(&'a mut State) -> BoxFuture<'a, ()> + Send>;

impl Node {
    pub async fn open(config: NodeConfig) -> Result<Self> {
        #[cfg(unix)]
        let existed = config.data_dir.exists();
        std::fs::create_dir_all(&config.data_dir).map_err(|_| {
            CoreError::new("STORAGE_FAILURE", "Could not create the data directory")
        })?;
        #[cfg(unix)]
        if !existed {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&config.data_dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| {
                    CoreError::new(
                        "STORAGE_FAILURE",
                        "Could not set data directory permissions",
                    )
                })?;
        }
        let database_path = store::database_path(&config.data_dir);
        let pool = store::open(&database_path).await?;
        let recorded = store::metadata(&pool, "device_id").await?;
        let key =
            identity::load_or_create(&config.data_dir, config.secret_key, recorded.as_deref())?;
        let device_id = key.public().to_string();
        store::set_metadata(&pool, "device_id", &device_id).await?;
        settings::initialize(&pool, config.name, &device_id).await?;
        let (commands, receiver) = mpsc::channel::<Operation>(128);
        let (runtime, runtime_state) = watch::channel(RuntimeState::Stopped);
        let mut state = State::new(pool, device_id, runtime);
        state.load_share_deadline().await?;
        let failed = Arc::new(AtomicBool::new(false));
        let inner = Arc::new(NodeInner {
            commands,
            failed: failed.clone(),
            key,
            database_path,
            program_scan: tokio::sync::Mutex::new(()),
            runtime: Arc::default(),
            runtime_state,
        });
        let worker = tokio::spawn(state.run(receiver, Arc::downgrade(&inner)));
        tokio::spawn(async move {
            if let Err(error) = worker.await {
                failed.store(true, Ordering::Release);
                tracing::error!(%error, "node control task failed");
            }
        });
        Ok(Self { inner })
    }

    pub fn runtime_states(&self) -> watch::Receiver<RuntimeState> {
        self.inner.runtime_state.clone()
    }

    async fn execute<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(&'a mut State) -> BoxFuture<'a, Result<T>> + Send + 'static,
    {
        let (sender, receiver) = oneshot::channel();
        let work: Operation = Box::new(move |state| {
            Box::pin(async move {
                let result = operation(state).await;
                let _ = sender.send(result);
            })
        });
        self.inner.commands.send(work).await.map_err(|_| {
            CoreError::new(
                "CORE_STOPPED",
                "The node stopped responding. Restart Locall",
            )
        })?;
        receiver.await.map_err(|_| CoreError::internal())?
    }
    pub fn secret_key(&self) -> iroh::SecretKey {
        self.inner.key.clone()
    }
    pub fn device_id(&self) -> String {
        self.inner.key.public().to_string()
    }
    pub fn database_path(&self) -> PathBuf {
        self.inner.database_path.clone()
    }
}

pub(crate) fn is_unicast(address: SocketAddr) -> bool {
    let ip = address.ip();
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    match address {
        SocketAddr::V4(address) => !address.ip().is_broadcast(),
        SocketAddr::V6(address) => {
            address.scope_id() == 0
                && address.ip().to_ipv4_mapped().is_none()
                && !address.ip().is_unicast_link_local()
        }
    }
}

pub(crate) fn valid_device_name(value: String) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 64 {
        return Err(CoreError::invalid(
            "Enter a device name with 1 to 64 characters",
        ));
    }
    Ok(value.to_owned())
}

pub(crate) fn valid_name(value: String) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 200 {
        Err(CoreError::invalid("Enter a name up to 200 bytes"))
    } else {
        Ok(value.to_owned())
    }
}
