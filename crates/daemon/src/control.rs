//! One management session per CLI invocation.

use std::{
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::Args;
use locall_core::CoreError;
use reqwest::{Certificate, Client, Method, Response};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::{Host, Url};

#[derive(Args, Default)]
pub(crate) struct Options {
    #[arg(help = tr!("help.json"))]
    #[arg(long, global = true, help_heading = tr!("help.common"))]
    pub json: bool,
    #[arg(help = tr!("help.url"))]
    #[arg(long, global = true, help_heading = tr!("help.common"))]
    pub url: Option<Url>,
    #[arg(long, global = true, hide = true)]
    ca_cert: Option<PathBuf>,
    #[arg(long, global = true, requires = "url", hide = true)]
    login_password_stdin: bool,
}

pub(crate) struct Control {
    origin: Url,
    client: Client,
    remote_password: Option<String>,
}

impl Control {
    pub async fn connect(data_dir: &Path, options: &Options) -> Result<Self> {
        if let Some(url) = &options.url {
            if url.scheme() != "https" || url.host().is_none() {
                bail!(tr!("auth.https"));
            }
            let mut control = Self::new(url.clone(), options.ca_cert.as_deref())?;
            let password = if options.login_password_stdin {
                stdin()?.trim_end_matches(['\r', '\n']).to_owned()
            } else {
                rpassword::prompt_password(tr!("auth.password"))?
            };
            control
                .send(Method::POST, &["session"], &json!({ "password": password }))
                .await?;
            control.remote_password = Some(password);
            return Ok(control);
        }
        if !crate::launcher::running(data_dir)? {
            bail!(tr!("start.notRunning"));
        }
        let address = std::fs::read_to_string(data_dir.join("management.url"))
            .context(tr!("start.starting"))?;
        let origin = Url::parse(address.trim()).context(tr!("auth.readAddress"))?;
        let loopback = match origin.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !loopback {
            bail!(tr!("auth.remote"));
        }
        let saved_tls = if origin.scheme() == "https" && options.ca_cert.is_none() {
            let bytes = std::fs::read(data_dir.join("host-config.json"))?;
            serde_json::from_slice::<locall_manage::ManageConfig>(&bytes)?.tls_certificate
        } else {
            None
        };
        let control = Self::new(origin, options.ca_cert.as_deref().or(saved_tls.as_deref()))?;
        let token = std::fs::read_to_string(data_dir.join("local-management.token"))
            .context(tr!("auth.credentials"))?;
        control
            .send(
                Method::POST,
                &["session", "local"],
                &json!({ "token": token.trim() }),
            )
            .await?;
        Ok(control)
    }

    fn new(mut origin: Url, cert: Option<&Path>) -> Result<Self> {
        origin.set_path("/");
        origin.set_query(None);
        origin.set_fragment(None);
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .cookie_store(true)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30));
        if let Some(cert) = cert {
            builder = builder.tls_certs_merge(Certificate::from_pem_bundle(&std::fs::read(cert)?)?);
        }
        Ok(Self {
            origin,
            client: builder.build()?,
            remote_password: None,
        })
    }

    pub fn origin(&self) -> &str {
        self.origin.as_str()
    }

    pub fn remote_host(&self) -> Option<&str> {
        self.remote_password.as_ref()?;
        self.origin.host_str()
    }

    pub fn remote_password(&self) -> &str {
        self.remote_password.as_deref().unwrap_or_default()
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &[&str]) -> Result<T> {
        self.query(path, &[]).await
    }

    pub async fn query<T: DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T> {
        let response = self
            .client
            .get(self.endpoint(path, query))
            .send()
            .await
            .context(tr!("auth.unreachable"))?;
        Ok(Self::check(response).await?.json().await?)
    }

    pub async fn send(
        &self,
        method: Method,
        path: &[&str],
        body: &impl Serialize,
    ) -> Result<Value> {
        self.send_query(method, path, &[], body).await
    }

    pub async fn send_query(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        body: &impl Serialize,
    ) -> Result<Value> {
        let mut request = self
            .client
            .request(method.clone(), self.endpoint(path, query))
            .header("X-Locall-Request", "1");
        if matches!(path, ["links", "paths", _]) {
            request =
                request.timeout(locall_core::transport::TCP_PATH_TIMEOUT + Duration::from_secs(5));
        }
        if method != Method::DELETE {
            request = request.json(body);
        }
        let response = Self::check(request.send().await.context(tr!("auth.unreachable"))?).await?;
        Ok(if response.status() == reqwest::StatusCode::NO_CONTENT {
            Value::Null
        } else {
            response.json().await?
        })
    }

    pub async fn logout(&self) {
        let _ = self.send(Method::DELETE, &["session"], &()).await;
    }

    fn endpoint(&self, path: &[&str], query: &[(&str, &str)]) -> Url {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("HTTP management URL")
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(path.iter().copied());
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        url
    }

    async fn check(response: Response) -> Result<Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if let Ok(error) = response.json::<CoreError>().await {
            return Err(error.into());
        }
        bail!(tr!("auth.failed", status = status))
    }
}

pub(crate) fn stdin() -> Result<String> {
    let mut value = String::new();
    std::io::stdin().read_to_string(&mut value)?;
    Ok(value)
}
