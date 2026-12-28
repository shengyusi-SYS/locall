//! The desktop entry point reuses the node process and passes invitations to its WebUI.
use std::{
    fs::{File, OpenOptions, TryLockError},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use locall_manage::{DesktopHost, ManageConfig};
use reqwest::Method;
use serde_json::{Value, json};
use url::{Url, form_urlencoded};

use crate::{
    cli,
    control::{Control, Options},
};

pub async fn open(
    data_dir: &Path,
    config: Option<&Path>,
    web_dir: Option<&Path>,
    uri: Option<&str>,
) -> Result<()> {
    let invitation = invitation(uri)?;
    let url = start(data_dir, config, web_dir).await?;
    let url = launcher_url(url.as_str(), invitation)?;
    webbrowser::open(url.as_str()).map_err(|_| anyhow::anyhow!(tr!("start.browser")))
}

pub async fn start(data_dir: &Path, config: Option<&Path>, web_dir: Option<&Path>) -> Result<Url> {
    if let Some(lock) = try_lock_data_dir(data_dir)? {
        // Clear a previous process's address while we still own its process lock.
        let _ = std::fs::remove_file(data_dir.join("management.url"));
        let saved_config = data_dir.join("host-config.json");
        let config = config.or_else(|| saved_config.is_file().then_some(saved_config.as_path()));
        let saved_web_dir = if web_dir.is_none() {
            config
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice::<ManageConfig>(&bytes).ok())
                .map(|config| config.web_dir)
        } else {
            None
        };
        let web_dir = web_dir
            .map(Path::to_path_buf)
            .or(saved_web_dir)
            .unwrap_or_else(super::default_web_dir);
        let host = desktop_host(data_dir, config, &web_dir)?;
        drop(lock);
        if !host.start().await.map_err(|error| error.0)? {
            spawn_detached(data_dir, config)?;
        }
    }

    // Management writes the launch address once its listener is bound.
    for _ in 0..200 {
        if let Ok(saved) = std::fs::read_to_string(data_dir.join("management.url"))
            && let Ok(url) = launcher_url(saved.trim(), None)
        {
            return Ok(url);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!(tr!(
        "start.timeout",
        path = data_dir.join("launcher.log").display()
    ))
}

pub fn desktop_host(data_dir: &Path, config: Option<&Path>, web_dir: &Path) -> Result<DesktopHost> {
    let data_dir = data_dir.canonicalize()?;
    let primary = super::default_data_dir()
        .canonicalize()
        .is_ok_and(|path| path == data_dir);
    Ok(DesktopHost::new(
        std::env::current_exe()?,
        data_dir,
        std::path::absolute(web_dir)?,
        config.map(Path::canonicalize).transpose()?,
        primary,
    ))
}

fn spawn_detached(data_dir: &Path, config: Option<&Path>) -> Result<()> {
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("launcher.log"))
        .context(tr!("runtime.launchLog"))?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--data-dir")
        .arg(std::fs::canonicalize(data_dir)?);
    if let Some(config) = config {
        command.arg("--config").arg(std::fs::canonicalize(config)?);
    }
    command.arg("run");
    #[cfg(target_os = "linux")]
    command.arg("--desktop");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    command.spawn().context(tr!("runtime.local"))?;
    Ok(())
}

pub fn lock_data_dir(directory: &Path) -> Result<File> {
    try_lock_data_dir(directory)?
        .ok_or(TryLockError::WouldBlock)
        .context(tr!("runtime.locked"))
}

pub fn try_lock_data_dir(directory: &Path) -> Result<Option<File>> {
    #[cfg(unix)]
    let existed = directory.exists();
    std::fs::create_dir_all(directory).context(tr!("runtime.create"))?;
    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let file = locall_core::store::private_write_options()
        .create(true)
        .truncate(false)
        .read(true)
        .open(directory.join("node.lock"))
        .context(tr!("runtime.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(error) => Err(error).context(tr!("runtime.locked")),
    }
}

pub fn running(data_dir: &Path) -> Result<bool> {
    if !data_dir.join("node.lock").try_exists()? {
        return Ok(false);
    }
    Ok(try_lock_data_dir(data_dir)?.is_none())
}

pub async fn stop(data_dir: &Path, options: &Options) -> Result<()> {
    if options.url.is_some() {
        bail!(tr!("start.stopLocal"));
    }
    if !data_dir.join("node.lock").try_exists()? {
        return Ok(());
    }
    if running(data_dir)?
        && let Ok(control) = Control::connect(data_dir, options).await
    {
        if control
            .send(Method::POST, &["host", "stop"], &())
            .await
            .is_ok()
        {
            wait_stopped(data_dir).await?;
        } else {
            control.logout().await;
        }
    }
    desktop_host(data_dir, None, &super::default_web_dir())?
        .stop()
        .await
        .map_err(|error| error.0)?;
    wait_stopped(data_dir).await
}

async fn wait_stopped(data_dir: &Path) -> Result<()> {
    for _ in 0..100 {
        if !running(data_dir)? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!(tr!("start.alive"))
}

pub async fn status(data_dir: &Path, options: &Options) -> Result<()> {
    if options.url.is_none() {
        if !running(data_dir)? {
            return cli::show(
                json!({ "running": false }),
                options.json,
                &[],
                tr!("start.stopped"),
            );
        }
        if !data_dir.join("management.url").is_file() {
            return cli::show(
                json!({ "running": true, "ready": false }),
                options.json,
                &[],
                tr!("start.loading"),
            );
        }
    }
    let control = Control::connect(data_dir, options).await?;
    let node: Result<Value> = control.get(&["node"]).await;
    control.logout().await;
    let node = node?;
    let address = control.origin();
    let name = node["name"].as_str().unwrap_or("Locall");
    let version = node["version"].as_str().unwrap_or("—");
    let active = node["active_flows"].as_u64().unwrap_or_default();
    let connected = node["service_connections"].as_array().map_or(0, |links| {
        links
            .iter()
            .filter(|link| link["state"] == "connected")
            .count()
    });
    let runtime = cli::runtime_label(&node);
    let mut summary = tr!(
        "start.status",
        name = name,
        version = version,
        runtime = runtime,
        connected = connected,
        active = active,
        address = address
    );
    if let Some(error) = node["last_error"]["message"].as_str() {
        summary.push('\n');
        summary.push_str(&crate::language::message(error));
    }
    cli::show(
        json!({ "running": true, "management_url": address, "node": node }),
        options.json,
        &[],
        &summary,
    )
}

fn invitation(uri: Option<&str>) -> Result<Option<&str>> {
    let Some(uri) = uri else { return Ok(None) };
    let parsed = Url::parse(uri).context(tr!("start.link"))?;
    if parsed.scheme() != "locall" || parsed.query().is_some() || parsed.fragment().is_some() {
        bail!(tr!("start.link"));
    }
    match (parsed.host_str(), parsed.path()) {
        (Some("open"), "" | "/") => Ok(None),
        (Some("invite"), path) if path.len() > 1 => Ok(Some(uri)),
        _ => bail!(tr!("start.link")),
    }
}

fn launcher_url(saved: &str, invitation: Option<&str>) -> Result<Url> {
    let mut url = Url::parse(saved).context(tr!("start.entry"))?;
    let token = form_urlencoded::parse(url.fragment().unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "local-token")
        .map(|(_, value)| value.into_owned())
        .context(tr!("start.entry"))?;
    let mut fragment = form_urlencoded::Serializer::new(String::new());
    fragment.append_pair("local-token", &token);
    if let Some(invitation) = invitation {
        fragment.append_pair("invitation", invitation);
    }
    url.set_fragment(Some(&fragment.finish()));
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitations_stay_in_the_fragment_alongside_local_authentication() {
        let invitation = "locall://invite/v2/opaque-pairing-token";
        let url = launcher_url(
            "http://127.0.0.1:3000/#local-token=local-credential",
            Some(invitation),
        )
        .unwrap();
        assert!(url.query().is_none());
        let values = form_urlencoded::parse(url.fragment().unwrap().as_bytes())
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(values["local-token"], "local-credential");
        assert_eq!(values["invitation"], invitation);
    }

    #[test]
    fn desktop_links_only_open_locall_or_import_an_invitation() {
        assert_eq!(invitation(Some("locall://open")).unwrap(), None);
        assert!(
            invitation(Some("locall://invite/v2/token"))
                .unwrap()
                .is_some()
        );
        assert!(invitation(Some("https://example.com")).is_err());
    }
}
