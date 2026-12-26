//! Resolve one service rule and determine which grants and live flows survive a change.
use super::{adapters::package, programs, valid_name};
use crate::{CoreError, Protocol, Result, adapter::SUNSHINE_DIGEST, model::*};
use sqlx::SqlitePool;
use std::collections::{BTreeSet, HashSet};

pub(super) struct ProgramWeb {
    targets: BTreeSet<String>,
    target: String,
    url: String,
}

impl ProgramWeb {
    // OS observation happens outside the serialized control queue.
    pub(super) async fn resolve(rule: Option<&ServiceRule>) -> Result<Option<Self>> {
        let link = if let Some(ServiceRule::Program {
            program,
            web_url: Some(url),
        }) = rule
            && !url.trim().is_empty()
        {
            let parsed = url::Url::parse(url.trim())
                .map_err(|_| CoreError::invalid("Enter a valid local URL"))?;
            let port = parsed
                .port_or_known_default()
                .ok_or_else(|| CoreError::invalid("The URL must include a valid port"))?;
            let targets = programs::observed_program_targets(program).await?;
            let mut matching = targets
                .iter()
                .filter_map(|target| loopback_address(target).ok())
                .filter(|target| target.port() == port);
            let target = matching
                .next()
                .filter(|_| matching.next().is_none())
                .ok_or_else(|| {
                    CoreError::invalid(
                        "The URL must use a port that the selected program is listening on",
                    )
                })?;
            let url =
                validate_web_url(Some(url.clone()), target)?.ok_or_else(CoreError::internal)?;
            Some(Self {
                targets,
                target: target.to_string(),
                url,
            })
        } else {
            None
        };

        Ok(link)
    }
}

impl Service {
    pub(super) fn observes_program(&self) -> bool {
        self.program.is_some()
            || self
                .adapter
                .as_ref()
                .is_some_and(|a| a.digest == *SUNSHINE_DIGEST)
    }

    pub(super) async fn apply_rule(
        &mut self,
        pool: &SqlitePool,
        rule: ServiceRule,
        web: Option<ProgramWeb>,
    ) -> Result<()> {
        let old_program = self.program.take();
        let old_binding = self.adapter.take();
        match rule {
            ServiceRule::Port { endpoint } => {
                self.kind = ServiceKind::Port;
                self.endpoints = vec![normal_endpoint(endpoint, &self.id, self.endpoints.first())?];
            }
            ServiceRule::Service {
                adapter: Some(binding),
                endpoints,
            } => {
                if !endpoints.is_empty() {
                    return Err(CoreError::invalid(
                        "The app template defines the service channels",
                    ));
                }
                let template = package(pool, &binding.digest).await?;
                let mut resolved = template.resolve(binding.base_port, &self.endpoints)?;
                if binding.digest == *SUNSHINE_DIGEST {
                    if !programs::SUPPORTED {
                        return Err(CoreError::new(
                            "ADAPTER_UNSUPPORTED",
                            "Share from the computer running Sunshine",
                        ));
                    }
                    let ready = old_binding.as_ref() == Some(&binding)
                        && self
                            .endpoints
                            .first()
                            .is_some_and(|e| e.state == EndpointState::Ready);
                    if !ready {
                        for endpoint in &mut resolved {
                            endpoint.state = EndpointState::Waiting;
                        }
                    }
                }
                self.kind = ServiceKind::Service;
                self.endpoints = resolved;
                self.adapter = Some(binding);
            }
            ServiceRule::Service {
                adapter: None,
                endpoints,
            } => {
                self.kind = ServiceKind::Service;
                self.endpoints = self.manual_endpoints(endpoints)?;
            }
            ServiceRule::Program { program, web_url } => {
                programs::validate_selector(&program)?;
                if old_program.as_ref() != Some(&program) {
                    self.endpoints.clear();
                }
                if let Some(link) = web {
                    self.endpoints =
                        programs::reconcile(std::mem::take(&mut self.endpoints), link.targets)?;
                    if !self.endpoints.iter().any(|e| e.target == link.target) {
                        return Err(CoreError::invalid("Confirm the new program ports first"));
                    }
                    for endpoint in &mut self.endpoints {
                        endpoint.web_url =
                            (endpoint.target == link.target).then(|| link.url.clone());
                    }
                } else if web_url.is_some() {
                    for endpoint in &mut self.endpoints {
                        endpoint.web_url = None;
                    }
                }
                self.kind = ServiceKind::Program;
                self.program = Some(program);
            }
        }
        Ok(())
    }

    fn manual_endpoints(&self, endpoints: Vec<EndpointInput>) -> Result<Vec<ServiceEndpoint>> {
        if !(1..=32).contains(&endpoints.len()) {
            return Err(CoreError::invalid("Add 1 to 32 ports"));
        }
        let mut targets = HashSet::new();
        let mut ids = HashSet::new();
        let mut normalized = Vec::with_capacity(endpoints.len());
        for input in endpoints {
            let old = input
                .id
                .as_ref()
                .map(|id| {
                    self.endpoints
                        .iter()
                        .find(|endpoint| &endpoint.id == id)
                        .ok_or_else(CoreError::not_found)
                })
                .transpose()?;
            let endpoint = normal_endpoint(input, &uuid::Uuid::new_v4().to_string(), old)?;
            if !targets.insert((endpoint.protocol, endpoint.target.clone()))
                || !ids.insert(endpoint.id.clone())
            {
                return Err(CoreError::invalid("This service has duplicate ports"));
            }
            normalized.push(endpoint);
        }
        Ok(normalized)
    }

    pub(super) async fn replaces_target(&self, old: &Self, pool: &SqlitePool) -> Result<bool> {
        if old.kind != self.kind
            || old.program != self.program
            || (self.kind == ServiceKind::Port
                && old.endpoints[0].target != self.endpoints[0].target)
            || old.endpoints.iter().any(|before| {
                self.endpoints
                    .iter()
                    .any(|after| before.id == after.id && before.protocol != after.protocol)
            })
        {
            return Ok(true);
        }
        match (&old.adapter, &self.adapter) {
            (None, None) => Ok(false),
            (Some(before), Some(after)) if before.digest == after.digest => Ok(false),
            (Some(before), Some(after)) => {
                Ok(package(pool, &before.digest).await?.id
                    != package(pool, &after.digest).await?.id)
            }
            _ => Ok(true),
        }
    }

    pub(super) fn retired_endpoints<'a>(&'a self, old: &'a Self) -> impl Iterator<Item = &'a str> {
        old.endpoints.iter().filter_map(|before| {
            let current = self
                .endpoints
                .iter()
                .find(|endpoint| endpoint.id == before.id);
            let retire = current.is_none_or(|after| {
                before.protocol == Protocol::Udp
                    && (before.target != after.target || old.adapter != self.adapter)
            });
            retire.then_some(before.id.as_str())
        })
    }
}

fn validate_web_url(value: Option<String>, target: std::net::SocketAddr) -> Result<Option<String>> {
    let Some(value) = value else { return Ok(None) };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let url = url::Url::parse(value)
        .map_err(|_| CoreError::invalid("Enter a valid HTTP or HTTPS URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(CoreError::invalid("Use an HTTP or HTTPS URL"));
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if !loopback || url.port_or_known_default() != Some(target.port()) {
        return Err(CoreError::invalid(
            "The URL must point to this device and match the service port",
        ));
    }
    Ok(Some(value.to_owned()))
}

fn normal_endpoint(
    input: EndpointInput,
    fallback_id: &str,
    previous: Option<&ServiceEndpoint>,
) -> Result<ServiceEndpoint> {
    let target = loopback_address(&input.target)?;
    if input.protocol == Protocol::Udp
        && input.web_url.as_ref().is_some_and(|s| !s.trim().is_empty())
    {
        return Err(CoreError::invalid("UDP ports do not support web links"));
    }
    Ok(ServiceEndpoint {
        protocol: input.protocol,
        channel: None,
        id: previous.map_or_else(|| fallback_id.to_owned(), |old| old.id.clone()),
        name: input
            .name
            .filter(|name| !name.trim().is_empty())
            .map(valid_name)
            .transpose()?,
        web_url: validate_web_url(input.web_url, target)?,
        target: target.to_string(),
        state: EndpointState::Ready,
    })
}
