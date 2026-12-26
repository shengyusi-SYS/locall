use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, bail};
use clap::{Args, FromArgMatches, Parser, Subcommand};
use locall_core::{Node, NodeConfig, UpdateSettings};
use locall_manage::{ManageConfig, Management, auth::Backend, management_pool};
use serde::Deserialize;
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

rust_i18n::i18n!("../../locales", fallback = "en");
#[macro_use]
mod language;
mod cli;
mod control;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop;
mod entries;
mod launcher;
#[cfg(windows)]
mod windows_service;

#[derive(Parser)]
#[command(
    name = "locall",
    version,
    about = tr!("help.about"),
    after_help = tr!("help.tip"),
    after_long_help = tr!("help.advanced")
)]
struct Cli {
    #[arg(long, global = true, env = "LOCALL_LANG", value_parser = language::parse,
          help = tr!("help.lang"), help_heading = tr!("help.common"), value_name = "en|zh-CN")]
    lang: Option<String>,
    #[arg(help = tr!("help.dataDir"))]
    #[arg(
        long,
        global = true,
        env = "LOCALL_DATA_DIR",
        help_heading = tr!("help.common")
    )]
    data_dir: Option<PathBuf>,
    #[arg(long, global = true, hide = true)]
    config: Option<PathBuf>,
    #[command(flatten)]
    control: control::Options,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(hide = true)]
    PrintDataDir,
    #[command(about = tr!("help.run"))]
    Run(RunArgs),
    #[command(about = tr!("help.start"))]
    Start,
    #[command(about = tr!("help.stop"))]
    Stop,
    #[command(about = tr!("help.restart"))]
    Restart,
    #[command(about = tr!("help.status"))]
    Status,
    #[command(about = tr!("help.language"))]
    Lang {
        #[arg(value_enum, ignore_case = true, value_name = "LANG", help = tr!("help.preference"))]
        preference: Option<language::Preference>,
    },
    #[command(about = tr!("help.completion"))]
    Completion { shell: clap_complete::Shell },
    #[command(about = tr!("help.init"))]
    #[command(hide = true)]
    Init(PasswordArgs),
    #[command(about = tr!("help.resetPassword"))]
    #[command(hide = true)]
    RecoverPassword(PasswordArgs),
    #[command(about = tr!("help.open"))]
    Open {
        #[arg(help = tr!("help.inviteLink"))]
        uri: Option<String>,
    },
    #[command(hide = true, about = tr!("help.export"))]
    ExportOpenapi {
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    #[cfg(windows)]
    #[command(hide = true, about = tr!("help.scm"))]
    WindowsService {
        #[command(subcommand)]
        command: windows_service::ServiceCommand,
    },
    #[command(flatten)]
    Manage(cli::ManageCommand),
}

#[derive(Args, Clone, Default)]
struct RunArgs {
    #[arg(help = tr!("help.listen"))]
    #[arg(long)]
    listen: Option<SocketAddr>,
    #[arg(help = tr!("help.name"))]
    #[arg(long)]
    name: Option<String>,
    #[arg(help = tr!("help.lan"))]
    #[arg(long)]
    allow_lan: bool,
    #[arg(help = tr!("help.cert"))]
    #[arg(long, requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    #[arg(help = tr!("help.key"))]
    #[arg(long, requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    #[arg(help = tr!("help.webDir"))]
    #[arg(long)]
    web_dir: Option<PathBuf>,
    #[arg(help = tr!("help.origin"))]
    #[arg(long)]
    allow_origin: Vec<String>,
    #[arg(help = tr!("help.stopped"))]
    #[arg(long)]
    stopped: bool,
    /// Open the management page after starting the server.
    #[arg(long, hide = true)]
    open: bool,
    /// Add desktop controls when launched by the user-session host.
    #[arg(long = "desktop", hide = true)]
    desktop: bool,
}

#[derive(Args)]
struct PasswordArgs {
    #[arg(help = tr!("help.passwordStdin"))]
    #[arg(long)]
    password_stdin: bool,
    #[arg(help = tr!("help.initialName"))]
    #[arg(long)]
    name: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(default)]
struct FileConfig {
    data_dir: Option<PathBuf>,
    name: String,
    #[serde(flatten)]
    management: ManageConfig,
    #[serde(skip)]
    management_listen_set: bool,
    #[serde(skip)]
    management_web_dir_set: bool,
}

impl Default for FileConfig {
    fn default() -> Self {
        Self {
            data_dir: None,
            name: String::new(),
            management: ManageConfig::default(),
            management_listen_set: false,
            management_web_dir_set: false,
        }
    }
}

fn main() -> ExitCode {
    language::init();
    let mut matches = language::command()
        .try_get_matches()
        .unwrap_or_else(|err| language::exit(err));
    let cli = Cli::from_arg_matches_mut(&mut matches).unwrap_or_else(|err| language::exit(err));
    if cli.command.is_none() {
        let _ = writeln!(io::stdout(), "{}", tr!("start.guide"));
        return ExitCode::SUCCESS;
    }
    let json = cli.control.json;
    if json {
        // Keep CLI-generated diagnostics in the same language as API errors.
        rust_i18n::set_locale("en");
    }
    match dispatch(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
            {
                return ExitCode::SUCCESS;
            }
            if json {
                let error = error
                    .downcast_ref::<locall_core::CoreError>()
                    .cloned()
                    .unwrap_or_else(|| {
                        locall_core::CoreError::new("CLI_ERROR", format!("{error:#}"))
                    });
                if let Ok(value) = serde_json::to_string(&error) {
                    let _ = writeln!(io::stderr(), "{value}");
                }
            } else if let Some(error) = error.downcast_ref::<locall_core::CoreError>() {
                let _ = writeln!(io::stderr(), "{}", crate::language::message(&error.message));
            } else {
                let _ = writeln!(io::stderr(), "{error:#}");
            }
            ExitCode::FAILURE
        }
    }
}

fn dispatch(cli: Cli) -> Result<()> {
    let runtime = Runtime::new().context(tr!("runtime.start"))?;
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    if matches!(&cli.command, Some(Command::Run(args)) if args.desktop) {
        if cli.lang.is_none() {
            rust_i18n::set_locale(language::system());
        }
        return desktop::run(&runtime, cli);
    }
    run_cli(&runtime, cli)
}

fn run_cli(runtime: &Runtime, cli: Cli) -> Result<()> {
    runtime.block_on(execute(cli, CancellationToken::new(), |_, _, _| Ok(())))
}

async fn execute(
    cli: Cli,
    desktop_exit: CancellationToken,
    started: impl FnOnce(&Node, &str, &CancellationToken) -> Result<()>,
) -> Result<()> {
    let config = match &cli.config {
        Some(path) => {
            let value: serde_json::Value = serde_json::from_slice(
                &std::fs::read(path)
                    .with_context(|| tr!("runtime.readConfig", path = path.display()))?,
            )
            .context(tr!("runtime.json"))?;
            let listen_set = value.get("listen").is_some();
            let web_dir_set = value.get("web_dir").is_some();
            let mut config: FileConfig =
                serde_json::from_value(value).context(tr!("runtime.fields"))?;
            config.management_listen_set = listen_set;
            config.management_web_dir_set = web_dir_set;
            config
        }
        None => FileConfig::default(),
    };
    let data_dir = cli
        .data_dir
        .or(config.data_dir.clone())
        .unwrap_or_else(default_data_dir);
    let web_dir = config
        .management_web_dir_set
        .then_some(config.management.web_dir.as_path());
    let logging = tracing_subscriber::fmt().with_env_filter(
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "locall=info".into()),
    );
    #[cfg(windows)]
    if matches!(
        &cli.command,
        Some(Command::WindowsService {
            command: windows_service::ServiceCommand::Run(_)
        })
    ) {
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(data_dir.join("service.log"))
            .context(tr!("runtime.log"))?;
        logging.with_writer(std::sync::Arc::new(log)).init();
    } else {
        logging.with_writer(io::stderr).init();
    }
    #[cfg(not(windows))]
    logging.with_writer(io::stderr).init();
    match cli.command.expect("command checked in main") {
        Command::PrintDataDir => println!("{}", data_dir.display()),
        Command::ExportOpenapi { output } => {
            let mut json = serde_json::to_vec_pretty(&locall_manage::openapi())?;
            json.push(b'\n');
            if let Some(path) = output {
                std::fs::write(&path, json)
                    .with_context(|| tr!("runtime.api", path = path.display()))?;
            } else {
                io::stdout().write_all(&json)?;
            }
        }
        Command::Init(args) => {
            let password = read_password(args.password_stdin)?;
            let _lock = lock_data_dir(&data_dir)?;
            let mut node_config = NodeConfig::new(&data_dir);
            node_config.name = args.name.unwrap_or(config.name);
            let node = Node::open(node_config).await?;
            let pool = management_pool(&node.database_path()).await?;
            Backend::new(pool).initialize(password).await?;
            println!("{}", tr!("start.initialized", path = data_dir.display()));
            println!("{}", tr!("start.run", path = data_dir.display()));
        }
        Command::RecoverPassword(args) => {
            if args.name.is_some() {
                bail!(tr!("runtime.nameOnly"));
            }
            let password = read_password(args.password_stdin)?;
            let database = data_dir.join("locall.sqlite3");
            if !database.is_file() {
                bail!(tr!("runtime.noData", path = database.display()));
            }
            // Local file access is the recovery authority. No network recovery endpoint is exposed.
            let pool = management_pool(&database).await?;
            Backend::new(pool).replace_password(password).await?;
            println!("{}", tr!("auth.reset"));
        }
        Command::Open { uri } => {
            launcher::open(&data_dir, cli.config.as_deref(), web_dir, uri.as_deref()).await?
        }
        command @ (Command::Start | Command::Restart) => {
            let restart = matches!(command, Command::Restart);
            if cli.control.url.is_some() {
                let action = if restart { "restart" } else { "start" };
                bail!(tr!("start.local", action = action));
            }
            if restart && launcher::running(&data_dir)? {
                launcher::stop(&data_dir, &cli.control).await?;
            }
            let url = launcher::start(&data_dir, cli.config.as_deref(), web_dir).await?;
            let address = url.origin().ascii_serialization();
            cli::show(
                serde_json::json!({ "running": true, "management_url": address }),
                cli.control.json,
                &[],
                &tr!("start.running", address = address),
            )?;
        }
        Command::Stop => {
            launcher::stop(&data_dir, &cli.control).await?;
            cli::show(
                serde_json::json!({ "running": false }),
                cli.control.json,
                &[],
                tr!("start.stopped"),
            )?;
        }
        Command::Status => launcher::status(&data_dir, &cli.control).await?,
        Command::Lang { preference } => language::configure(preference, cli.control.json)?,
        Command::Completion { shell } => {
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut language::command(), "locall", &mut script);
            io::stdout().write_all(&script)?;
        }
        Command::Manage(command) => cli::execute(command, &data_dir, &cli.control).await?,
        Command::Run(args) => {
            let stop = async {
                tokio::select! {
                    result = shutdown_signal() => result,
                    _ = desktop_exit.cancelled() => Ok(()),
                }
            };
            run(data_dir, config, args, stop, started).await?;
        }
        #[cfg(windows)]
        Command::WindowsService { command } => {
            windows_service::execute(command, data_dir, config, cli.config).await?;
        }
    }
    Ok(())
}

async fn run(
    data_dir: PathBuf,
    config: FileConfig,
    args: RunArgs,
    stop: impl std::future::Future<Output = io::Result<()>>,
    started: impl FnOnce(&Node, &str, &CancellationToken) -> Result<()>,
) -> Result<()> {
    let _lock = match lock_data_dir(&data_dir) {
        Ok(lock) => lock,
        Err(error) if args.open && launcher::process_is_locked(&error) => {
            launcher::open(&data_dir, None, None, None).await?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let _ = std::fs::remove_file(data_dir.join("management.url"));
    let mut node_config = NodeConfig::new(&data_dir);
    node_config.name = args.name.clone().unwrap_or(config.name);
    let node = Node::open(node_config).await?;
    let mut management_config = config.management;
    // Saved management changes take effect on the next explicit process restart.
    // An explicit JSON/CLI listener takes precedence over the saved setting.
    let saved = node.settings().await?;
    if args.listen.is_none() && !config.management_listen_set {
        management_config.listen = saved
            .management_listen
            .parse()
            .context(tr!("runtime.listen"))?;
    }
    if let Some(listen) = args.listen {
        management_config.listen = listen;
    }
    if args.allow_lan {
        management_config.allow_lan = true;
    }
    if let Some(path) = args.tls_cert {
        management_config.tls_certificate = Some(path);
    }
    if let Some(path) = args.tls_key {
        management_config.tls_private_key = Some(path);
    }
    if let Some(path) = args.web_dir {
        management_config.web_dir = path;
    } else if !config.management_web_dir_set {
        management_config.web_dir = default_web_dir();
    }
    management_config.allowed_origins.extend(args.allow_origin);
    management_config.web_dir =
        std::fs::canonicalize(&management_config.web_dir).unwrap_or(management_config.web_dir);
    for path in [
        &mut management_config.tls_certificate,
        &mut management_config.tls_private_key,
    ] {
        if let Some(value) = path {
            *value = std::fs::canonicalize(&*value).context(tr!("runtime.cert"))?;
        }
    }
    management_config.validate().map_err(anyhow::Error::msg)?;
    let listen = management_config.listen.to_string();
    if saved.management_listen != listen || args.name.is_some() {
        node.update_settings(UpdateSettings {
            management_listen: Some(listen),
            node_name: args.name,
            ..Default::default()
        })
        .await?;
    }
    let host_config = data_dir.join("host-config.json");
    let mut saved_config = serde_json::to_value(&management_config)?;
    // The listener is already persisted in node settings. Keeping a second copy here
    // would override later Settings edits when the desktop launcher restarts the node.
    saved_config
        .as_object_mut()
        .expect("management config is an object")
        .remove("listen");
    write_private(&host_config, &serde_json::to_vec_pretty(&saved_config)?)?;
    management_config.desktop_host = Some(launcher::desktop_host(
        &data_dir,
        Some(&host_config),
        &management_config.web_dir,
    )?);
    // bun dev serves a per-run redirect to Vite. Keep it out of host-config.json
    // and the desktop launcher's persistent web directory.
    #[cfg(debug_assertions)]
    if management_config.listen.ip().is_loopback()
        && let Some(path) = std::env::var_os("LOCALL_DEV_WEB_DIR")
    {
        management_config.web_dir = PathBuf::from(path);
    }
    let mut display_config = management_config.clone();
    let management = Management::new(node.clone(), management_config).await?;
    let shutdown = CancellationToken::new();
    let local_token = management.local_token();
    let (address, mut server) = management.bind(shutdown.clone()).await?;
    display_config.listen = address;
    let url = display_config.url();
    let local_url = format!("{url}/#local-token={local_token}");
    write_private(&data_dir.join("management.url"), local_url.as_bytes())?;
    started(&node, &local_url, &shutdown)?;
    if args.stopped {
        node.set_keep_running(false).await?;
    } else if let Err(error) = node.reconcile_runtime().await {
        tracing::error!(code = %error.code, "forwarding runtime failed to start; management remains available");
    }
    let recovery_node = node.clone();
    let recovery_stop = shutdown.clone();
    let recovery = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
        interval.tick().await;
        loop {
            tokio::select! {
                _ = recovery_stop.cancelled() => break,
                _ = interval.tick() => { let _ = recovery_node.reconcile_runtime().await; }
            }
        }
    });
    eprintln!("{}", tr!("start.ready"));
    if args.open {
        let open_url = local_url;
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if let Err(error) = webbrowser::open(&open_url) {
                tracing::warn!(%error, "could not open default browser; open the management URL manually");
            }
        });
    }
    let server_result = tokio::select! {
        result = &mut server => result.context(tr!("runtime.managementTask"))?,
        result = stop => {
            result?;
            shutdown.cancel();
            server.await.context(tr!("runtime.managementTask"))?
        }
    };
    shutdown.cancel();
    recovery.await.context(tr!("runtime.restore"))?;
    let stop_result = node.stop_runtime().await;
    let _ = std::fs::remove_file(data_dir.join("management.url"));
    server_result.context(tr!("runtime.management"))?;
    stop_result.context(tr!("runtime.stop"))?;
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

fn default_web_dir() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(executable) = std::env::current_exe() {
        #[cfg(target_os = "macos")]
        let executable = executable.canonicalize().unwrap_or(executable);
        if let Some(directory) = executable.parent() {
            candidates.push(directory.join("dist"));
            candidates.push(directory.join("web/dist"));
            #[cfg(target_os = "macos")]
            candidates.push(directory.join("../Resources/dist"));
        }
    }
    #[cfg(target_os = "linux")]
    candidates.push(PathBuf::from("/usr/share/locall/web"));
    candidates
        .into_iter()
        .find(|directory| directory.join("index.html").is_file())
        .unwrap_or_else(|| PathBuf::from("web/dist"))
}

fn project_dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("fun", "eztools", "locall")
}

fn default_data_dir() -> PathBuf {
    project_dirs()
        .map(|dirs| dirs.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".locall"))
}

fn lock_data_dir(directory: &Path) -> Result<File> {
    #[cfg(unix)]
    let existed = directory.exists();
    std::fs::create_dir_all(directory).context(tr!("runtime.create"))?;
    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(directory.join("node.lock"))
        .context(tr!("runtime.lock"))?;
    file.try_lock().context(tr!("runtime.locked"))?;
    Ok(file)
}

fn read_password(stdin: bool) -> Result<String> {
    let password = if stdin {
        let mut input = String::new();
        io::stdin()
            .take(1027)
            .read_to_string(&mut input)
            .context(tr!("runtime.password"))?;
        input.trim_end_matches(['\r', '\n']).to_owned()
    } else {
        let password = rpassword::prompt_password(tr!("auth.newPassword"))?;
        let confirmation = rpassword::prompt_password(tr!("auth.repeat"))?;
        if password != confirmation {
            bail!(tr!("runtime.mismatch"));
        }
        password
    };
    if !(12..=1024).contains(&password.len()) {
        bail!(tr!("runtime.length"));
    }
    Ok(password)
}

async fn shutdown_signal() -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}
