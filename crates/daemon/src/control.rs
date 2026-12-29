//! One management session per CLI invocation.

use std::{
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{host, host_config};
use anyhow::{Context, Result, bail};
use clap::Args;
use locall_core::CoreError;
use locall_manage::SESSION_HEADER;
use reqwest::{Certificate, Client, Method, RequestBuilder, Response, header::HeaderValue};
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
    pub url: Option<String>,
    #[arg(long, global = true, hide = true)]
    ca_cert: Option<PathBuf>,
    #[arg(long, global = true, requires = "url", hide = true)]
    login_password_stdin: bool,
}

pub(crate) struct Control {
    origin: Url,
    client: Client,
    remote_password: Option<String>,
    proof: Option<HeaderValue>,
}

impl Control {
    pub async fn with_session<T>(
        data_dir: &Path,
        options: &Options,
        command: impl AsyncFnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let mut control = Self::connect(data_dir, options).await?;
        let result = command(&mut control).await;
        if control.proof.is_some() {
            let _ = control.send(Method::DELETE, &["session"], &()).await;
        }
        result
    }

    async fn connect(data_dir: &Path, options: &Options) -> Result<Self> {
        if let Some(url) = &options.url {
            let origin = host::management_origin(url)?;
            if origin.scheme() != "https" {
                bail!(tr!("auth.https"));
            }
            let mut control = Self::new(origin, options.ca_cert.as_deref())?;
            let password = if options.login_password_stdin {
                stdin()?.trim_end_matches(['\r', '\n']).to_owned()
            } else {
                rpassword::prompt_password(tr!("auth.password"))?
            };
            control
                .update_session(Method::POST, &["session"], &json!({ "password": password }))
                .await?;
            control.remote_password = Some(password);
            return Ok(control);
        }
        if !host::running(data_dir)? {
            bail!(tr!("start.notRunning"));
        }
        let origin = host::address(data_dir)?;
        let (mut control, token) = Self::local(data_dir, origin, options.ca_cert.as_deref())?
            .context(tr!("auth.remote"))?;
        control
            .update_session(
                Method::POST,
                &["session", "local"],
                &json!({ "token": token }),
            )
            .await?;
        Ok(control)
    }

    fn local(
        data_dir: &Path,
        origin: Url,
        ca_cert: Option<&Path>,
    ) -> Result<Option<(Self, String)>> {
        if !is_loopback(&origin) {
            return Ok(None);
        }
        let saved_tls = if origin.scheme() == "https" && ca_cert.is_none() {
            host_config::saved_certificate(data_dir)?
        } else {
            None
        };
        let control = Self::new(origin, ca_cert.or(saved_tls.as_deref()))?;
        Ok(Some((control, host::token(data_dir)?)))
    }

    pub async fn launch_ticket(data_dir: &Path, origin: &Url) -> Result<Option<String>> {
        let Some((control, token)) = Self::local(data_dir, origin.clone(), None)? else {
            return Ok(None);
        };
        let result = control
            .send(
                Method::POST,
                &["session", "launch"],
                &json!({ "token": token }),
            )
            .await?;
        Ok(Some(
            result["ticket"]
                .as_str()
                .context(tr!("start.entry"))?
                .to_owned(),
        ))
    }

    async fn update_session(
        &mut self,
        method: Method,
        path: &[&str],
        body: &impl Serialize,
    ) -> Result<Value> {
        let response = Self::execute(self.request(method, path, &[]).json(body)).await?;
        let proof = response.headers().get(SESSION_HEADER).cloned();
        let status: Value = response.json().await?;
        self.proof = if status["authenticated"] == true {
            let mut proof = proof.context(tr!("auth.credentials"))?;
            proof.set_sensitive(true);
            Some(proof)
        } else {
            None
        };
        Ok(status)
    }

    fn new(origin: Url, cert: Option<&Path>) -> Result<Self> {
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
            proof: None,
        })
    }

    pub fn origin(&self) -> &str {
        self.origin.as_str()
    }

    pub fn remote_host(&self) -> Option<&str> {
        self.remote_password.as_ref()?;
        self.origin.host_str()
    }

    pub async fn change_password(&mut self, password: String) -> Result<Value> {
        let change = json!({
            "current_password": self.remote_password.as_deref().unwrap_or_default(),
            "new_password": password,
        });
        self.update_session(Method::PUT, &["password"], &change)
            .await
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &[&str]) -> Result<T> {
        self.query(path, &[]).await
    }

    pub async fn query<T: DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T> {
        let response = Self::execute(self.request(Method::GET, path, query)).await?;
        Ok(response.json().await?)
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
        let mut request = self.request(method.clone(), path, query);
        if matches!(path, ["links", "paths", _]) {
            request =
                request.timeout(locall_core::transport::TCP_PATH_TIMEOUT + Duration::from_secs(5));
        }
        if method != Method::DELETE {
            request = request.json(body);
        }
        let response = Self::execute(request).await?;
        Ok(if response.status() == reqwest::StatusCode::NO_CONTENT {
            Value::Null
        } else {
            response.json().await?
        })
    }

    pub async fn stop_host(&mut self) -> Result<()> {
        self.send(Method::POST, &["host", "stop"], &()).await?;
        // Shutdown closes the listener. There is no further logout request.
        self.proof = None;
        Ok(())
    }

    fn request(&self, method: Method, path: &[&str], query: &[(&str, &str)]) -> RequestBuilder {
        let mut request = self
            .client
            .request(method, self.endpoint(path, query))
            .header("X-Locall-Request", "1");
        if let Some(proof) = &self.proof {
            request = request.header(SESSION_HEADER, proof);
        }
        request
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

    async fn execute(request: RequestBuilder) -> Result<Response> {
        let response = request.send().await.context(tr!("auth.unreachable"))?;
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

fn is_loopback(origin: &Url) -> bool {
    match origin.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

pub(crate) fn stdin() -> Result<String> {
    let mut value = String::new();
    std::io::stdin().read_to_string(&mut value)?;
    Ok(value)
}
