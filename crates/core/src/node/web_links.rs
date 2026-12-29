//! Website metadata follows a target from provider input to a consumer's local entry.
use crate::{
    CoreError, Protocol, RemoteEndpoint, RemoteService, Result, ServiceEndpoint,
    model::loopback_address,
};
use std::net::SocketAddr;
use url::{Host, Url};

fn parse(value: &str) -> Result<Url> {
    let url =
        Url::parse(value).map_err(|_| CoreError::invalid("Enter a valid HTTP or HTTPS URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(CoreError::invalid("Use an HTTP or HTTPS URL"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(CoreError::invalid(
            "Remove the username and password from the URL",
        ));
    }
    let loopback = match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if !loopback {
        return Err(CoreError::invalid("The URL must point to this device"));
    }
    Ok(url)
}

fn at_port(value: &str, port: u16) -> Result<Url> {
    let url = parse(value)?;
    if url.port_or_known_default() != Some(port) {
        return Err(CoreError::invalid(
            "The URL must point to this device and match the service port",
        ));
    }
    Ok(url)
}

pub(super) fn program_port(value: &str) -> Result<u16> {
    parse(value)?
        .port_or_known_default()
        .ok_or_else(|| CoreError::invalid("The URL must include a valid port"))
}

pub(super) fn for_target(
    value: Option<&str>,
    protocol: Protocol,
    port: u16,
) -> Result<Option<String>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if protocol == Protocol::Udp {
        return Err(CoreError::invalid("UDP ports do not support web links"));
    }
    at_port(value, port)?;
    Ok(Some(value.to_owned()))
}

impl ServiceEndpoint {
    // A legacy URL must never make a saved port or its grants unusable.
    pub(super) fn restore_web_url(&mut self) {
        self.web_url = self.web_url.take().filter(|value| parse(value).is_ok());
    }

    pub(super) fn retarget(&mut self, target: String) -> Result<()> {
        if let Some(value) = &mut self.web_url {
            let mut url = parse(value)?;
            url.set_port(Some(loopback_address(&target)?.port()))
                .map_err(|_| CoreError::internal())?;
            *value = url.into();
        }
        self.target = target;
        Ok(())
    }
}

impl RemoteEndpoint {
    fn checked_url(&self) -> Option<Url> {
        at_port(self.web_url.as_deref()?, self.port).ok()
    }

    pub fn entry_url(&self, listen: &str) -> Option<String> {
        let mut url = self.checked_url()?;
        let address: SocketAddr = listen.parse().ok()?;
        url.set_ip_host(address.ip()).ok()?;
        url.set_port(Some(address.port())).ok()?;
        Some(url.into())
    }
}

impl RemoteService {
    pub(super) fn validate_directory_links(&mut self) {
        self.restrict_web_urls(true);
    }

    // Apply the same preview policy before sending and when reading from an older provider.
    pub(crate) fn for_share_preview(mut self, already_authorized: bool) -> Self {
        self.restrict_web_urls(already_authorized);
        self
    }

    fn restrict_web_urls(&mut self, authorized: bool) {
        for endpoint in &mut self.endpoints {
            match endpoint.checked_url() {
                Some(url) if !authorized => {
                    endpoint.web_url = Some(url.origin().ascii_serialization())
                }
                Some(_) => {}
                None => endpoint.web_url = None,
            }
        }
    }
}
