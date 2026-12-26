//! Local listening sockets and the TCP targets of a saved program selector.

use super::{
    Node,
    services::{put_endpoint, read_service},
};
use crate::{CoreError, Result, model::*};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    net::SocketAddr,
};

pub const SUPPORTED: bool = cfg!(any(
    target_os = "linux",
    target_os = "windows",
    target_os = "macos"
));

struct Program {
    view: ListeningProgram,
    targets: Vec<SocketAddr>,
}

pub(super) fn validate_selector(selector: &ProgramSelector) -> Result<()> {
    if !SUPPORTED {
        return Err(CoreError::new(
            "PROGRAM_UNSUPPORTED",
            "This device cannot detect ports by program",
        ));
    }
    if !std::path::Path::new(&selector.executable).is_absolute() {
        return Err(CoreError::invalid(
            "Select a program or enter the absolute path to its executable",
        ));
    }
    if selector
        .directory
        .as_ref()
        .is_some_and(|value| !std::path::Path::new(value).is_absolute())
    {
        return Err(CoreError::invalid(
            "Use an absolute path for the working directory",
        ));
    }
    Ok(())
}

impl Node {
    /// A snapshot for new targets. Existing targets retain their saved protocol.
    pub async fn listening_ports(&self) -> Result<BTreeMap<String, Vec<crate::Protocol>>> {
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        {
            tokio::task::spawn_blocking(|| {
                let mut ports = BTreeMap::<_, Vec<_>>::new();
                for listener in listeners_snapshot()? {
                    let Some(target) = local_address(&listener) else {
                        continue;
                    };
                    let protocol = match listener.protocol {
                        listeners::Protocol::TCP => crate::Protocol::Tcp,
                        listeners::Protocol::UDP => crate::Protocol::Udp,
                    };
                    let protocols = ports.entry(target.to_string()).or_default();
                    if !protocols.contains(&protocol) {
                        protocols.push(protocol);
                    }
                }
                Ok(ports)
            })
            .await
            .map_err(|_| CoreError::internal())?
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        Ok(BTreeMap::new())
    }

    pub async fn listening_programs(&self) -> Result<Vec<ListeningProgram>> {
        Ok(scan()
            .await?
            .into_iter()
            .map(|program| program.view)
            .collect())
    }

    pub(crate) async fn refresh_program_targets(&self) -> Result<()> {
        if !SUPPORTED {
            return Ok(());
        }
        let _scan = self.inner.program_scan.lock().await;
        let (programs, sunshine) = self
            .execute(|state| {
                Box::pin(async move {
                    Ok(sqlx::query_as::<_, (bool, bool)>(
                        "SELECT EXISTS(SELECT 1 FROM services WHERE kind='program'),
                  EXISTS(SELECT 1 FROM services WHERE json_extract(adapter,'$.digest')=?)",
                    )
                    .bind(&*crate::adapter::SUNSHINE_DIGEST)
                    .fetch_one(&state.pool)
                    .await?)
                })
            })
            .await?;
        if !programs && !sunshine {
            return Ok(());
        }
        let observed = tokio::task::spawn_blocking(move || scan_blocking(programs, sunshine))
            .await
            .map_err(|_| CoreError::internal())??;
        let (changed, tasks) = self
            .execute(move |state| {
                Box::pin(async move {
                    let mut changed = false;
                    let mut tasks = vec![];
                    let rows = sqlx::query(
                        "SELECT * FROM services WHERE (? AND kind='program')
                        OR (? AND json_extract(adapter,'$.digest')=?)",
                    )
                    .bind(programs)
                    .bind(sunshine)
                    .bind(&*crate::adapter::SUNSHINE_DIGEST)
                    .fetch_all(&state.pool)
                    .await?;
                    for row in &rows {
                        let service = read_service(&state.pool, row).await?;
                        let endpoints = if let Some(program) = &service.program {
                            reconcile(
                                service.endpoints.clone(),
                                targets_for(&observed.programs, program),
                            )?
                        } else if let Some(binding) = &service.adapter {
                            let mut endpoints = service.endpoints.clone();
                            let ready = observed.sunshine.contains(&binding.base_port);
                            for endpoint in &mut endpoints {
                                endpoint.state = if ready {
                                    EndpointState::Ready
                                } else {
                                    EndpointState::Waiting
                                };
                            }
                            endpoints
                        } else {
                            continue;
                        };
                        if service.endpoints == endpoints {
                            continue;
                        }
                        let mut tx = state.pool.begin().await?;
                        for endpoint in &endpoints {
                            put_endpoint(&mut tx, &service.id, endpoint).await?;
                        }
                        state.commit(tx).await?;
                        if service.adapter.is_some()
                            && endpoints.iter().any(|e| e.state == EndpointState::Waiting)
                        {
                            tasks.extend(state.collect_flows(None, Some(&service.id), None));
                        }
                        changed = true;
                    }
                    Ok((changed, tasks))
                })
            })
            .await?;
        super::runtime::drain(tasks).await;
        if changed {
            self.directory_changed(None);
        }
        Ok(())
    }

    pub async fn program_targets(&self, id: &str) -> Result<Vec<String>> {
        let programs = scan().await?;
        let service = self
            .services()
            .await?
            .into_iter()
            .find(|service| service.id == id)
            .ok_or_else(CoreError::not_found)?;
        let observed = targets_for(
            &programs,
            service.program.as_ref().ok_or_else(CoreError::not_found)?,
        );
        Ok(observed
            .into_iter()
            .filter(|target| {
                !service
                    .endpoints
                    .iter()
                    .any(|endpoint| endpoint.target == *target)
            })
            .collect())
    }

    pub async fn map_program_targets(
        &self,
        id: &str,
        assignments: Vec<ProgramTargetMapping>,
    ) -> Result<()> {
        if assignments.is_empty() {
            return Err(CoreError::invalid("Choose a new port to map"));
        }
        let _scan = self.inner.program_scan.lock().await;
        let programs = scan().await?;
        let id = id.to_owned();
        self.execute(move |state| {
            Box::pin(async move {
                let row = sqlx::query("SELECT * FROM services WHERE id=? AND kind='program'")
                    .bind(&id)
                    .fetch_optional(&state.pool)
                    .await?
                    .ok_or_else(CoreError::not_found)?;
                let mut service = read_service(&state.pool, &row).await?;
                let program = service.program.as_ref().ok_or_else(CoreError::internal)?;
                let observed = targets_for(&programs, program);
                let mut candidates = observed.clone();
                for endpoint in &service.endpoints {
                    candidates.remove(&endpoint.target);
                }
                let mut assigned = BTreeSet::new();
                for assignment in assignments {
                    let target = loopback_address(&assignment.target)?.to_string();
                    if !assigned.insert(assignment.endpoint_id.clone())
                        || !candidates.remove(&target)
                    {
                        return Err(CoreError::invalid(
                            "The new port changed. Refresh and select it again",
                        ));
                    }
                    let endpoint = service
                        .endpoints
                        .iter_mut()
                        .find(|endpoint| {
                            endpoint.id == assignment.endpoint_id
                                && endpoint.state == EndpointState::NeedsMapping
                        })
                        .ok_or_else(|| {
                            CoreError::invalid("The previous port changed. Refresh and try again")
                        })?;
                    if observed.contains(&endpoint.target) {
                        return Err(CoreError::invalid(
                            "The previous port is available again. Refresh and try again",
                        ));
                    }
                    retarget(endpoint, target)?;
                }
                let endpoints = reconcile(service.endpoints, observed)?;
                let mut tx = state.pool.begin().await?;
                for endpoint in &endpoints {
                    put_endpoint(&mut tx, &id, endpoint).await?;
                }
                state.commit(tx).await
            })
        })
        .await?;
        self.directory_changed(None);
        Ok(())
    }
}

pub(super) async fn observed_program_targets(
    selector: &ProgramSelector,
) -> Result<BTreeSet<String>> {
    validate_selector(selector)?;
    Ok(targets_for(&scan().await?, selector))
}

pub(crate) async fn program_has_target(
    selector: &ProgramSelector,
    target: SocketAddr,
) -> Result<bool> {
    Ok(targets_for(&scan().await?, selector).contains(&target.to_string()))
}

fn targets_for(programs: &[Program], selector: &ProgramSelector) -> BTreeSet<String> {
    programs
        .iter()
        .filter(|program| selector.matches(&program.view))
        .flat_map(|program| &program.targets)
        .map(ToString::to_string)
        .collect()
}

fn retarget(endpoint: &mut ServiceEndpoint, target: String) -> Result<()> {
    if let Some(web_url) = &mut endpoint.web_url {
        let mut url = url::Url::parse(web_url).map_err(|_| CoreError::internal())?;
        url.set_port(Some(loopback_address(&target)?.port()))
            .map_err(|_| CoreError::internal())?;
        *web_url = url.to_string();
    }
    endpoint.target = target;
    Ok(())
}

pub(super) fn reconcile(
    mut endpoints: Vec<ServiceEndpoint>,
    mut observed: BTreeSet<String>,
) -> Result<Vec<ServiceEndpoint>> {
    let mut missing = Vec::new();
    for (index, endpoint) in endpoints.iter_mut().enumerate() {
        endpoint.state = if observed.remove(&endpoint.target) {
            EndpointState::Ready
        } else {
            missing.push(index);
            EndpointState::Waiting
        };
    }
    // Only a single disappearing target and single new target can be matched
    // unambiguously from listener ownership alone.
    if let [index] = missing.as_slice()
        && observed.len() == 1
    {
        retarget(
            &mut endpoints[*index],
            observed.pop_first().expect("one observed address"),
        )?;
        endpoints[*index].state = EndpointState::Ready;
    } else if !missing.is_empty() && !observed.is_empty() {
        for index in missing {
            endpoints[index].state = EndpointState::NeedsMapping;
        }
    } else {
        endpoints.extend(
            observed
                .into_iter()
                .take(32usize.saturating_sub(endpoints.len()))
                .map(|target| ServiceEndpoint {
                    protocol: crate::Protocol::Tcp,
                    channel: None,
                    id: uuid::Uuid::new_v4().to_string(),
                    name: None,
                    target,
                    web_url: None,
                    state: EndpointState::Ready,
                }),
        );
    }
    Ok(endpoints)
}

#[derive(Default)]
struct Observation {
    programs: Vec<Program>,
    sunshine: HashSet<u16>,
}

async fn scan() -> Result<Vec<Program>> {
    let result = tokio::task::spawn_blocking(|| scan_blocking(true, false))
        .await
        .map_err(|_| CoreError::internal())??;
    Ok(result.programs)
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn listeners_snapshot() -> Result<HashSet<listeners::Listener>> {
    listeners::get_all()
        .map_err(|_| CoreError::new("PROGRAM_SCAN_FAILED", "Could not read listening ports"))
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn local_address(listener: &listeners::Listener) -> Option<SocketAddr> {
    use listeners::{Protocol, SocketState};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    if listener.process.pid == std::process::id() || listener.socket.port() == 0 {
        return None;
    }
    match listener.protocol {
        Protocol::TCP if listener.state != SocketState::Listen => return None,
        Protocol::UDP if listener.state == SocketState::Established => return None,
        _ => {}
    }
    let ip = match listener.socket.ip() {
        ip if ip.is_loopback() => ip,
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        _ => return None,
    };
    Some(SocketAddr::new(ip, listener.socket.port()))
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn scan_blocking(programs: bool, sunshine: bool) -> Result<Observation> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let listening = listeners_snapshot()?;
    let mut observed = Observation::default();
    if sunshine {
        observed.sunshine = crate::adapter::discovery::sunshine_ports(&listening);
    }
    if !programs {
        return Ok(observed);
    }
    let mut addresses = BTreeMap::<u32, BTreeMap<u16, SocketAddr>>::new();
    for listener in listening {
        if listener.protocol != listeners::Protocol::TCP {
            continue;
        }
        let Some(target) = local_address(&listener) else {
            continue;
        };
        addresses
            .entry(listener.process.pid)
            .or_default()
            .entry(target.port())
            .and_modify(|old| *old = (*old).min(target))
            .or_insert(target);
    }
    let pids: Vec<_> = addresses.keys().copied().map(Pid::from_u32).collect();
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cwd(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let mut programs: Vec<_> = addresses
        .into_iter()
        .filter_map(|(pid, addresses)| {
            let process = system.process(Pid::from_u32(pid))?;
            let executable = process.exe()?.to_str()?.to_owned();
            let directory = process
                .cwd()
                .and_then(|cwd| cwd.to_str())
                .map(str::to_owned);
            Some(Program {
                view: ListeningProgram {
                    pid,
                    name: process.name().to_string_lossy().into_owned(),
                    executable,
                    directory,
                    arguments: process
                        .cmd()
                        .iter()
                        .skip(1)
                        .map(|arg| arg.to_string_lossy().into_owned())
                        .collect(),
                    ports: addresses.keys().copied().collect(),
                },
                targets: addresses.into_values().collect(),
            })
        })
        .collect();
    programs.sort_by(|a, b| (&a.view.name, a.view.pid).cmp(&(&b.view.name, b.view.pid)));
    observed.programs = programs;
    Ok(observed)
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn scan_blocking(_: bool, _: bool) -> Result<Observation> {
    Ok(Observation::default())
}
