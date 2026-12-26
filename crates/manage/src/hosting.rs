use std::{path::PathBuf, sync::Arc};

use locall_core::{NetworkStatus, Settings, UpdateSettings};
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use tokio::process::Command;
use tokio::sync::Mutex;
use utoipa::ToSchema;

use crate::{AppState, http_error::ApiError};

#[derive(Serialize, Deserialize, ToSchema)]
pub struct SettingsView {
    #[serde(flatten)]
    pub settings: Settings,
    #[serde(flatten)]
    pub network: NetworkStatus,
    pub management_pending: bool,
}

impl AppState {
    pub(crate) async fn settings_view(&self, settings: Settings) -> SettingsView {
        SettingsView {
            management_pending: !self.config.native_host
                && settings.management_listen.parse().ok() != Some(self.config.listen),
            network: self.node.network_status(&settings).await,
            settings,
        }
    }

    pub(crate) async fn apply_settings(&self, input: UpdateSettings) -> Result<Settings, ApiError> {
        if let Some(listen) = &input.management_listen {
            let mut next = self.config.clone();
            next.listen = listen.parse().map_err(|_| {
                ApiError::new("INVALID_ARGUMENT", "Invalid dashboard listen address")
            })?;
            next.validate().map_err(|_| {
                ApiError::new(
                    "INVALID_ARGUMENT",
                    "Enable LAN access and configure an HTTPS certificate first",
                )
            })?;
        }
        let startup = input.start_on_boot;
        // Native startup follows the authenticated response and foreground-service promotion.
        let reconcile = input
            .keep_running
            .is_some_and(|enabled| !enabled || !self.config.native_host);
        if startup.is_some() {
            self.node.validate_settings(&input).await?;
        }
        let node = self.node.clone();
        let save = async move {
            let update = node.update_settings(input).await?;
            if reconcile {
                node.reconcile_runtime().await?;
            }
            Ok(update)
        };
        match (startup, &self.config.desktop_host) {
            (Some(enabled), Some(host)) => {
                let host = host.clone();
                // Keep registration and the corresponding save together on disconnect.
                tokio::spawn(async move {
                    let _guard = host.boot_lock.lock().await;
                    host.set_enabled(enabled).await?;
                    save.await
                })
                .await
                .map_err(|_| ApiError::internal())?
            }
            (Some(_), None) if !(self.config.native_host && cfg!(target_os = "android")) => {
                Err(ApiError::new(
                    "HOST_UNAVAILABLE",
                    "This device does not support automatic startup",
                ))
            }
            _ => save.await,
        }
    }
}

/// Coordinates the OS user service for one node.
#[derive(Clone, Debug)]
pub struct DesktopHost {
    executable: PathBuf,
    data_dir: PathBuf,
    web_dir: PathBuf,
    config_file: Option<PathBuf>,
    name: String,
    boot_lock: Arc<Mutex<()>>,
}

#[derive(Serialize, ToSchema)]
pub struct HostingState {
    pub supported: bool,
    pub enabled: bool,
    pub reason: Option<String>,
}

impl DesktopHost {
    pub fn new(
        executable: PathBuf,
        data_dir: PathBuf,
        web_dir: PathBuf,
        config_file: Option<PathBuf>,
        primary: bool,
    ) -> Self {
        let name = if primary {
            "locall".into()
        } else {
            let hash = blake3::hash(data_dir.as_os_str().as_encoded_bytes()).to_hex();
            format!("locall-{}", &hash[..12])
        };
        Self {
            executable,
            data_dir,
            web_dir,
            config_file,
            name,
            boot_lock: Arc::default(),
        }
    }

    pub async fn status(&self) -> Result<HostingState, ApiError> {
        let _guard = self.boot_lock.lock().await;
        let supported = self.supported().await;
        Ok(HostingState {
            supported,
            enabled: supported && self.boot_enabled().await?,
            reason: (!supported)
                .then(|| "The system service manager is unavailable in this session".into()),
        })
    }

    async fn boot_enabled(&self) -> Result<bool, ApiError> {
        self.action(if cfg!(windows) {
            "BootStatus"
        } else {
            "boot-status"
        })
        .await
    }

    async fn set_enabled(&self, enabled: bool) -> Result<(), ApiError> {
        if !self.supported().await {
            return Err(ApiError::new(
                "HOST_UNAVAILABLE",
                "Cannot set automatic startup in this session",
            ));
        }
        let action = match (cfg!(windows), enabled) {
            (true, true) => "RegisterBoot",
            (true, false) => "UnregisterBoot",
            (false, true) => "enable-boot",
            (false, false) => "disable-boot",
        };
        let result = self.action(action).await;
        // A supervisor can change registration even when the command reports an error.
        let actual = self.boot_enabled().await?;
        if result.is_err() || actual != enabled {
            return Err(ApiError::new(
                "HOST_UNAVAILABLE",
                if actual {
                    "Could not change auto-start. It is currently on"
                } else {
                    "Could not change auto-start. It is currently off"
                },
            ));
        }
        Ok(())
    }

    /// Returns false when the current session has no system supervisor.
    pub async fn start(&self) -> Result<bool, ApiError> {
        if !self.supported().await {
            return Ok(false);
        }
        self.action(if cfg!(windows) {
            "StartNode"
        } else {
            "start-node"
        })
        .await?;
        Ok(true)
    }

    /// Cancel a scheduled recovery or stop an active system job.
    pub async fn stop(&self) -> Result<(), ApiError> {
        if self.supported().await {
            self.action(if cfg!(windows) {
                "StopNode"
            } else {
                "stop-node"
            })
            .await?;
        }
        Ok(())
    }

    async fn supported(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            return run(
                Command::new("systemctl").args(["--user", "show-environment"]),
                false,
            )
            .await
            .is_ok();
        }
        #[cfg(target_os = "macos")]
        {
            return self.action("supported").await.is_ok();
        }
        #[cfg(target_os = "windows")]
        {
            true
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            false
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    async fn action(&self, action: &str) -> Result<bool, ApiError> {
        #[cfg(target_os = "linux")]
        let (file, source) = (
            "host-service.sh",
            include_str!("../../../packaging/linux/service.sh"),
        );
        #[cfg(target_os = "macos")]
        let (file, source) = (
            "host-service.sh",
            include_str!("../../../packaging/macos/service.sh"),
        );
        #[cfg(target_os = "windows")]
        let (file, source) = (
            "host-service.ps1",
            include_str!("../../../packaging/windows/service.ps1"),
        );
        let script = self.data_dir.join(file);
        if !tokio::fs::read(&script)
            .await
            .is_ok_and(|current| current == source.as_bytes())
        {
            tokio::fs::write(&script, source)
                .await
                .map_err(|_| ApiError::internal())?;
        }
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("bash");
            command
                .arg(script)
                .arg(action)
                .arg(&self.executable)
                .arg(&self.web_dir)
                .arg(
                    self.config_file
                        .as_deref()
                        .unwrap_or(std::path::Path::new("")),
                )
                .arg(&self.data_dir);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("powershell.exe");
            command
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(script)
                .arg("-Action")
                .arg(action)
                .arg("-Executable")
                .arg(&self.executable)
                .arg("-DataDir")
                .arg(&self.data_dir)
                .arg("-WebDir")
                .arg(&self.web_dir)
                .creation_flags(0x0800_0000);
            if let Some(config) = &self.config_file {
                command.arg("-Config").arg(config);
            }
            command
        };
        run(
            command.env("LOCALL_UNIT_NAME", &self.name),
            matches!(action, "BootStatus" | "boot-status"),
        )
        .await
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    async fn action(&self, _action: &str) -> Result<bool, ApiError> {
        Err(ApiError::new(
            "HOST_UNAVAILABLE",
            "The operating system manages this app’s lifecycle",
        ))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
async fn run(command: &mut Command, boot_query: bool) -> Result<bool, ApiError> {
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        command.kill_on_drop(true).output(),
    )
    .await;
    match result {
        Ok(Ok(output)) if output.status.success() => Ok(true),
        // BootStatus scripts use 1 for disabled. systemctl also reports 4 for a missing unit.
        Ok(Ok(output))
            if boot_query
                && ((output.status.code() == Some(1) && output.stderr.is_empty())
                    || (cfg!(target_os = "linux") && output.status.code() == Some(4))) =>
        {
            Ok(false)
        }
        Ok(Ok(output)) => {
            let error = String::from_utf8_lossy(&output.stderr);
            let message = error.trim();
            Err(ApiError::new(
                "HOST_UNAVAILABLE",
                if message.is_empty() {
                    "The system service command did not complete"
                } else {
                    message
                },
            ))
        }
        Ok(Err(error)) => Err(ApiError::new(
            "HOST_UNAVAILABLE",
            &format!("Could not start the system service: {error}"),
        )),
        Err(_) => Err(ApiError::new(
            "HOST_UNAVAILABLE",
            "System service command timed out",
        )),
    }
}
