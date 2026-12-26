use std::{net::SocketAddr, path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ManageConfig {
    #[serde(skip)]
    pub desktop_host: Option<crate::DesktopHost>,
    #[serde(skip)]
    pub native_host: bool,
    pub listen: SocketAddr,
    /// Listening outside loopback is an explicit choice and always requires TLS.
    pub allow_lan: bool,
    pub tls_certificate: Option<PathBuf>,
    pub tls_private_key: Option<PathBuf>,
    pub web_dir: PathBuf,
    pub allowed_origins: Vec<String>,
    pub session_hours: u32,
}

impl Default for ManageConfig {
    fn default() -> Self {
        Self {
            desktop_host: None,
            native_host: false,
            listen: "127.0.0.1:13131".parse().expect("literal socket address"),
            allow_lan: false,
            tls_certificate: None,
            tls_private_key: None,
            web_dir: PathBuf::from("web/dist"),
            allowed_origins: Vec::new(),
            session_hours: 12,
        }
    }
}

impl ManageConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.listen.ip().is_loopback() && !self.allow_lan {
            return Err("non-loopback management requires --allow-lan".into());
        }
        if self.tls_certificate.is_some() != self.tls_private_key.is_some() {
            return Err("provide both the TLS certificate and private key".into());
        }
        if !self.listen.ip().is_loopback() && self.tls_certificate.is_none() {
            return Err(
                "LAN management requires HTTPS: provide a certificate and private key".into(),
            );
        }
        if !(1..=24 * 30).contains(&self.session_hours) {
            return Err("session_hours must be between 1 and 720".into());
        }
        for origin in &self.allowed_origins {
            let parsed: axum::http::HeaderValue = origin
                .parse()
                .map_err(|_| "allowed origin must be an exact valid Origin value")?;
            if parsed == "*" || origin.trim_end_matches('/').is_empty() {
                return Err("wildcard origins are not allowed for management".into());
            }
        }
        Ok(())
    }

    pub fn is_https(&self) -> bool {
        self.tls_certificate.is_some()
    }

    pub fn url(&self) -> String {
        let scheme = if self.is_https() { "https" } else { "http" };
        let address = if self.listen.ip().is_unspecified() {
            SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), self.listen.port())
        } else {
            self.listen
        };
        format!("{scheme}://{address}")
    }

    pub fn shutdown_grace(&self) -> Duration {
        Duration::from_secs(5)
    }
}
