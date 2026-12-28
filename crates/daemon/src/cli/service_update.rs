//! Build an edit from command-line inputs. The node resolves its targets and sharing impact.
use super::{
    Control, adapters, find_service, interactive, json_file, key_value, link_parser,
    list::display_address, parallel_parser, policy_label, show, show_saved_service, target,
    unique_label,
};
use anyhow::{Context, Result, bail};
use clap::Args;
use locall_core::{
    EndpointInput, InstalledAdapter, LinkMode, Parallelism, Service, ServiceKind, ServicePreview,
    ServiceRule, UpdateService,
};
use reqwest::Method;
use std::{
    io::{self, Write},
    path::PathBuf,
};

#[derive(Args)]
pub(crate) struct Update {
    #[arg(help = tr!("help.serviceId"))]
    service: String,
    #[arg(long, conflicts_with = "file", help = tr!("help.serviceEnabled"))]
    enabled: Option<bool>,
    #[arg(help = tr!("help.newName"))]
    #[arg(long, conflicts_with = "file")]
    name: Option<String>,
    #[arg(help = tr!("help.newTarget"))]
    #[arg(long, conflicts_with = "file")]
    target: Option<String>,
    #[arg(help = tr!("help.newEndpoint"))]
    #[arg(long, value_name = "NAME=ADDRESS", conflicts_with_all = ["file", "target", "web_url"])]
    endpoint: Vec<String>,
    #[arg(help = tr!("help.newUrl"))]
    #[arg(long, conflicts_with_all = ["file", "target"])]
    web_url: Option<String>,
    #[arg(help = tr!("help.adapterId"))]
    #[arg(long, conflicts_with_all = ["file", "target", "web_url", "endpoint"])]
    adapter: Option<String>,
    #[arg(help = tr!("help.appBase"))]
    #[arg(long, conflicts_with_all = ["file", "target", "web_url", "endpoint"])]
    base_port: Option<u16>,
    #[arg(help = tr!("help.preview"))]
    #[arg(long, conflicts_with = "yes")]
    preview: bool,
    #[arg(help = tr!("help.yes"))]
    #[arg(short, long)]
    yes: bool,
    #[arg(help = tr!("help.changeLink"))]
    #[arg(long, conflicts_with = "file", value_parser = link_parser())]
    link: Option<LinkMode>,
    #[arg(help = tr!("help.changeParallel"))]
    #[arg(long, value_name = "PORTS", conflicts_with = "file", value_parser = parallel_parser())]
    parallel: Option<Parallelism>,
    #[arg(help = tr!("help.updateFile"))]
    #[arg(long)]
    file: Option<PathBuf>,
}

impl Update {
    pub(super) async fn execute(self, control: &Control, json_output: bool) -> Result<()> {
        let Self {
            service,
            enabled,
            name,
            target,
            endpoint,
            web_url,
            adapter,
            base_port,
            preview,
            yes,
            link,
            parallel,
            file,
        } = self;
        let current = &find_service(control, &service).await?.service;
        let packages = if adapter.is_some() || base_port.is_some() || file.is_some() {
            control.get::<Vec<InstalledAdapter>>(&["adapters"]).await?
        } else {
            vec![]
        };
        let mut request = match file {
            Some(path) => json_file(&path)?,
            None => {
                let mut targets = target::Targets::new(control, json_output);
                let rule = if let Some(id) = adapter {
                    let package = adapters::lookup(&packages, &id)?;
                    let same_app = current.adapter.as_ref().filter(|binding| {
                        packages
                            .iter()
                            .any(|p| p.digest == binding.digest && p.id == package.id)
                    });
                    let base = base_port
                        .or_else(|| same_app.map(|b| b.base_port))
                        .unwrap_or(package.base_port);
                    Some(adapters::rule(package.digest.clone(), base))
                } else if let Some(base) = base_port {
                    let binding = current.adapter.as_ref().context(tr!("update.base"))?;
                    Some(adapters::rule(binding.digest.clone(), base))
                } else if !endpoint.is_empty() {
                    Some(edit_service_endpoints(current, &endpoint, &mut targets).await?)
                } else if let Some(web_url) = web_url {
                    let program = current.program.clone().context(tr!("update.url"))?;
                    Some(ServiceRule::Program {
                        program,
                        web_url: Some(web_url),
                    })
                } else if let Some(target) = target {
                    if current.adapter.is_some() {
                        bail!(tr!("update.channels"));
                    }
                    let [previous] = current.endpoints.as_slice() else {
                        bail!(tr!("update.target"));
                    };
                    if current.kind == ServiceKind::Program {
                        bail!(tr!("update.target"));
                    }
                    let endpoint = EndpointInput {
                        id: Some(previous.id.clone()),
                        name: previous.name.clone(),
                        ..targets.resolve(&target, Some(previous.protocol)).await?
                    };
                    Some(target::single(endpoint, current.kind == ServiceKind::Port))
                } else {
                    None
                };
                UpdateService {
                    enabled,
                    name,
                    rule,
                    link_mode: link,
                    parallel,
                    ..Default::default()
                }
            }
        };
        if request.rule.is_some() {
            request
                .expected_rule_revision
                .get_or_insert(current.rule_revision);
        }
        if preview || (request.rule.is_some() && !yes) {
            let value = control
                .send(
                    Method::POST,
                    &["services", &current.id, "preview"],
                    &request,
                )
                .await?;
            if preview && json_output {
                return show(value, true, &[], "");
            }
            let change: ServicePreview = serde_json::from_value(value)?;
            let confirm = current.adapter.as_ref().map(|a| &a.digest)
                != change.service.adapter.as_ref().map(|a| &a.digest)
                || !change.affected.is_empty();
            if !json_output && (preview || confirm) {
                print_change(current, &change, &packages)?;
            }
            if preview
                || (confirm
                    && !interactive::confirm_change(
                        tr!("update.confirm"),
                        json_output,
                        "CONFIRMATION_REQUIRED",
                    )?)
            {
                return Ok(());
            }
            request.expected_revocations = Some(
                change
                    .affected
                    .into_iter()
                    .map(|user| user.peer_id)
                    .collect(),
            );
        }
        let result = control
            .send(Method::PATCH, &["services", &current.id], &request)
            .await?;
        show_saved_service(result, json_output)
    }
}

fn print_change(
    current: &Service,
    change: &ServicePreview,
    packages: &[InstalledAdapter],
) -> Result<()> {
    let mut out = io::stdout().lock();
    for (label, service) in [
        (tr!("update.current"), current),
        (tr!("update.new"), &change.service),
    ] {
        writeln!(
            out,
            "{label} {} · {}",
            service.name,
            policy_label(service.link_mode, service.parallel)
        )?;
        if current.enabled != change.service.enabled {
            writeln!(
                out,
                "  {}",
                if service.enabled {
                    tr!("common.on")
                } else {
                    tr!("common.off")
                }
            )?;
        }
        if let Some(binding) = &service.adapter
            && let Some(p) = packages.iter().find(|p| p.digest == binding.digest)
        {
            writeln!(
                out,
                "  {} {} · {} · {}",
                p.name,
                p.version,
                unique_label(&p.digest),
                adapters::roles(p.provider_script, p.client_script)
            )?;
        }
        if let Some(program) = &service.program {
            writeln!(out, "  {}", program.executable)?;
            if let Some(directory) = &program.directory {
                writeln!(out, "{}", tr!("update.directory", directory = directory))?;
            }
            if !program.arguments.is_empty() {
                writeln!(
                    out,
                    "{}",
                    tr!("update.arguments", arguments = program.arguments.join(" "))
                )?;
            }
        }
        for endpoint in &service.endpoints {
            let address = display_address(
                endpoint.protocol,
                endpoint.web_url.as_ref().unwrap_or(&endpoint.target),
            );
            match &endpoint.name {
                Some(name) => writeln!(out, "  {name} · {address}")?,
                None => writeln!(out, "  {address}")?,
            }
        }
    }
    if !change.affected.is_empty() {
        let names = change
            .affected
            .iter()
            .map(|u| u.name.as_str())
            .collect::<Vec<_>>();
        writeln!(
            out,
            "{}",
            tr!(
                "update.revoke",
                devices = names.join(tr!("common.separator"))
            )
        )?;
    } else if change.removes_endpoints && !change.replaces_target {
        writeln!(out, "{}", tr!("update.remove"))?;
    }
    Ok(())
}

async fn edit_service_endpoints(
    service: &Service,
    updates: &[String],
    targets: &mut target::Targets<'_>,
) -> Result<ServiceRule> {
    if service.adapter.is_some() {
        bail!(tr!("update.channels"));
    }
    if service.kind != ServiceKind::Service {
        bail!(tr!("update.port"));
    }
    let mut endpoints: Vec<_> = service
        .endpoints
        .iter()
        .map(|endpoint| EndpointInput {
            protocol: endpoint.protocol,
            id: Some(endpoint.id.clone()),
            name: endpoint.name.clone(),
            target: endpoint.target.clone(),
            web_url: endpoint.web_url.clone(),
        })
        .collect();
    for value in updates {
        let (name, target) = key_value(value)?;
        let mut matches = endpoints.iter_mut().filter(|endpoint| {
            endpoint.id.as_deref() == Some(name) || endpoint.name.as_deref() == Some(name)
        });
        let previous = matches.next();
        if matches.next().is_some() {
            bail!(tr!("update.ambiguous", name = name));
        }
        if let Some(previous) = previous {
            let updated = targets.resolve(target, Some(previous.protocol)).await?;
            previous.protocol = updated.protocol;
            previous.target = updated.target;
            previous.web_url = updated.web_url;
        } else {
            endpoints.push(EndpointInput {
                name: Some(name.into()),
                ..targets.resolve(target, None).await?
            });
        }
    }
    Ok(ServiceRule::Service {
        adapter: None,
        endpoints,
    })
}
