//! Resolve manual targets against the provider's listeners. Edits keep the saved protocol.
use super::{Control, interactive};
use anyhow::{Context, Result, bail};
use locall_core::{CoreError, EndpointInput, Protocol, ServiceRule};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};
use url::{Host, Url};

pub(super) struct Targets<'a> {
    control: &'a Control,
    json: bool,
    ports: Option<BTreeMap<String, Vec<Protocol>>>,
}

impl<'a> Targets<'a> {
    pub(super) fn new(control: &'a Control, json: bool) -> Self {
        Self {
            control,
            json,
            ports: None,
        }
    }

    pub(super) async fn resolve(
        &mut self,
        value: &str,
        saved: Option<Protocol>,
    ) -> Result<EndpointInput> {
        let (mut endpoint, ipv6) = parse_address(value, saved.unwrap_or_default())?;
        let explicit = saved.is_some() || value.contains("://");
        if explicit && ipv6.is_none() {
            return Ok(endpoint);
        }
        let ports = match &self.ports {
            Some(ports) => ports,
            None => {
                let ports = match self.control.get(&["listening-ports"]).await {
                    Ok(ports) => ports,
                    Err(error)
                        if error
                            .downcast_ref::<CoreError>()
                            .is_some_and(|e| e.code == "PROGRAM_SCAN_FAILED") =>
                    {
                        BTreeMap::new()
                    }
                    Err(error) => return Err(error),
                };
                self.ports.insert(ports)
            }
        };
        let find = |protocol| {
            std::iter::once(&endpoint.target).chain(&ipv6).find(|addr| {
                ports
                    .get(*addr)
                    .is_some_and(|protocols| protocols.contains(&protocol))
            })
        };
        let tcp = find(Protocol::Tcp);
        let udp = find(Protocol::Udp);
        endpoint.protocol = match (explicit, tcp, udp) {
            (true, _, _) => endpoint.protocol,
            (false, None, Some(_)) => Protocol::Udp,
            (false, Some(_), Some(_)) => {
                let prompt = tr!("prompt.protocol", target = value);
                let choice = if interactive::available(self.json) {
                    interactive::select(&prompt, &["TCP", "UDP"], |s| s.to_string())?
                } else {
                    None
                };
                match choice {
                    Some(0) => Protocol::Tcp,
                    Some(_) => Protocol::Udp,
                    None => bail!(CoreError::new(
                        "PROTOCOL_REQUIRED",
                        tr!("error.bothProtocols", target = value)
                    )),
                }
            }
            _ => Protocol::Tcp,
        };
        let matched = match endpoint.protocol {
            Protocol::Tcp => tcp,
            Protocol::Udp => udp,
        };
        if let Some(target) = matched {
            endpoint.target = target.clone();
        }
        Ok(endpoint)
    }
}

pub(super) fn single(endpoint: EndpointInput, fixed: bool) -> ServiceRule {
    if fixed {
        ServiceRule::Port { endpoint }
    } else {
        ServiceRule::Service {
            adapter: None,
            endpoints: vec![endpoint],
        }
    }
}

pub(super) fn name(endpoint: &EndpointInput) -> String {
    let port = endpoint.target.rsplit(':').next().unwrap_or_default();
    match endpoint.protocol {
        Protocol::Tcp => tr!("service.port", port = port),
        Protocol::Udp => format!("UDP {port}"),
    }
}

pub(super) fn parse(value: &str) -> Result<EndpointInput> {
    Ok(parse_address(value, Protocol::Tcp)?.0)
}

// A bare port or localhost can refer to either loopback family. An IP is exact.
fn parse_address(value: &str, default: Protocol) -> Result<(EndpointInput, Option<String>)> {
    let value = value.trim();
    let (value, protocol) = match value.split_once("://") {
        Some((scheme, value)) if scheme.eq_ignore_ascii_case("udp") => (value, Protocol::Udp),
        Some((scheme, value)) if scheme.eq_ignore_ascii_case("tcp") => (value, Protocol::Tcp),
        Some(_) => (value, Protocol::Tcp),
        None => (value, default),
    };
    let port = value.strip_prefix("localhost:").unwrap_or(value);
    let (target, web_url, localhost) = if let Ok(port) = port.parse::<u16>() {
        (
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)).to_string(),
            None,
            true,
        )
    } else if let Ok(address) = value.parse::<SocketAddr>() {
        (address.to_string(), None, false)
    } else if protocol == Protocol::Udp {
        bail!(tr!("error.udp"));
    } else {
        let url = Url::parse(value).context(tr!("error.target"))?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!(tr!("error.http"));
        }
        let host = match url.host() {
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
            Some(Host::Domain("localhost")) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            _ => bail!(tr!("error.url")),
        };
        let port = url.port_or_known_default().context(tr!("error.urlPort"))?;
        let localhost = url.host_str() == Some("localhost");
        (
            SocketAddr::new(host, port).to_string(),
            Some(url.into()),
            localhost,
        )
    };
    let address = locall_core::loopback_address(&target)?;
    let ipv6 = localhost.then(|| format!("[::1]:{}", address.port()));
    Ok((
        EndpointInput {
            protocol,
            id: None,
            name: None,
            target,
            web_url,
        },
        ipv6,
    ))
}
