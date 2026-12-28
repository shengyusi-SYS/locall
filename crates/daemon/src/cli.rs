use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use clap::{
    Args, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use locall_core::{
    CoreError, CreateService, Device, EndpointInput, LinkMode, Pairing as PairingView,
    PairingState, Parallelism, ProgramSelector, ProgramTargetMapping, Protocol, ProvidedService,
    RemoteService, Service, ServiceRule,
};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::control::{Control, Options, stdin};

mod adapters;
mod connection;
mod entry;
pub(crate) mod interactive;
mod invite_qr;
mod links;
mod list;
mod measurement;
mod network;
mod pair;
use pair::{Pair, execute as pair};
mod selector;
use selector::{resolve, resolve_device, unique_label};
mod service_update;
mod settings;
mod share;
mod table;
mod target;

#[derive(Subcommand)]
pub(crate) enum ManageCommand {
    #[command(about = tr!("help.pair"))]
    Pair {
        #[command(subcommand)]
        command: Option<Pair>,
    },
    #[command(about = tr!("help.device"))]
    #[command(subcommand)]
    Device(DeviceCommand),
    #[command(about = tr!("help.service"))]
    #[command(subcommand)]
    Service(ServiceCommand),
    #[command(subcommand, about = tr!("help.shareLinks"))]
    Share(share::Command),
    #[command(about = tr!("help.adapter"))]
    #[command(subcommand)]
    Adapter(adapters::Command),
    #[command(about = tr!("help.entry"))]
    #[command(subcommand)]
    Entry(entry::Command),
    #[command(about = tr!("help.programs"))]
    Programs,
    #[command(about = tr!("help.settings"))]
    #[command(subcommand)]
    Settings(settings::Settings),
    #[command(about = tr!("help.forwarding"))]
    #[command(subcommand)]
    Forwarding(Forwarding),
    #[command(about = tr!("help.links"))]
    Links(links::Links),
    #[command(about = tr!("help.diagnostics"))]
    Diagnostics {
        #[arg(help = tr!("help.output"))]
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    #[command(about = tr!("help.password"))]
    Password {
        #[arg(help = tr!("help.newPasswordStdin"))]
        #[arg(long)]
        password_stdin: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum DeviceCommand {
    #[command(about = tr!("help.devices"))]
    List,
    #[command(about = tr!("help.addresses"))]
    Addresses {
        #[arg(help = tr!("help.deviceId"))]
        device: String,
        #[arg(long, value_name = "HOST[:PORT]", help = tr!("help.setAddresses", port = locall_core::DEFAULT_DIRECT_PORT), conflicts_with="clear")]
        set: Vec<String>,
        #[arg(long, help = tr!("help.clearAddresses"))]
        clear: bool,
    },
    #[command(about = tr!("help.alias"))]
    Rename {
        device: String,
        name: Option<String>,
    },
    #[command(about = tr!("help.unpair"))]
    Remove { device: String },
}

#[derive(Args)]
pub(crate) struct ListOptions {
    #[arg(help = tr!("help.filterDevice"))]
    #[arg(long)]
    device: Option<String>,
    #[arg(help = tr!("help.filterService"))]
    #[arg(long)]
    service: Option<String>,
    #[arg(help = tr!("help.portDetails"))]
    #[arg(long)]
    details: bool,
}

#[derive(Subcommand)]
pub(crate) enum ServiceCommand {
    #[command(about = tr!("help.services"))]
    List(ListOptions),
    #[command(about = tr!("help.add"))]
    #[command(
        after_help = tr!("help.addExamples")
    )]
    Add(AddService),
    #[command(about = tr!("help.tune"))]
    #[command(
        after_help = tr!("help.tuneExamples")
    )]
    Tune(settings::TuneService),
    #[command(about = tr!("help.update"))]
    #[command(
        override_usage = "locall service update <SERVICE> [OPTIONS]",
        group(clap::ArgGroup::new("update").required(true).multiple(true).args(["enabled", "name", "target", "endpoint", "web_url", "link", "parallel", "file", "adapter", "base_port"]))
    )]
    Update(service_update::Update),
    #[command(about = tr!("help.remove"))]
    Remove { service: String },
    #[command(about = tr!("help.share"))]
    #[command(after_help = tr!("help.shareExample"))]
    Share(share::Create),
    #[command(about = tr!("help.unshare"))]
    Unshare { service: String, device: String },
    #[command(about = tr!("help.grants"))]
    Grants {
        service: String,
        #[arg(help = tr!("help.filterUser"))]
        #[arg(long)]
        device: Option<String>,
        #[arg(help = tr!("help.details"))]
        #[arg(long)]
        details: bool,
        #[arg(help = tr!("help.watch"))]
        #[arg(long)]
        watch: bool,
    },
    #[command(about = tr!("help.measureUser"))]
    Measure {
        #[arg(help = tr!("help.serviceId"))]
        service: String,
        #[arg(help = tr!("help.connectedDevice"))]
        device: Option<String>,
        #[arg(help = tr!("help.sustained"))]
        #[arg(long)]
        sustained: bool,
    },
    #[command(about = tr!("help.remote"))]
    Remote {
        device: Option<String>,
        #[arg(help = tr!("help.endpoints"))]
        #[arg(long)]
        details: bool,
        #[arg(help = tr!("help.refresh"))]
        #[arg(long)]
        refresh: bool,
    },
    #[command(about = tr!("help.targets"))]
    Targets { service: String },
    #[command(about = tr!("help.map"))]
    Map {
        service: String,
        #[arg(long, required = true, value_name = "ENDPOINT=ADDRESS", value_parser = target_mapping)]
        target: Vec<ProgramTargetMapping>,
    },
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("rule").args(["target", "program", "endpoint", "file", "adapter"])))]
pub(crate) struct AddService {
    #[arg(help = tr!("help.target"))]
    target: Option<String>,
    #[arg(long, requires = "target", help = tr!("help.fixedPort"))]
    fixed: bool,
    #[arg(help = tr!("help.serviceName"))]
    #[arg(long, conflicts_with = "file")]
    name: Option<String>,
    #[arg(help = tr!("help.fromAdapter"))]
    #[arg(long, value_name = "ID")]
    adapter: Option<String>,
    #[arg(help = tr!("help.basePort"))]
    #[arg(long, requires = "adapter")]
    base_port: Option<u16>,
    #[arg(help = tr!("help.program"))]
    #[arg(long)]
    program: Option<String>,
    #[arg(help = tr!("help.directory"))]
    #[arg(long, requires = "program")]
    directory: Option<String>,
    #[arg(help = tr!("help.argument"))]
    #[arg(long, requires = "program", allow_hyphen_values = true)]
    argument: Vec<String>,
    #[arg(help = tr!("help.webUrl"))]
    #[arg(long, requires = "program")]
    web_url: Option<String>,
    #[arg(help = tr!("help.endpoint"))]
    #[arg(long, value_name = "NAME=ADDRESS")]
    endpoint: Vec<String>,
    #[arg(help = tr!("help.link"))]
    #[arg(long, conflicts_with = "file", value_parser = link_parser())]
    link: Option<LinkMode>,
    #[arg(help = tr!("help.parallel"))]
    #[arg(long, value_name = "PORTS", conflicts_with = "file", value_parser = parallel_parser())]
    parallel: Option<Parallelism>,
    #[arg(help = tr!("help.file"))]
    #[arg(long)]
    file: Option<PathBuf>,
}

#[derive(Subcommand)]
pub(crate) enum Forwarding {
    #[command(about = tr!("help.resume"))]
    Start,
    #[command(about = tr!("help.pause"))]
    Stop,
    #[command(about = tr!("help.reload"))]
    Restart,
}

pub(crate) async fn execute(
    command: ManageCommand,
    data_dir: &Path,
    options: &Options,
) -> Result<()> {
    if let ManageCommand::Adapter(adapters::Command::Test(sample)) = command {
        return sample.test(options.json).await;
    }
    let help = match &command {
        ManageCommand::Pair { command: None } => Some("locall pair --help"),
        ManageCommand::Links(args) if args.choose => Some("locall links --help"),
        ManageCommand::Service(ServiceCommand::Share(args)) if args.guided() => {
            Some("locall service share --help")
        }
        ManageCommand::Service(ServiceCommand::Add(args)) if args.guided() => {
            Some("locall service add --help")
        }
        ManageCommand::Entry(entry::Command::Use {
            device, service, ..
        }) if device.is_none() || service.is_none() => Some("locall entry use --help"),
        _ => None,
    };
    if let Some(help) = help
        && !interactive::available(options.json)
    {
        bail!(CoreError::invalid(tr!("error.missingArgs", help = help)));
    }
    let control = Control::connect(data_dir, options).await?;
    let result = execute_command(&control, command, options.json).await;
    control.logout().await;
    result
}

async fn execute_command(
    control: &Control,
    command: ManageCommand,
    json_output: bool,
) -> Result<()> {
    match command {
        ManageCommand::Pair {
            command: Some(command),
        } => pair(control, command, json_output).await,
        ManageCommand::Pair { command: None } => {
            if let Some(command) = interactive::pairing(control).await? {
                pair(control, command, json_output).await?;
            }
            Ok(())
        }
        ManageCommand::Service(command) => service(control, command, json_output).await,
        ManageCommand::Share(command) => share::execute(control, command, json_output).await,
        ManageCommand::Adapter(command) => adapters::execute(control, command, json_output).await,
        ManageCommand::Entry(command) => entry::execute(control, command, json_output).await,
        ManageCommand::Device(command) => {
            let (value, message) = match command {
                DeviceCommand::List if !json_output => return list::devices(control).await,
                DeviceCommand::List => (control.get(&["devices"]).await?, ""),
                DeviceCommand::Addresses { device, set, clear } => {
                    let current = find_device(control, &device).await?;
                    let updated: Device = if clear || !set.is_empty() {
                        serde_json::from_value(
                            control
                                .send(
                                    Method::PUT,
                                    &["devices", &current.peer_id, "addresses"],
                                    &set,
                                )
                                .await?,
                        )?
                    } else {
                        current
                    };
                    if json_output {
                        return show(json!(updated), true, &[], "");
                    }
                    let addresses = if updated.fixed_addresses.is_empty() {
                        tr!("device.noAddresses").to_owned()
                    } else {
                        updated.fixed_addresses.join("\n")
                    };
                    writeln!(io::stdout(), "{addresses}")?;
                    return Ok(());
                }
                DeviceCommand::Rename { device, name } => {
                    let id = device_id(control, &device).await?;
                    (
                        control
                            .send(
                                Method::PATCH,
                                &["devices", &id],
                                &json!({ "alias": name.unwrap_or_default() }),
                            )
                            .await?,
                        "",
                    )
                }
                DeviceCommand::Remove { device } => {
                    let id = device_id(control, &device).await?;
                    (
                        control.send(Method::DELETE, &["devices", &id], &()).await?,
                        tr!("device.removed"),
                    )
                }
            };
            show(value, json_output, &["name", "peer_id"], message)
        }
        ManageCommand::Programs => {
            let mut programs: Vec<Value> = control.get(&["programs"]).await?;
            for program in &mut programs {
                program
                    .as_object_mut()
                    .context(tr!("error.programs"))?
                    .remove("icon");
            }
            show(
                json!(programs),
                json_output,
                &["name", "executable", "directory", "ports"],
                "",
            )
        }
        ManageCommand::Settings(command) => settings::execute(control, command, json_output).await,
        ManageCommand::Forwarding(command) => {
            let action = match command {
                Forwarding::Start => "start",
                Forwarding::Stop => "stop",
                Forwarding::Restart => "restart",
            };
            let value = control
                .send(Method::POST, &["runtime", action], &())
                .await?;
            if !json_output {
                writeln!(
                    io::stdout(),
                    "{}",
                    tr!("status.forwarding", state = runtime_label(&value))
                )?;
                return Ok(());
            }
            show(value, true, &[], "")
        }
        ManageCommand::Links(args) => args.execute(control, json_output).await,
        ManageCommand::Diagnostics { output } => {
            let value: Value = control.get(&["diagnostics", "export"]).await?;
            if let Some(path) = output {
                std::fs::write(&path, serde_json::to_vec_pretty(&value)?)?;
                show(json!({ "path": path }), json_output, &["path"], "")
            } else {
                show(value, true, &[], "")
            }
        }
        ManageCommand::Password { password_stdin } => {
            let new = crate::read_password(password_stdin)?;
            let result = control
                .send(
                    Method::PUT,
                    &["password"],
                    &json!({
                        "current_password": control.remote_password(), "new_password": new,
                    }),
                )
                .await?;
            show(result, json_output, &[], tr!("auth.updated"))
        }
    }
}

fn link_parser() -> impl TypedValueParser<Value = LinkMode> {
    PossibleValuesParser::new(["auto", "udp", "tcp", "relay"]).map(|value| match value.as_str() {
        "udp" => LinkMode::Udp,
        "tcp" => LinkMode::Tcp,
        "relay" => LinkMode::Relay,
        _ => LinkMode::Auto,
    })
}

fn parallel_parser() -> impl TypedValueParser<Value = Parallelism> {
    PossibleValuesParser::new(["1", "2", "4"]).map(|value| match value.as_str() {
        "2" => Parallelism::Dual,
        "4" => Parallelism::Quad,
        _ => Parallelism::Single,
    })
}

fn policy_label(mode: LinkMode, parallel: Parallelism) -> String {
    let label = link_label(&mode);
    if parallel == Parallelism::Single || mode == LinkMode::Relay {
        label.to_owned()
    } else {
        tr!("link.parallel", mode = label, count = parallel as u8)
    }
}

fn link_label(mode: &LinkMode) -> &'static str {
    match mode {
        LinkMode::Auto => tr!("common.auto"),
        LinkMode::Udp => tr!("link.udpOnly"),
        LinkMode::Tcp => tr!("link.tcpOnly"),
        LinkMode::Relay => tr!("link.relayOnly"),
    }
}

async fn service(control: &Control, command: ServiceCommand, json_output: bool) -> Result<()> {
    let (value, message) = match command {
        ServiceCommand::List(options) => {
            return list::services(control, &options, json_output).await;
        }
        ServiceCommand::Add(args) => {
            let guided = args.guided();
            let request = if guided {
                let Some(request) = interactive::add_service(
                    control,
                    args.name,
                    args.link,
                    args.parallel.unwrap_or_default(),
                )
                .await?
                else {
                    return Ok(());
                };
                request
            } else {
                args.request(control, json_output).await?
            };
            let result = control.send(Method::POST, &["services"], &request).await?;
            if !guided {
                return show_saved_service(result, json_output);
            }
            let service = serde_json::from_value(result)?;
            writeln!(io::stdout(), "{}", list::saved_service(&service))?;
            let choice =
                interactive::choose_device(control, interactive::DevicePurpose::AfterAdd).await?;
            return share::send(control, service, choice, json_output).await;
        }
        ServiceCommand::Tune(args) => return args.execute(control, json_output).await,
        ServiceCommand::Update(update) => return update.execute(control, json_output).await,
        ServiceCommand::Remove { service } => {
            let id = service_id(control, &service).await?;
            (
                control
                    .send(Method::DELETE, &["services", &id], &())
                    .await?,
                tr!("service.removed"),
            )
        }
        ServiceCommand::Share(args) => return args.execute(control, json_output).await,
        ServiceCommand::Unshare { service, device } => {
            let item = find_service(control, &service).await?;
            let peer = find_device(control, &device).await?;
            let result = control
                .send(
                    Method::DELETE,
                    &["services", &item.service.id, "grants", &peer.peer_id],
                    &(),
                )
                .await?;
            let message = tr!(
                "service.unshared",
                service = item.service.name,
                device = peer.name
            );
            return show(result, json_output, &[], &message);
        }
        ServiceCommand::Grants {
            service,
            device,
            details,
            watch,
        } => {
            let id = service_id(control, &service).await?;
            return list::grants(control, &id, device.as_deref(), details, watch, json_output)
                .await;
        }
        ServiceCommand::Measure {
            service,
            device,
            sustained,
        } => {
            return measurement::shared(
                control,
                &service,
                device.as_deref(),
                sustained,
                json_output,
            )
            .await;
        }
        ServiceCommand::Remote {
            device,
            details,
            refresh,
        } => {
            return list::remote(control, device.as_deref(), details, refresh, json_output).await;
        }
        ServiceCommand::Targets { service } => {
            let id = service_id(control, &service).await?;
            (
                control.get(&["services", &id, "program-targets"]).await?,
                "",
            )
        }
        ServiceCommand::Map { service, target } => {
            let id = service_id(control, &service).await?;
            (
                control
                    .send(
                        Method::PUT,
                        &["services", &id, "program-targets"],
                        &json!({ "mappings": target }),
                    )
                    .await?,
                tr!("service.mapped"),
            )
        }
    };
    show(value, json_output, &[], message)
}

fn show_saved_service(value: Value, json_output: bool) -> Result<()> {
    if json_output {
        return show(value, true, &[], "");
    }
    let service: Service = serde_json::from_value(value)?;
    writeln!(io::stdout(), "{}", list::saved_service(&service))?;
    Ok(())
}

impl AddService {
    fn guided(&self) -> bool {
        self.target.is_none()
            && self.adapter.is_none()
            && self.program.is_none()
            && self.endpoint.is_empty()
            && self.file.is_none()
    }

    async fn request(self, control: &Control, json: bool) -> Result<CreateService> {
        if let Some(path) = self.file {
            return json_file(&path);
        }
        let mut targets = target::Targets::new(control, json);
        let (name, rule) = if let Some(id) = self.adapter {
            let package = adapters::find(control, &id).await?;
            let rule = adapters::rule(package.digest, self.base_port.unwrap_or(package.base_port));
            (self.name.unwrap_or(package.name), rule)
        } else if let Some(target) = self.target {
            let endpoint = targets.resolve(&target, None).await?;
            let name = self.name.unwrap_or_else(|| target::name(&endpoint));
            (name, target::single(endpoint, self.fixed))
        } else if let Some(executable) = self.program {
            let name = self
                .name
                .or_else(|| {
                    self.directory
                        .as_deref()
                        .unwrap_or(&executable)
                        .rsplit(['/', '\\'])
                        .find(|name| !name.is_empty())
                        .map(str::to_owned)
                })
                .context(tr!("service.nameProgram"))?;
            let program = ProgramSelector {
                executable,
                directory: self.directory,
                arguments: self.argument,
            };
            (
                name,
                ServiceRule::Program {
                    program,
                    web_url: self.web_url,
                },
            )
        } else {
            let name = self.name.context(tr!("service.nameCustom"))?;
            let mut endpoints = Vec::new();
            for value in &self.endpoint {
                let (name, target) = key_value(value)?;
                endpoints.push(EndpointInput {
                    name: Some(name.into()),
                    ..targets.resolve(target, None).await?
                });
            }
            (
                name,
                ServiceRule::Service {
                    adapter: None,
                    endpoints,
                },
            )
        };
        Ok(CreateService {
            name,
            rule,
            link_mode: self.link.unwrap_or_default(),
            parallel: self.parallel.unwrap_or_default(),
        })
    }
}

async fn remote_services(
    control: &Control,
    peer: Option<&str>,
    refresh: bool,
) -> Result<Vec<RemoteService>> {
    let mut query = Vec::new();
    if refresh {
        query.push(("refresh", "true"));
    }
    if let Some(peer) = peer {
        query.push(("peer_id", peer));
    }
    control.query(&["remote-services"], &query).await
}

async fn device_id(control: &Control, identifier: &str) -> Result<String> {
    Ok(find_device(control, identifier).await?.peer_id)
}

async fn find_device(control: &Control, identifier: &str) -> Result<Device> {
    let devices: Vec<Device> = control.get(&["devices"]).await?;
    resolve_device(&devices, identifier).cloned()
}

async fn service_id(control: &Control, identifier: &str) -> Result<String> {
    Ok(find_service(control, identifier).await?.service.id)
}

async fn find_service(control: &Control, identifier: &str) -> Result<ProvidedService> {
    let services: Vec<ProvidedService> = control.get(&["services"]).await?;
    resolve(
        &services,
        identifier,
        |item| &item.service.id,
        |item| &item.service.name,
    )
    .cloned()
}

fn key_value(value: &str) -> Result<(&str, &str)> {
    value
        .split_once('=')
        .filter(|(key, value)| !key.is_empty() && !value.is_empty())
        .context(tr!("error.keyValue"))
}

fn target_mapping(value: &str) -> Result<ProgramTargetMapping> {
    let (endpoint_id, target) = key_value(value)?;
    let endpoint = target::parse(target)?;
    if endpoint.protocol != Protocol::Tcp {
        bail!(tr!("error.tcpOnly"));
    }
    Ok(ProgramTargetMapping {
        endpoint_id: endpoint_id.into(),
        target: endpoint.target,
    })
}

fn json_file<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = if path == Path::new("-") {
        stdin()?.into_bytes()
    } else {
        std::fs::read(path)?
    };
    serde_json::from_slice(&bytes).with_context(|| tr!("error.config", file = path.display()))
}

pub(crate) fn show(value: Value, json_output: bool, fields: &[&str], message: &str) -> Result<()> {
    if json_output || (fields.is_empty() && message.is_empty()) {
        writeln!(io::stdout(), "{}", serde_json::to_string_pretty(&value)?)?;
    } else if !message.is_empty() {
        writeln!(io::stdout(), "{message}")?;
    } else if let Some(rows) = value.as_array() {
        if rows.is_empty() {
            writeln!(io::stdout(), "{}", tr!("common.empty"))?;
        }
        for row in rows {
            print_row(row, fields)?;
        }
    } else {
        print_row(&value, fields)?;
    }
    Ok(())
}

fn print_row(row: &Value, fields: &[&str]) -> io::Result<()> {
    let columns = fields
        .iter()
        .filter_map(|field| {
            let value = row.get(field)?;
            (!value.is_null()).then(|| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string())
            })
        })
        .collect::<Vec<_>>();
    writeln!(io::stdout(), "{}", columns.join("  "))
}

pub(crate) fn runtime_label(node: &Value) -> String {
    let label = match node["runtime"].as_str() {
        Some("running") => tr!("status.running"),
        Some("waiting") => tr!("status.waiting"),
        Some("starting") => tr!("status.starting"),
        Some("stopping") => tr!("status.stopping"),
        Some("failed") => tr!("status.failed"),
        _ => tr!("status.stopped"),
    };
    match node
        .get("mobile_network")
        .and_then(|kind| serde_json::from_value(kind.clone()).ok())
    {
        Some(kind) => format!("{label} · {}", network::kind(kind)),
        None => label.to_owned(),
    }
}

#[test]
fn service_switches_are_standalone_edits() {
    use clap::Parser;
    for args in [
        "locall service update Docs --enabled false",
        "locall entry update 12345678 --service-enabled true",
    ] {
        crate::Cli::try_parse_from(args.split_whitespace()).unwrap();
    }
}
