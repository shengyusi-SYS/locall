use super::{Instances, SUNSHINE};
use crate::{CoreError, Result};
use listeners::{Listener, Protocol, SocketState};
use std::{
    collections::HashSet,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
};

async fn listeners() -> Result<HashSet<Listener>> {
    tokio::task::spawn_blocking(|| {
        let mut all = listeners::get_all()
            .map_err(|_| CoreError::new("PROGRAM_SCAN_FAILED", "Could not read listening ports"))?;
        all.retain(local_listener);
        Ok(all)
    })
    .await
    .map_err(|_| CoreError::internal())?
}

fn local_listener(l: &Listener) -> bool {
    l.process.pid != std::process::id()
        && l.socket.port() != 0
        && (l.socket.ip().is_unspecified() || l.socket.ip() == Ipv4Addr::LOCALHOST)
        && (l.protocol == Protocol::UDP || l.state == SocketState::Listen)
}

/// The program observer shares one OS snapshot with adapter rules.
pub(crate) fn sunshine_ports(listening: &HashSet<Listener>) -> HashSet<u16> {
    listening
        .iter()
        .filter(|l| l.protocol == Protocol::TCP && local_listener(l) && sunshine(listening, l))
        .map(|l| l.socket.port())
        .collect()
}

/// Check only the always-on TCP channels. Media sockets appear after launch.
/// This also distinguishes the HTTP base from the same process's admin port.
fn sunshine(listeners: &HashSet<Listener>, http: &Listener) -> bool {
    let executable = Path::new(&http.process.path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&http.process.name);
    if !executable.eq_ignore_ascii_case("sunshine")
        && !executable.eq_ignore_ascii_case("sunshine.exe")
    {
        return false;
    }
    crate::adapter::SUNSHINE
        .channels
        .iter()
        .filter(|c| c.protocol == crate::Protocol::Tcp)
        .all(|c| {
            listeners.iter().any(|l| {
                l.protocol == Protocol::TCP
                    && l.process.pid == http.process.pid
                    && local_listener(l)
                    && i32::from(l.socket.port()) - i32::from(http.socket.port()) == c.offset
            })
        })
}

/// Sunshine can run without an mDNS responder.
pub(super) async fn listening(kind: &str, found: Result<Instances>) -> Result<Instances> {
    let listeners = listeners().await?;
    if !kind.eq_ignore_ascii_case(SUNSHINE) {
        let protocol = if kind.ends_with("._udp.local.") {
            Protocol::UDP
        } else {
            Protocol::TCP
        };
        let mut found = found?;
        found.retain(|port, _| {
            listeners
                .iter()
                .any(|l| l.protocol == protocol && l.socket.port() == *port)
        });
        return Ok(found);
    }

    let mut instances = Instances::new();
    for port in sunshine_ports(&listeners) {
        let name = found.as_ref().ok().and_then(|items| items.get(&port));
        instances.insert(port, name.cloned().unwrap_or_else(|| "Sunshine".into()));
    }
    if instances.is_empty() {
        found?;
    }
    Ok(instances)
}

/// Use a single snapshot for both sockets. A restarted server can legitimately
/// have a new PID. A second process occupying a dormant media port cannot.
pub async fn verify_sunshine(base: u16, target: SocketAddr, udp: bool) -> Result<()> {
    let listeners = listeners().await?;
    let owner = |port: u16, protocol: Protocol| {
        let mut matching = listeners
            .iter()
            .filter(|l| l.protocol == protocol && l.socket.port() == port);
        let first = matching.next()?;
        matching
            .all(|l| l.process.pid == first.process.pid)
            .then_some(first)
    };
    let protocol = if udp { Protocol::UDP } else { Protocol::TCP };
    let http = owner(base, Protocol::TCP).filter(|listener| sunshine(&listeners, listener));
    if target.ip() == Ipv4Addr::LOCALHOST
        && let Some((http, active)) = http.zip(owner(target.port(), protocol))
        && http.process.pid == active.process.pid
    {
        Ok(())
    } else {
        Err(CoreError::new(
            "TARGET_UNAVAILABLE",
            "Check that the selected Sunshine instance is running and its ports are available",
        ))
    }
}
