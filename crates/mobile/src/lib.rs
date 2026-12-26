//! A process-owned native host. Business operations use the shared management HTTP.
mod protected_identity;

use locall_core::{CoreError, Node, NodeConfig, RuntimeState, UpdateSettings};
use locall_manage::{ManageConfig, Management};
use std::{path::PathBuf, sync::Arc};
use tokio::{sync::Mutex, task::JoinHandle};
use tokio_util::sync::CancellationToken;

uniffi::setup_scaffolding!();

#[derive(Debug, Clone, uniffi::Record)]
pub struct HostFailure {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct HostInfo {
    pub management_url: Option<String>,
    pub state: String,
    pub lan_discovery_active: bool,
    /// Local management credential delivered only to the trusted native host.
    pub setup_token: Option<String>,
    pub last_error: Option<HostFailure>,
}

/// Per-socket network selection uses the host's handles. No process-wide bind.
#[derive(uniffi::Record)]
pub struct HostNetwork {
    pub device: String,
    pub handle: u64,
    pub kind: HostNetworkKind,
    pub dns: Vec<String>,
    pub preferred: bool,
}

#[derive(uniffi::Enum)]
pub enum HostNetworkKind {
    Wifi,
    Ethernet,
    Cellular,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum HostError {
    #[error("{code}: {reason}")]
    Failure { code: String, reason: String },
}
impl From<CoreError> for HostError {
    fn from(value: CoreError) -> Self {
        Self::Failure {
            code: value.code,
            reason: value.message,
        }
    }
}
impl HostError {
    fn management() -> Self {
        Self::Failure {
            code: "HOST_UNAVAILABLE".into(),
            reason: "Could not start the dashboard. Check app permissions and restart the app"
                .into(),
        }
    }
}

#[derive(uniffi::Object)]
pub struct MobileHost {
    directory: PathBuf,
    default_name: String,
    running: Mutex<Option<RunningHost>>,
}
struct RunningHost {
    node: Node,
    management_url: String,
    management: Management,
    _management_shutdown: CancellationToken,
    management_task: JoinHandle<Result<(), locall_manage::ManageError>>,
}

#[uniffi::export(async_runtime = "tokio")]
impl MobileHost {
    /// Called only by native code using its private application data directory.
    #[uniffi::constructor]
    pub fn new(data_dir: String, default_name: String) -> Arc<Self> {
        Arc::new(Self {
            directory: PathBuf::from(data_dir),
            default_name,
            running: Mutex::new(None),
        })
    }

    pub fn set_networks(&self, networks: Vec<HostNetwork>) {
        #[cfg(target_os = "android")]
        {
            use locall_core::{
                InterfaceKind,
                network::{AndroidNetwork, set_android_networks},
            };
            let records = networks
                .into_iter()
                .map(|network| AndroidNetwork {
                    device: network.device,
                    handle: network.handle,
                    kind: match network.kind {
                        HostNetworkKind::Wifi => InterfaceKind::Wifi,
                        HostNetworkKind::Ethernet => InterfaceKind::Ethernet,
                        HostNetworkKind::Cellular => InterfaceKind::Cellular,
                    },
                    dns: network
                        .dns
                        .into_iter()
                        .filter_map(|ip| ip.parse().ok())
                        .collect(),
                    preferred: network.preferred,
                })
                .collect();
            set_android_networks(records);
        }
        #[cfg(not(target_os = "android"))]
        let _ = networks;
    }

    /// Opens process-owned management. Android promotes its Service before resume.
    pub async fn initialize(&self) -> Result<HostInfo, HostError> {
        let mut running = self.running.lock().await;
        if running.is_none() {
            let directory = self.directory.clone();
            let secret_key =
                tokio::task::spawn_blocking(move || protected_identity::load(&directory))
                    .await
                    .map_err(|_| HostError::management())??;
            let node = Node::open(NodeConfig {
                data_dir: self.directory.clone(),
                name: self.default_name.trim().chars().take(64).collect(),
                secret_key,
            })
            .await?;
            let config = ManageConfig {
                listen: "127.0.0.1:0".parse().expect("literal loopback address"),
                allowed_origins: vec!["capacitor://localhost".into(), "https://localhost".into()],
                // Mobile serves the bundled Capacitor resources; this listener exposes HTTP.
                web_dir: self.directory.join("web"),
                native_host: true,
                ..ManageConfig::default()
            };
            let management = Management::new(node.clone(), config)
                .await
                .map_err(|_| HostError::management())?;
            let shutdown = CancellationToken::new();
            let (address, task) = management
                .clone()
                .bind(shutdown.clone())
                .await
                .map_err(|_| HostError::management())?;
            *running = Some(RunningHost {
                node,
                management_url: format!("http://{address}"),
                management,
                _management_shutdown: shutdown,
                management_task: task,
            });
        }
        running.as_ref().expect("host was initialized").info().await
    }

    /// Enables the saved keep-running preference and starts forwarding.
    pub async fn start(&self) -> Result<HostInfo, HostError> {
        self.initialize().await?;
        let running = self.running.lock().await;
        let host = running.as_ref().expect("host was initialized");
        // Keep management alive when forwarding fails, so its settings can be repaired.
        let _ = host.node.set_keep_running(true).await;
        host.info().await
    }

    /// Disables keep-running while retaining management.
    pub async fn stop(&self) -> Result<HostInfo, HostError> {
        self.initialize().await?;
        let running = self.running.lock().await;
        let host = running.as_ref().expect("host was initialized");
        host.node.set_keep_running(false).await?;
        host.info().await
    }

    /// Applies saved intent after native startup or an allowed lifecycle recovery.
    pub async fn resume(&self) -> Result<HostInfo, HostError> {
        self.initialize().await?;
        let running = self.running.lock().await;
        let host = running.as_ref().expect("host was initialized");
        let _ = host.node.reconcile_runtime().await;
        host.node.network_changed().await;
        host.info().await
    }

    /// A native connectivity hint never starts a stopped host or changes saved intent.
    pub async fn network_changed(&self) {
        let node = self
            .running
            .lock()
            .await
            .as_ref()
            .map(|host| host.node.clone());
        if let Some(node) = node {
            node.network_changed().await;
        }
    }

    pub async fn start_on_boot(&self) -> Result<bool, HostError> {
        self.initialize().await?;
        let running = self.running.lock().await;
        Ok(running
            .as_ref()
            .expect("host was initialized")
            .node
            .settings()
            .await?
            .start_on_boot)
    }

    pub async fn set_start_on_boot(&self, enabled: bool) -> Result<bool, HostError> {
        self.initialize().await?;
        let running = self.running.lock().await;
        let node = &running.as_ref().expect("host was initialized").node;
        node.update_settings(UpdateSettings {
            start_on_boot: Some(enabled),
            ..Default::default()
        })
        .await?;
        Ok(node.settings().await?.start_on_boot)
    }

    pub async fn status(&self) -> Result<HostInfo, HostError> {
        let running = self.running.lock().await;
        match running.as_ref() {
            Some(host) => host.info().await,
            None => Ok(stopped()),
        }
    }
}

impl RunningHost {
    async fn info(&self) -> Result<HostInfo, HostError> {
        let state = self.node.snapshot().await?;
        let error = if self.management_task.is_finished() {
            Some(HostFailure {
                code: "HOST_UNAVAILABLE".into(),
                message: "The dashboard stopped. Reopen Locall".into(),
            })
        } else {
            state.last_error.map(|error| HostFailure {
                code: error.code,
                message: error.message,
            })
        };
        Ok(HostInfo {
            management_url: Some(self.management_url.clone()),
            lan_discovery_active: self.node.lan_discovery_active().await,
            state: match state.runtime {
                RuntimeState::Stopped => "stopped",
                RuntimeState::Starting => "starting",
                RuntimeState::Running => "running",
                RuntimeState::Stopping => "stopping",
                RuntimeState::Failed => "failed",
            }
            .into(),
            setup_token: Some(self.management.local_token()),
            last_error: error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn local_management_survives_stop_and_saved_intent_survives_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let data_dir = directory.path().to_string_lossy().into_owned();
        let host = MobileHost::new(data_dir.clone(), "测试手机".into());
        let first = host.initialize().await.unwrap();
        {
            let running = host.running.lock().await;
            let node = &running.as_ref().unwrap().node;
            assert_eq!(node.settings().await.unwrap().node_name, "测试手机");
            node.update_settings(locall_core::UpdateSettings {
                node_name: Some("常用手机".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        }
        assert_eq!(first.state, "stopped");
        assert!(first.setup_token.is_some());
        assert!(host.set_start_on_boot(true).await.unwrap());
        host.stop().await.unwrap();
        let reloaded = host.resume().await.unwrap();
        assert_eq!(reloaded.state, "stopped");
        assert_eq!(reloaded.management_url, first.management_url);
        assert_eq!(reloaded.setup_token, first.setup_token);
        assert_eq!(host.status().await.unwrap().setup_token, first.setup_token);

        let body = serde_json::json!({
            "token": first.setup_token
        })
        .to_string();
        let address = first.management_url.unwrap();
        let address = address.strip_prefix("http://").unwrap();
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(format!(
            "POST /api/v1/session/local HTTP/1.1\r\nHost: {address}\r\nX-Locall-Request: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"));
        assert_eq!(
            host.initialize().await.unwrap().setup_token,
            first.setup_token
        );

        let reopened = MobileHost::new(data_dir, "另一系统名称".into());
        let resumed = reopened.resume().await.unwrap();
        assert_eq!(resumed.state, "stopped");
        assert_eq!(resumed.setup_token, first.setup_token);
        assert!(reopened.start_on_boot().await.unwrap());
        assert_eq!(
            reopened
                .running
                .lock()
                .await
                .as_ref()
                .unwrap()
                .node
                .settings()
                .await
                .unwrap()
                .node_name,
            "常用手机"
        );
    }
}
fn stopped() -> HostInfo {
    HostInfo {
        management_url: None,
        lan_discovery_active: false,
        state: "stopped".into(),
        setup_token: None,
        last_error: None,
    }
}

/// The sole JNI shim only forwards application context to the maintained store.
/// All host calls and data records are generated by UniFFI.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_fun_eztools_locall_NodeHostRuntime_initializeContext(
    env: jni::JNIEnv<'_>,
    class: jni::objects::JObject<'_>,
    context: jni::objects::JObject<'_>,
) {
    android_native_keyring_store::Java_io_crates_keyring_Keyring_00024Companion_initializeNdkContext(env, class, context);
}
