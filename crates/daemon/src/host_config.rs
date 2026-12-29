//! Resolve desktop startup options and persist only choices that outlive this installation.
use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use locall_core::{Node, UpdateSettings};
use locall_manage::{DesktopHost, ManageConfig};
use serde::Deserialize;

use crate::{RunArgs, default_data_dir, host};

fn config_path(dir: &Path) -> PathBuf {
    dir.join("host-config.json")
}

pub fn saved_certificate(dir: &Path) -> Result<Option<PathBuf>> {
    let bytes = std::fs::read(config_path(dir))?;
    Ok(serde_json::from_slice::<ManageConfig>(&bytes)?.tls_certificate)
}

// Only omitted fields inherit defaults. Explicit values must still be a valid address or path.
fn explicit<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(input).map(Some)
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct FileConfig {
    pub data_dir: Option<PathBuf>,
    pub name: String,
    #[serde(deserialize_with = "explicit")]
    listen: Option<SocketAddr>,
    #[serde(deserialize_with = "explicit")]
    web_dir: Option<PathBuf>,
    #[serde(flatten)]
    management: ManageConfig,
    #[serde(skip)]
    pub source: Option<PathBuf>,
    #[serde(skip)]
    from_host: bool,
}

impl FileConfig {
    pub fn read(path: &Path, data_dir: Option<&Path>) -> Result<Self> {
        let value: serde_json::Value = serde_json::from_slice(
            &std::fs::read(path)
                .with_context(|| tr!("runtime.readConfig", path = path.display()))?,
        )
        .context(tr!("runtime.json"))?;
        let explicit = value["web_dir_explicit"].as_bool() == Some(true);
        let mut config: Self = serde_json::from_value(value).context(tr!("runtime.fields"))?;
        let directory = data_dir
            .or(config.data_dir.as_deref())
            .map(Path::to_owned)
            .unwrap_or_else(default_data_dir);
        config.source = Some(path.to_owned());
        config.from_host = same_path(path, &config_path(&directory));
        // 0.2.0 persisted auto-detected directories alongside real overrides.
        if config.from_host && !explicit {
            config.web_dir = None;
        }
        Ok(config)
    }

    pub fn launcher(self, dir: &Path) -> Result<(DesktopHost, Option<PathBuf>)> {
        let saved = config_path(dir);
        let config = if self.source.is_none() && saved.is_file() {
            Self::read(&saved, Some(dir))?
        } else {
            self
        };
        let host = desktop_host(dir, config.source.as_deref(), config.web_dir.as_deref())?;
        Ok((host, config.source))
    }

    fn resolve(&mut self, args: &RunArgs, saved_listen: &str, bundled: PathBuf) -> Result<()> {
        // Supervisors can pass a directory from an older installation.
        if let Some(path) = &args.web_dir
            && (!args.desktop || (!self.from_host && !same_path(path, &bundled)))
        {
            self.web_dir = Some(path.clone());
        }
        let config = &mut self.management;
        config.listen = match args.listen.or(self.listen) {
            Some(address) => address,
            None => saved_listen.parse().context(tr!("runtime.listen"))?,
        };
        config.allow_lan |= args.allow_lan;
        config
            .allowed_origins
            .extend(args.allow_origin.iter().cloned());
        let assets = self.web_dir.as_ref().unwrap_or(&bundled);
        config.web_dir = assets.canonicalize().unwrap_or_else(|_| assets.clone());
        for (source, path) in [
            (&args.tls_cert, &mut config.tls_certificate),
            (&args.tls_key, &mut config.tls_private_key),
        ] {
            if let Some(chosen) = source.as_ref().or(path.as_ref()) {
                *path = Some(chosen.canonicalize().context(tr!("runtime.cert"))?);
            }
        }
        config.validate().map_err(anyhow::Error::msg)
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut value = serde_json::to_value(&self.management)?;
        let fields = value
            .as_object_mut()
            .expect("management config is an object");
        // The listener already lives in node settings.
        fields.remove("listen");
        if self.web_dir.is_some() {
            fields.insert("web_dir_explicit".into(), true.into());
        } else {
            fields.remove("web_dir");
        }
        host::write_private(path, &serde_json::to_vec_pretty(&value)?)?;
        Ok(())
    }

    pub async fn prepare(
        mut self,
        dir: &Path,
        node: &Node,
        args: &RunArgs,
    ) -> Result<ManageConfig> {
        let saved = node.settings().await?.management_listen;
        self.resolve(args, &saved, default_web_dir()?)?;
        let listen = self.management.listen.to_string();
        if saved != listen || args.name.is_some() {
            node.update_settings(UpdateSettings {
                management_listen: Some(listen),
                node_name: args.name.clone(),
                ..Default::default()
            })
            .await?;
        }
        let path = config_path(dir);
        self.save(&path)?;
        let mut config = self.management;
        config.desktop_host = Some(desktop_host(dir, Some(&path), Some(&config.web_dir))?);
        // The temporary Vite redirect belongs only to this run.
        #[cfg(debug_assertions)]
        if config.listen.ip().is_loopback()
            && let Some(path) = std::env::var_os("LOCALL_DEV_WEB_DIR")
        {
            config.web_dir = PathBuf::from(path);
        }
        Ok(config)
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right || matches!((left.canonicalize(), right.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

pub fn desktop_host(
    data_dir: &Path,
    config: Option<&Path>,
    web_dir: Option<&Path>,
) -> Result<DesktopHost> {
    let web_dir = match web_dir {
        Some(path) => std::path::absolute(path)?,
        None => default_web_dir()?,
    };
    let data_dir = data_dir.canonicalize()?;
    let primary = default_data_dir()
        .canonicalize()
        .is_ok_and(|path| path == data_dir);
    Ok(DesktopHost::new(
        std::env::current_exe()?,
        data_dir,
        web_dir,
        config.map(Path::canonicalize).transpose()?,
        primary,
    ))
}

fn default_web_dir() -> io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let executable = executable.canonicalize()?;
    let directory = executable.parent().ok_or(io::ErrorKind::NotFound)?;
    let candidates = [
        directory.join("dist"),
        directory.join("web/dist"),
        #[cfg(target_os = "macos")]
        directory.join("../Resources/dist"),
        #[cfg(debug_assertions)]
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/dist"),
        #[cfg(all(target_os = "linux", not(debug_assertions)))]
        PathBuf::from("/usr/share/locall/web"),
    ];
    // A missing bundle must not turn the working directory into a trusted site.
    Ok(candidates
        .iter()
        .find(|directory| directory.join("index.html").is_file())
        .unwrap_or(&candidates[0])
        .clone())
}

#[cfg(test)]
mod web_dir_tests {
    use super::*;

    #[test]
    fn old_host_config_and_desktop_arguments_cannot_pin_automatic_assets() {
        let data = tempfile::tempdir().unwrap();
        let path = config_path(data.path());
        let old = data.path().join("old/dist");
        let current = data.path().join("new/dist");
        let settings = serde_json::json!({ "web_dir": old, "session_hours": 6 });
        std::fs::write(&path, settings.to_string()).unwrap();
        let mut config = FileConfig::read(&path, Some(data.path())).unwrap();
        let hosted = RunArgs {
            desktop: true,
            web_dir: Some(old),
            ..Default::default()
        };
        config
            .resolve(&hosted, "127.0.0.1:17171", current.clone())
            .unwrap();
        assert_eq!(config.management.web_dir, current);
        assert_eq!(config.management.listen.port(), 17171);
        config.save(&path).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert!(saved.get("web_dir").is_none());
        assert!(saved.get("listen").is_none());
        assert_eq!(saved["session_hours"], 6);
    }

    #[test]
    fn custom_web_directory_survives_relocation_and_can_be_overridden() {
        let data = tempfile::tempdir().unwrap();
        let custom = data.path().join("custom/dist");
        let path = data.path().join("custom.json");
        let settings = serde_json::json!({ "web_dir": custom, "listen":"127.0.0.1:14141" });
        std::fs::write(&path, settings.to_string()).unwrap();
        let mut config = FileConfig::read(&path, Some(data.path())).unwrap();
        let current = data.path().join("new/dist");
        let saved = "127.0.0.1:13131";
        config
            .resolve(&RunArgs::default(), saved, current.clone())
            .unwrap();
        assert_eq!(config.management.listen.port(), 14141);
        let path = config_path(data.path());
        config.save(&path).unwrap();
        let mut reloaded = FileConfig::read(&path, Some(data.path())).unwrap();
        let mut args = RunArgs {
            desktop: true,
            web_dir: Some(current.clone()),
            ..Default::default()
        };
        reloaded.resolve(&args, saved, current.clone()).unwrap();
        assert_eq!(reloaded.management.web_dir, custom);
        args.desktop = false;
        args.listen = Some("127.0.0.1:15151".parse().unwrap());
        config.resolve(&args, saved, current.clone()).unwrap();
        assert_eq!(config.management.web_dir, current);
        assert_eq!(config.management.listen.port(), 15151);
    }
}
