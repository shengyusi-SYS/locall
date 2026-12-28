use std::{
    io::{self, Write},
    net::SocketAddr,
    path::PathBuf,
};

use anyhow::Result;
use clap::{
    Args, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use locall_core::{
    AddressProbes, CellularPolicy, Congestion, DEFAULT_DIRECT_PORT, Egress, NetworkSetting,
    ReliableCongestion, ServiceTransport, TransportSettings, UpdateServiceTuning, UpdateSettings,
    UpdateTcp, UpdateTransport,
};
use locall_manage::{HostingState, SettingsView};
use reqwest::Method;
use serde_json::Value;

use super::{Control, connection::congestion_label, json_file, network, show};

#[derive(Subcommand)]
pub(crate) enum Settings {
    #[command(about = tr!("help.showSettings"))]
    Show,
    #[command(about = tr!("help.interfaces"))]
    Interfaces,
    #[command(about = tr!("help.setSettings"))]
    Set(Box<SetSettings>),
}

#[derive(Args)]
#[command(override_usage = "locall settings set [OPTIONS]")]
#[group(required = true, multiple = true)]
pub(crate) struct SetSettings {
    #[arg(long, help = tr!("help.name"), conflicts_with = "file")]
    name: Option<String>,
    #[arg(long, value_name = "IP:PORT", help = tr!("help.listen"), conflicts_with = "file")]
    listen: Option<SocketAddr>,
    #[arg(long, conflicts_with = "file", hide = true)]
    keep_running: Option<bool>,
    #[arg(long, help = tr!("help.onBoot"), conflicts_with = "file")]
    start_on_boot: Option<bool>,
    #[arg(long, help = tr!("help.egress"), conflicts_with_all = ["file", "egress_interface"], value_parser = ["system", "prefer-physical"])]
    egress: Option<String>,
    #[arg(long, help = tr!("help.cellular"), requires = "egress", value_parser = ["fallback", "auto", "never"])]
    cellular: Option<String>,
    #[arg(long, value_name="ID", help=tr!("help.egressInterface"), conflicts_with="file")]
    egress_interface: Option<String>,
    #[arg(long, help=tr!("help.lanDiscovery"), conflicts_with="file")]
    lan_discovery: Option<bool>,
    #[arg(long, value_name = "PORT", help = tr!("help.directPort", port = DEFAULT_DIRECT_PORT), conflicts_with = "file")]
    direct_port: Option<Option<u16>>,
    #[arg(long, help = tr!("help.infrastructure"), conflicts_with = "file", value_parser = ["default", "hybrid", "private"])]
    infrastructure: Option<String>,
    #[arg(long, help = tr!("help.relay"), value_name = "URL", conflicts_with = "file")]
    relay: Vec<String>,
    #[arg(long, help = tr!("help.discovery"), value_name = "URL", conflicts_with = "file")]
    discovery: Vec<String>,
    #[arg(long, help = tr!("help.proxy"), value_name = "URL", conflicts_with = "file")]
    proxy: Option<String>,
    #[arg(long, help = tr!("help.clearProxy"), conflicts_with_all = ["file", "proxy"])]
    clear_proxy: bool,
    #[arg(long, help = tr!("help.probe"), value_name = "URL|auto|disabled", conflicts_with = "file")]
    probe: Vec<String>,
    #[arg(help = tr!("help.resetTcp"))]
    #[arg(long, conflicts_with_all = ["file", "tcp_bind", "tcp_candidate", "tcp_port_mapping"])]
    clear_tcp: bool,
    #[arg(help = tr!("help.portMapping"))]
    #[arg(long, conflicts_with = "file")]
    tcp_port_mapping: Option<bool>,
    #[arg(help = tr!("help.bind"))]
    #[arg(long, value_name = "IP:PORT", conflicts_with = "file")]
    tcp_bind: Option<SocketAddr>,
    #[arg(help = tr!("help.candidate"))]
    #[arg(
        long,
        value_name = "IP:PORT",
        requires = "tcp_bind",
        conflicts_with = "file"
    )]
    tcp_candidate: Option<SocketAddr>,
    #[arg(help = tr!("help.settingsFile"))]
    #[arg(long)]
    file: Option<PathBuf>,
    #[arg(help = tr!("help.congestion"))]
    #[arg(long, help_heading = tr!("settings.tuning"), conflicts_with_all = ["file", "reset_transport"], value_parser = congestion_parser())]
    congestion: Option<Congestion>,
    #[arg(long, help = tr!("help.tcpCongestion"), help_heading = tr!("settings.tuning"), conflicts_with_all = ["file", "reset_transport"], value_parser = reliable_parser())]
    tcp_congestion: Option<ReliableCongestion>,
    #[arg(long, help = tr!("help.relayCongestion"), help_heading = tr!("settings.tuning"), conflicts_with_all = ["file", "reset_transport"], value_parser = reliable_parser())]
    relay_congestion: Option<ReliableCongestion>,
    #[arg(help = tr!("help.streamWindow"))]
    #[arg(long, help_heading = tr!("settings.tuning"), value_name = "MiB", conflicts_with_all = ["file", "reset_transport"], value_parser = window)]
    stream_window: Option<u32>,
    #[arg(help = tr!("help.receiveWindow"))]
    #[arg(long, help_heading = tr!("settings.tuning"), value_name = "MiB", conflicts_with_all = ["file", "reset_transport"], value_parser = window)]
    receive_window: Option<u32>,
    #[arg(help = tr!("help.sendWindow"))]
    #[arg(long, help_heading = tr!("settings.tuning"), value_name = "MiB", conflicts_with_all = ["file", "reset_transport"], value_parser = window)]
    send_window: Option<u32>,
    #[arg(help = tr!("help.brutalUpload"))]
    #[arg(long, help_heading = tr!("settings.tuning"), value_name = "Mbps", conflicts_with_all = ["file", "reset_transport"], value_parser = bandwidth)]
    upload: Option<u32>,
    #[arg(help = tr!("help.brutalDownload"))]
    #[arg(long, help_heading = tr!("settings.tuning"), value_name = "Mbps", conflicts_with_all = ["file", "reset_transport"], value_parser = bandwidth)]
    download: Option<u32>,
    #[arg(help = tr!("help.compensation"))]
    #[arg(long, help_heading = tr!("settings.tuning"), conflicts_with_all = ["file", "reset_transport"])]
    loss_compensation: Option<bool>,
    #[arg(help = tr!("help.resetTransport"))]
    #[arg(long, help_heading = tr!("settings.tuning"), conflicts_with = "file")]
    reset_transport: bool,
}

fn congestion_parser() -> impl TypedValueParser<Value = Congestion> {
    PossibleValuesParser::new(["auto", "cubic", "bbr3", "brutal"]).map(|value| {
        match value.as_str() {
            "cubic" => Congestion::Cubic,
            "bbr3" => Congestion::Bbr3,
            "brutal" => Congestion::Brutal,
            _ => Congestion::Auto,
        }
    })
}

fn reliable_parser() -> impl TypedValueParser<Value = ReliableCongestion> {
    PossibleValuesParser::new(["auto", "cubic", "bbr3"]).map(|value| match value.as_str() {
        "cubic" => ReliableCongestion::Cubic,
        "bbr3" => ReliableCongestion::Bbr3,
        _ => ReliableCongestion::Auto,
    })
}

fn window(value: &str) -> Result<u32, String> {
    quantity(value, "MiB")
}

fn bandwidth(value: &str) -> Result<u32, String> {
    quantity(value, "Mbps")
}

fn quantity(value: &str, unit: &str) -> Result<u32, String> {
    let value = value.to_ascii_lowercase();
    if value == "auto" {
        return Ok(0);
    }
    value
        .strip_suffix(&unit.to_ascii_lowercase())
        .unwrap_or(&value)
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| tr!("error.quantity", unit = unit))
}

impl SetSettings {
    fn update(self) -> Result<UpdateSettings> {
        if let Some(path) = self.file {
            return json_file(&path);
        }
        let transport = if self.reset_transport {
            UpdateTransport {
                congestion: Some(Congestion::Auto),
                tcp_congestion: Some(ReliableCongestion::Auto),
                relay_congestion: Some(ReliableCongestion::Auto),
                stream_window_mib: Some(0),
                receive_window_mib: Some(0),
                send_window_mib: Some(0),
                upload_mbps: Some(0),
                download_mbps: Some(0),
                loss_compensation: Some(true),
            }
        } else {
            UpdateTransport {
                congestion: self.congestion,
                tcp_congestion: self.tcp_congestion,
                relay_congestion: self.relay_congestion,
                stream_window_mib: self.stream_window,
                receive_window_mib: self.receive_window,
                send_window_mib: self.send_window,
                upload_mbps: self.upload,
                download_mbps: self.download,
                loss_compensation: self.loss_compensation,
            }
        };
        let tcp = UpdateTcp {
            disable_port_mapping: if self.clear_tcp {
                Some(false)
            } else {
                self.tcp_port_mapping.map(|enabled| !enabled)
            },
            bind: (self.clear_tcp || self.tcp_bind.is_some()).then_some(self.tcp_bind),
            candidate: self.tcp_bind.map(|_| self.tcp_candidate),
        };
        Ok(UpdateSettings {
            egress: match self.egress.as_deref() {
                Some("system") if self.cellular.is_some() => {
                    anyhow::bail!(tr!("network.requiresPhysical"))
                }
                Some("system") => Some(Egress::System),
                Some(_) => Some(Egress::PreferPhysical {
                    cellular: self.cellular.as_deref().map(|value| match value {
                        "auto" => CellularPolicy::Auto,
                        "never" => CellularPolicy::Never,
                        _ => CellularPolicy::Fallback,
                    }),
                }),
                None => self
                    .egress_interface
                    .map(|interface_id| Egress::Interface { interface_id }),
            },
            direct_port: self
                .direct_port
                .map(|port| port.unwrap_or(DEFAULT_DIRECT_PORT)),
            lan_discovery: self.lan_discovery,
            node_name: self.name,
            management_listen: self.listen.map(|listen| listen.to_string()),
            keep_running: self.keep_running,
            start_on_boot: self.start_on_boot,
            infrastructure_mode: self.infrastructure,
            relay_urls: (!self.relay.is_empty()).then_some(self.relay),
            discovery_urls: (!self.discovery.is_empty()).then_some(self.discovery),
            proxy_url: if self.clear_proxy {
                Some(String::new())
            } else {
                self.proxy
            },
            address_probes: match self.probe.as_slice() {
                [] => None,
                [mode] if mode == "auto" => Some(AddressProbes::Auto),
                [mode] if mode == "disabled" => Some(AddressProbes::Disabled),
                _ => Some(AddressProbes::Custom { urls: self.probe }),
            },
            tcp: (tcp != UpdateTcp::default()).then_some(tcp),
            transport: (transport != UpdateTransport::default()).then_some(transport),
        })
    }
}

#[derive(Args)]
pub(crate) struct TuneService {
    #[arg(help = tr!("help.tuneService"))]
    service: String,
    #[arg(help = tr!("help.tuneDevice"))]
    #[arg(long)]
    device: Option<String>,
    #[arg(long, help = tr!("help.congestion"), value_parser=congestion_parser())]
    congestion: Option<Congestion>,
    #[arg(long, help = tr!("help.tcpCongestion"), value_parser = reliable_parser())]
    tcp_congestion: Option<ReliableCongestion>,
    #[arg(long, help = tr!("help.relayCongestion"), value_parser = reliable_parser())]
    relay_congestion: Option<ReliableCongestion>,
    #[arg(help = tr!("help.upload"))]
    #[arg(long,value_parser=bandwidth)]
    upload: Option<u32>,
    #[arg(help = tr!("help.download"))]
    #[arg(long,value_parser=bandwidth)]
    download: Option<u32>,
    #[arg(help = tr!("help.loss"))]
    #[arg(long)]
    loss_compensation: Option<bool>,
    #[arg(help = tr!("help.inherit"))]
    #[arg(long,value_delimiter=',',value_parser=["congestion","tcp-congestion","relay-congestion","upload","download","loss-compensation"])]
    inherit: Vec<String>,
    #[arg(help = tr!("help.inheritAll"))]
    #[arg(long,conflicts_with_all=["congestion","tcp_congestion","relay_congestion","upload","download","loss_compensation","inherit"])]
    reset: bool,
}

impl TuneService {
    fn patch(&self) -> UpdateServiceTuning {
        fn field<T>(value: Option<T>, inherit: bool) -> Option<Option<T>> {
            if inherit { Some(None) } else { value.map(Some) }
        }
        let inherit = |name: &str| self.reset || self.inherit.iter().any(|field| field == name);
        UpdateServiceTuning {
            congestion: field(self.congestion, inherit("congestion")),
            tcp_congestion: field(self.tcp_congestion, inherit("tcp-congestion")),
            relay_congestion: field(self.relay_congestion, inherit("relay-congestion")),
            upload_mbps: field(self.upload, inherit("upload")),
            download_mbps: field(self.download, inherit("download")),
            loss_compensation: field(self.loss_compensation, inherit("loss-compensation")),
        }
    }

    pub(super) async fn execute(self, control: &Control, json_output: bool) -> Result<()> {
        let patch = self.patch();
        let (id, peer, scope) = if let Some(device) = self.device {
            let peer = super::find_device(control, &device).await?;
            let services = super::remote_services(control, Some(&peer.peer_id), false).await?;
            let service = super::selector::remote_service(&services, &self.service)?;
            let scope = tr!(
                "settings.received",
                service = service.name,
                device = peer.name
            );
            (service.id.clone(), Some(peer.peer_id), scope)
        } else {
            let service = super::find_service(control, &self.service).await?.service;
            let scope = tr!("settings.provided", service = service.name);
            (service.id, None, scope)
        };
        let path = ["services", &id, "transport"];
        let query = peer.as_deref().map(|id| ("peer_id", id));
        let value: Value = if patch == UpdateServiceTuning::default() {
            control.query(&path, query.as_slice()).await?
        } else {
            control
                .send_query(Method::PATCH, &path, query.as_slice(), &patch)
                .await?
        };
        if json_output {
            return show(value, true, &[], "");
        }
        let ServiceTransport {
            overrides,
            effective,
            ..
        } = serde_json::from_value(value)?;
        let inherited = |missing| {
            if missing {
                tr!("settings.inherited")
            } else {
                ""
            }
        };
        let mut output = io::stdout().lock();
        writeln!(output, "{scope}")?;
        for (label, mode, global) in [
            (
                tr!("link.udp"),
                effective.congestion,
                overrides.congestion.is_none(),
            ),
            (
                tr!("link.tcp"),
                effective.tcp_congestion.into(),
                overrides.tcp_congestion.is_none(),
            ),
            (
                tr!("link.relay"),
                effective.relay_congestion.into(),
                overrides.relay_congestion.is_none(),
            ),
        ] {
            writeln!(
                output,
                "{label}  {}{}",
                congestion_label(mode),
                inherited(global)
            )?;
        }
        if effective.congestion == Congestion::Brutal {
            writeln!(
                output,
                "{}",
                tr!(
                    "settings.targets",
                    upload = quantity_label(effective.upload_mbps, "Mbps"),
                    uploadSource = inherited(overrides.upload_mbps.is_none()),
                    download = quantity_label(effective.download_mbps, "Mbps"),
                    downloadSource = inherited(overrides.download_mbps.is_none()),
                    loss = toggle(effective.loss_compensation),
                    lossSource = inherited(overrides.loss_compensation.is_none())
                )
            )?;
        }
        Ok(())
    }
}

fn quantity_label(value: u32, unit: &str) -> String {
    if value == 0 {
        tr!("common.auto").into()
    } else {
        format!("{value} {unit}")
    }
}

fn describe(config: TransportSettings) -> String {
    let mode = if config.tcp_congestion == ReliableCongestion::Auto
        && config.relay_congestion == ReliableCongestion::Auto
    {
        congestion_label(config.congestion).to_owned()
    } else {
        format!(
            "UDP {} · TCP {} · {} {}",
            congestion_label(config.congestion),
            congestion_label(config.tcp_congestion.into()),
            tr!("link.relay"),
            congestion_label(config.relay_congestion.into())
        )
    };
    let mut text = if config.stream_window_mib == 0
        && config.receive_window_mib == 0
        && config.send_window_mib == 0
    {
        mode
    } else {
        tr!(
            "settings.windows",
            mode = mode,
            stream = quantity_label(config.stream_window_mib, "MiB"),
            receive = quantity_label(config.receive_window_mib, "MiB"),
            send = quantity_label(config.send_window_mib, "MiB")
        )
    };
    if config.congestion == Congestion::Brutal {
        text.push_str(&tr!(
            "settings.brutal",
            upload = quantity_label(config.upload_mbps, "Mbps"),
            download = quantity_label(config.download_mbps, "Mbps"),
            loss = toggle(config.loss_compensation)
        ));
    }
    text
}

pub(super) async fn execute(control: &Control, command: Settings, json_output: bool) -> Result<()> {
    let mut value: Value = match command {
        Settings::Show => control.get(&["settings"]).await?,
        Settings::Interfaces => return network::interfaces(control, json_output).await,
        Settings::Set(args) => {
            let update = args.update()?;
            control.send(Method::PATCH, &["settings"], &update).await?
        }
    };
    let hosting = control.get::<HostingState>(&["hosting"]).await;
    if json_output {
        value["start_on_boot"] = hosting
            .as_ref()
            .map(|host| Value::Bool(host.enabled))
            .unwrap_or(Value::Null);
        return show(value, true, &[], "");
    }
    let SettingsView {
        settings,
        network,
        management_pending,
    } = serde_json::from_value(value)?;
    let startup = match hosting {
        Ok(host) if host.supported => toggle(host.enabled).to_owned(),
        Ok(host) => host
            .reason
            .as_deref()
            .map(crate::language::message)
            .unwrap_or_else(|| tr!("settings.unsupported").into()),
        Err(_) => tr!("settings.unknown").into(),
    };
    let mut output = io::stdout().lock();
    writeln!(
        output,
        "{}",
        tr!(
            "settings.summary",
            device = settings.node_name,
            address = settings.management_listen,
            pending = if management_pending {
                tr!("settings.restart")
            } else {
                ""
            },
            startup = startup,
            forwarding = toggle(settings.keep_running),
            infra = match settings.infrastructure_mode.as_str() {
                "private" => tr!("settings.private"),
                "hybrid" => tr!("settings.hybrid"),
                _ => tr!("settings.default"),
            }
        )
    )?;
    let mut egress = network::policy(&settings.egress);
    if let Some(active) = &network.active_egress
        && active != &settings.egress
    {
        egress = tr!(
            "settings.saved",
            actual = network::policy(active),
            saved = egress
        );
    }
    writeln!(
        output,
        "{}",
        tr!(
            "settings.network",
            egress = egress,
            lan = toggle(settings.lan_discovery),
            port = match settings.direct_port {
                0 => tr!("common.off").to_owned(),
                port => port.to_string(),
            }
        )
    )?;
    if let Some(kind) = network.mobile_network {
        writeln!(
            output,
            "{}",
            tr!("network.selected", name = network::kind(kind))
        )?;
    }
    if settings.infrastructure_mode != "default" {
        writeln!(
            output,
            "{}",
            tr!(
                "settings.servers",
                relays = settings.relay_urls.len(),
                discovery = settings.discovery_urls.len()
            )
        )?;
    }
    if !settings.proxy_url.is_empty() {
        writeln!(
            output,
            "{}",
            tr!("settings.proxy", proxy = settings.proxy_url)
        )?;
    }
    let probes = match &settings.address_probes {
        AddressProbes::Auto if settings.infrastructure_mode == "hybrid" => {
            tr!("settings.hybridProbes").to_string()
        }
        AddressProbes::Auto => tr!("settings.relayProbes").to_string(),
        AddressProbes::Disabled => toggle(false).to_string(),
        AddressProbes::Custom { urls } => urls.join(tr!("common.separator")),
    };
    writeln!(output, "{}", tr!("settings.probes", probes = probes))?;
    if settings.tcp.disable_port_mapping || settings.egress.requires_binding() {
        writeln!(output, "{}", tr!("settings.mapping"))?;
    }
    if let Some(bind) = settings.tcp.bind {
        writeln!(output, "{}", tr!("settings.bind", bind = bind))?;
    }
    if let Some(candidate) = settings.tcp.candidate {
        writeln!(
            output,
            "{}",
            tr!("settings.candidate", candidate = candidate)
        )?;
    }
    writeln!(
        output,
        "{}",
        tr!(
            "settings.transport",
            settings = describe(settings.transport)
        )
    )?;
    if let Some(active) = network.active_transport
        && active != settings.transport
    {
        writeln!(
            output,
            "{}",
            tr!("settings.active", active = describe(active))
        )?;
    }
    if !network.network_pending.is_empty() {
        let labels = network
            .network_pending
            .iter()
            .map(|item| match item {
                NetworkSetting::Egress => tr!("network.egress"),
                NetworkSetting::Infrastructure => tr!("settings.infrastructure"),
                NetworkSetting::DirectPort => tr!("settings.directPort"),
                NetworkSetting::Tcp => tr!("settings.tcpPunch"),
                NetworkSetting::Transport => tr!("settings.tuning"),
            })
            .collect::<Vec<_>>();
        writeln!(
            output,
            "{}",
            tr!(
                "settings.pending",
                changes = labels.join(tr!("common.separator"))
            )
        )?;
    }
    Ok(())
}

fn toggle(enabled: bool) -> &'static str {
    if enabled {
        tr!("common.on")
    } else {
        tr!("common.off")
    }
}

#[test]
fn android_mobile_data_option_sets_the_managed_nodes_policy() {
    use clap::Parser;
    let cli = crate::Cli::try_parse_from(
        "locall settings set --egress prefer-physical --cellular never".split_whitespace(),
    )
    .unwrap();
    let Some(crate::Command::Manage(super::ManageCommand::Settings(Settings::Set(args)))) =
        cli.command
    else {
        panic!("expected settings set")
    };
    assert_eq!(
        args.update().unwrap().egress,
        Some(Egress::PreferPhysical {
            cellular: Some(CellularPolicy::Never)
        })
    );
}
