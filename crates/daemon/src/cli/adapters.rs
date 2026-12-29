//! Package installation, service adoption and peer script approval are separate actions.
use super::{Control, interactive, json_file, resolve, show, table::table, unique_label};
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use dialoguer::Input;
use locall_core::{
    AdapterBinding, AdapterPackage, CoreError, InstalledAdapter, Protocol, RemoteService,
    ServiceRule,
    adapter::{self, Priority, discovery::ServiceInstance},
};
use reqwest::Method;
use serde_json::json;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub(crate) enum Command {
    #[command(about = tr!("help.adapters"))]
    List {
        #[arg(help = tr!("help.adapterDetails"))]
        #[arg(long)]
        details: bool,
    },
    #[command(about = tr!("help.install"))]
    #[command(after_help = tr!("help.switchAdapter"))]
    Install {
        source: String,
        #[arg(help = tr!("help.previewAdapter"))]
        #[arg(long, conflicts_with = "yes")]
        preview: bool,
        #[arg(help = tr!("help.trustAdapter"))]
        #[arg(short, long)]
        yes: bool,
    },
    #[command(about = tr!("help.instances"))]
    Instances { adapter: String },
    #[command(about = tr!("help.exportAdapter"))]
    Export {
        adapter: String,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    #[command(about = tr!("help.removeAdapter"))]
    Remove { adapter: String },
    #[command(about = tr!("help.testAdapter"))]
    Test(Sample),
}

#[derive(Clone, Copy, ValueEnum)]
enum Role {
    Provider,
    Client,
}

#[derive(Args)]
pub(crate) struct Sample {
    #[arg(help = tr!("help.adapterFile"))]
    file: PathBuf,
    #[arg(help = tr!("help.channel"))]
    #[arg(long)]
    channel: Option<String>,
    #[arg(help = tr!("help.packet"))]
    #[arg(long, value_name = "HEX")]
    packet: String,
    #[arg(long, value_enum, default_value = "provider")]
    role: Role,
}

impl Sample {
    pub(super) async fn test(self, json_output: bool) -> Result<()> {
        let package: AdapterPackage = json_file(&self.file)?;
        package.validate()?;
        let channel = package
            .channels
            .iter()
            .find(|c| {
                c.protocol == Protocol::Udp && self.channel.as_ref().is_none_or(|key| key == &c.key)
            })
            .context(tr!("adapter.udp"))?;
        let source = match self.role {
            Role::Provider => package.provider_script,
            Role::Client => package.client_script,
        }
        .context(tr!("adapter.noScript"))?;
        let packet = hex::decode(self.packet).context(tr!("adapter.hex"))?;
        let size = packet.len();
        adapter::accept_packet(source, channel.key.clone(), packet.into()).await?;
        show(
            json!({"channel": channel.key,"bytes":size,"accepted":true}),
            json_output,
            &[],
            tr!("adapter.accepted"),
        )
    }
}

pub(super) async fn execute(control: &Control, cmd: Command, json_output: bool) -> Result<()> {
    match cmd {
        Command::List { details } => {
            let packages: Vec<InstalledAdapter> = control.get(&["adapters"]).await?;
            if json_output {
                return show(json!(packages), true, &[], "");
            }
            let rows = packages.iter().map(|p| {
                let usage = if p.services.is_empty() {
                    "—".into()
                } else {
                    p.services.join(tr!("common.separator"))
                };
                let extra = if details {
                    format!("  {}", describe(p))
                } else {
                    String::new()
                };
                (
                    [
                        p.name.clone(),
                        p.id.clone(),
                        p.version.clone(),
                        unique_label(&p.digest).into(),
                        usage,
                    ],
                    extra,
                )
            });
            writeln!(
                io::stdout(),
                "{}",
                table(
                    [
                        tr!("common.template"),
                        tr!("common.id"),
                        tr!("adapter.version"),
                        tr!("adapter.digest"),
                        tr!("adapter.services")
                    ],
                    rows,
                    tr!("adapter.empty")
                )
            )?;
            Ok(())
        }
        Command::Install {
            source,
            preview,
            yes,
        } => {
            let package: AdapterPackage =
                if source.starts_with("https://") || source.starts_with("http://") {
                    serde_json::from_value(
                        control
                            .send(Method::POST, &["adapters", "fetch"], &json!({"url":source}))
                            .await?,
                    )?
                } else {
                    json_file(Path::new(&source))?
                };
            if preview {
                return show(
                    json!({"digest":package.digest(), "package":package}),
                    true,
                    &[],
                    "",
                );
            }
            if !yes && (package.provider_script.is_some() || package.client_script.is_some()) {
                let prompt = tr!(
                    "adapter.confirm",
                    name = format_args!("{:?}", package.name),
                    version = format_args!("{:?}", package.version),
                    digest = unique_label(&package.digest()),
                    role = roles(
                        package.provider_script.is_some(),
                        package.client_script.is_some()
                    )
                );
                if !interactive::confirm_change(&prompt, json_output, "ADAPTER_APPROVAL_REQUIRED")?
                {
                    return Ok(());
                }
            }
            let value = control.send(Method::POST, &["adapters"], &package).await?;
            let message = tr!(
                "adapter.installed",
                name = package.name,
                version = package.version,
                digest = unique_label(&package.digest())
            );
            show(value, json_output, &[], &message)
        }
        Command::Instances { adapter } => {
            let package = find(control, &adapter).await?;
            let found = instances(control, &package.digest).await?;
            if !json_output && found.is_empty() {
                writeln!(io::stdout(), "{}", tr!("adapter.noInstances"))?;
                return Ok(());
            }
            show(json!(found), json_output, &["name", "port"], "")
        }
        Command::Export { adapter, output } => {
            let package = find(control, &adapter).await?;
            let data: AdapterPackage = control.get(&["adapters", &package.digest]).await?;
            if let Some(path) = output {
                std::fs::write(&path, serde_json::to_vec_pretty(&data)?)?;
                show(json!({"path": path}), json_output, &["path"], "")
            } else {
                show(json!(data), true, &[], "")
            }
        }
        Command::Remove { adapter } => {
            let package = find(control, &adapter).await?;
            let value = control
                .send(Method::DELETE, &["adapters", &package.digest], &())
                .await?;
            show(value, json_output, &[], tr!("adapter.removed"))
        }
        Command::Test(_) => unreachable!("tested before opening a management session"),
    }
}

pub(super) fn roles(provider: bool, client: bool) -> &'static str {
    match (provider, client) {
        (true, true) => tr!("adapter.both"),
        (true, false) => tr!("adapter.provider"),
        (false, true) => tr!("adapter.client"),
        (false, false) => tr!("adapter.template"),
    }
}

fn describe(package: &InstalledAdapter) -> String {
    let mut parts: Vec<String> = package
        .channels
        .iter()
        .map(|channel| {
            let port = i32::from(package.base_port) + channel.offset;
            let protocol = match channel.protocol {
                Protocol::Udp => "UDP",
                Protocol::Tcp => "TCP",
            };
            let priority = match channel.priority {
                Priority::Interactive => tr!("adapter.interactive"),
                Priority::Media => tr!("adapter.media"),
                Priority::Normal => "",
            };
            let reliable = if channel.reliable {
                tr!("adapter.reliable")
            } else {
                ""
            };
            format!(
                "{} {protocol}/{port}{priority}{reliable}",
                crate::language::channel(package.builtin, &channel.name)
            )
        })
        .collect();
    if let Some(discovery) = &package.discovery {
        parts.push(discovery.clone());
    }
    parts.push(roles(package.provider_script, package.client_script).into());
    parts.join(" · ")
}

pub(super) async fn find(control: &Control, id: &str) -> Result<InstalledAdapter> {
    let packages: Vec<InstalledAdapter> = control.get(&["adapters"]).await?;
    lookup(&packages, id).cloned()
}

pub(super) fn lookup<'a>(
    packages: &'a [InstalledAdapter],
    id: &str,
) -> Result<&'a InstalledAdapter> {
    resolve(packages, id, |p| &p.digest, |p| &p.id)
}

async fn instances(control: &Control, digest: &str) -> Result<Vec<ServiceInstance>> {
    control.get(&["adapters", digest, "instances"]).await
}

pub(super) fn rule(digest: String, base_port: u16) -> ServiceRule {
    ServiceRule::Service {
        adapter: Some(AdapterBinding { digest, base_port }),
        endpoints: vec![],
    }
}

pub(super) async fn choose(control: &Control) -> Result<Option<(ServiceRule, Option<String>)>> {
    let packages: Vec<InstalledAdapter> = control.get(&["adapters"]).await?;
    let Some(index) = interactive::select(tr!("adapter.choose"), &packages, |p| {
        if p.builtin {
            p.name.clone()
        } else {
            format!("{} {} · {}", p.name, p.version, unique_label(&p.digest))
        }
    })?
    else {
        return Ok(None);
    };
    let package = &packages[index];
    if package.discovery.is_some() {
        let options = match instances(control, &package.digest).await {
            Ok(found) => found,
            Err(error) => {
                eprintln!("{error}");
                vec![]
            }
        };
        if !options.is_empty() {
            let mut labels: Vec<_> = options
                .iter()
                .map(|item| format!("{} · {}", item.name, item.port))
                .collect();
            labels.push(tr!("adapter.manual").into());
            let Some(index) = interactive::select(tr!("adapter.instance"), &labels, String::clone)?
            else {
                return Ok(None);
            };
            if let Some(instance) = options.get(index) {
                return Ok(Some((
                    rule(package.digest.clone(), instance.port),
                    Some(instance.name.clone()),
                )));
            }
        }
    }
    let port = Input::<u16>::new()
        .with_prompt(tr!("adapter.base"))
        .default(package.base_port)
        .validate_with(|port: &u16| {
            if *port > 0 {
                Ok(())
            } else {
                Err(tr!("error.port"))
            }
        })
        .interact_text()?;
    Ok(Some((
        rule(package.digest.clone(), port),
        Some(package.name.clone()),
    )))
}

#[derive(Args, Default)]
pub(crate) struct ScriptApproval {
    #[arg(help = tr!("help.review"))]
    #[arg(long, conflicts_with = "approve_script")]
    review_script: bool,
    #[arg(help = tr!("help.approve"))]
    #[arg(long, value_name = "APPROVAL")]
    approve_script: Option<String>,
}

impl ScriptApproval {
    pub(super) fn requested(&self) -> bool {
        self.review_script || self.approve_script.is_some()
    }

    fn checked_approval(
        &self,
        peer: &str,
        package_digest: &str,
        script_digest: &str,
    ) -> Result<String> {
        // Match the scope of the saved approval across services on this provider.
        let revision = serde_json::to_vec(&[peer, package_digest, script_digest])?;
        let approval = format!("v1-{}", adapter::digest(&revision));
        if self
            .approve_script
            .as_ref()
            .is_some_and(|id| id != &approval)
        {
            bail!(CoreError::new(
                "SERVICE_RULE_CHANGED",
                tr!("adapter.mismatch")
            ));
        }
        Ok(approval)
    }

    pub(super) async fn prepare(
        &self,
        control: &Control,
        service: &RemoteService,
        json_output: bool,
    ) -> Result<bool> {
        let Some((package, expected)) = service
            .adapter
            .as_ref()
            .and_then(|p| Some((p, p.client_digest.as_ref()?)))
        else {
            if self.requested() {
                bail!(tr!("adapter.notRequired"));
            }
            return Ok(true);
        };
        let approval = self.checked_approval(&service.peer_id, &package.digest, expected)?;
        if package.approved && !self.review_script {
            return Ok(true);
        }
        if !self.requested() && !interactive::available(json_output) {
            bail!(CoreError::new(
                "ADAPTER_APPROVAL_REQUIRED",
                tr!("adapter.review")
            ));
        }
        let path = ["remote-services", &service.peer_id, &service.id, "script"];
        let script: serde_json::Value = control.get(&path).await?;
        let source = script["source"].as_str().context(tr!("adapter.missing"))?;
        if script["digest"] != package.digest || adapter::digest(source.as_bytes()) != *expected {
            bail!(CoreError::new(
                "SERVICE_RULE_CHANGED",
                tr!("adapter.updated")
            ));
        }
        if self.review_script {
            show(
                json!({
                    "peer_id": service.peer_id,
                    "service": service.name,
                    "adapter": package,
                    "source": source,
                    "approval": approval,
                }),
                true,
                &[],
                "",
            )?;
            return Ok(false);
        }
        if self.approve_script.is_none() {
            let prompt = tr!(
                "adapter.approve",
                peer = unique_label(&service.peer_id),
                adapter = package.id,
                digest = unique_label(&package.digest)
            );
            if !interactive::confirm_change(&prompt, json_output, "ADAPTER_APPROVAL_REQUIRED")? {
                return Ok(false);
            }
        }
        control.send(Method::POST, &path, &script).await?;
        Ok(true)
    }
}

#[test]
fn script_approval_requires_the_reviewed_provider_package_and_source() {
    let package = adapter::digest(b"package");
    let script = adapter::digest(b"source");
    let reviewed = ScriptApproval::default()
        .checked_approval("peer", &package, &script)
        .unwrap();
    let mut request = ScriptApproval {
        review_script: false,
        approve_script: Some(reviewed),
    };
    request.checked_approval("peer", &package, &script).unwrap();
    assert!(
        request
            .checked_approval("other", &package, &script)
            .is_err()
    );
    assert!(request.checked_approval("peer", "other", &script).is_err());
    assert!(request.checked_approval("peer", &package, "other").is_err());
    request.approve_script = Some(package.clone());
    assert!(request.checked_approval("peer", &package, &script).is_err());
}
