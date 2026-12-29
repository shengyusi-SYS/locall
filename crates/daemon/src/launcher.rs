//! The desktop entry point reuses the node process and passes invitations to its WebUI.
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use url::{Url, form_urlencoded};

use crate::{
    cli,
    control::{Control, Options},
    host::{self, HostLock},
    host_config::{self, FileConfig},
};

pub async fn open(data_dir: &Path, config: FileConfig, uri: Option<&str>) -> Result<()> {
    let invitation = invitation(uri)?;
    let url = start(data_dir, config).await?;
    open_dashboard(data_dir, url, invitation).await
}

async fn open_dashboard(data_dir: &Path, url: Url, invitation: Option<&str>) -> Result<()> {
    let ticket = Control::launch_ticket(data_dir, &url).await?;
    let url = launcher_url(url, ticket.as_deref(), invitation);
    webbrowser::open(url.as_str()).map_err(|_| anyhow::anyhow!(tr!("start.browser")))
}

pub(crate) fn open_running(runtime: &tokio::runtime::Handle, data_dir: PathBuf) {
    runtime.spawn(async move {
        let result = match host::address(&data_dir) {
            Ok(url) => open_dashboard(&data_dir, url, None).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            tracing::warn!(%error, "could not open the dashboard");
        }
    });
}

pub async fn start(data_dir: &Path, config: FileConfig) -> Result<Url> {
    if let Some(lock) = HostLock::try_acquire(data_dir)? {
        let (host, config_path) = config.launcher(data_dir)?;
        drop(lock);
        if !host.start().await.map_err(|error| error.0)? {
            spawn_detached(data_dir, config_path.as_deref())?;
        }
    }

    // Management writes the launch address once its listener is bound.
    for _ in 0..200 {
        if let Ok(url) = host::address(data_dir) {
            return Ok(url);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!(tr!(
        "start.timeout",
        path = data_dir.join("launcher.log").display()
    ))
}

fn spawn_detached(data_dir: &Path, config: Option<&Path>) -> Result<()> {
    let log = locall_core::store::private_write_options()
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

pub async fn stop(data_dir: &Path, options: &Options) -> Result<()> {
    if options.url.is_some() {
        bail!(tr!("start.stopLocal"));
    }
    if !host::has_lock_file(data_dir)? {
        return Ok(());
    }
    if host::running(data_dir)?
        && Control::with_session(data_dir, options, Control::stop_host)
            .await
            .is_ok()
    {
        wait_stopped(data_dir).await?;
    }
    host_config::desktop_host(data_dir, None, None)?
        .stop()
        .await
        .map_err(|error| error.0)?;
    wait_stopped(data_dir).await
}

async fn wait_stopped(data_dir: &Path) -> Result<()> {
    for _ in 0..100 {
        if !host::running(data_dir)? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!(tr!("start.alive"))
}

pub async fn status(data_dir: &Path, options: &Options) -> Result<()> {
    if options.url.is_none() {
        if !host::running(data_dir)? {
            return cli::show(
                json!({ "running": false }),
                options.json,
                &[],
                tr!("start.stopped"),
            );
        }
        if !host::ready(data_dir) {
            return cli::show(
                json!({ "running": true, "ready": false }),
                options.json,
                &[],
                tr!("start.loading"),
            );
        }
    }
    let (address, node) = Control::with_session(data_dir, options, async |control| {
        let node: Value = control.get(&["node"]).await?;
        Ok((control.origin().to_owned(), node))
    })
    .await?;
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

fn launcher_url(mut url: Url, ticket: Option<&str>, invitation: Option<&str>) -> Url {
    let mut fragment = form_urlencoded::Serializer::new(String::new());
    if let Some(ticket) = ticket {
        fragment.append_pair("launch", ticket);
    }
    if let Some(invitation) = invitation {
        fragment.append_pair("invitation", invitation);
    }
    let fragment = fragment.finish();
    url.set_fragment((!fragment.is_empty()).then_some(&fragment));
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitations_stay_in_the_fragment_alongside_local_authentication() {
        let invitation = "locall://invite/v2/opaque-pairing-token";
        let url = launcher_url(
            Url::parse("http://127.0.0.1:13131").unwrap(),
            Some("one-time-ticket"),
            Some(invitation),
        );
        assert!(url.query().is_none());
        let values = form_urlencoded::parse(url.fragment().unwrap().as_bytes())
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(values["launch"], "one-time-ticket");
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
