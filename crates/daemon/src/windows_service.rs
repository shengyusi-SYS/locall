//! Optional SCM integration. The service runs the same backend as `locall run`.

use std::{ffi::OsString, path::PathBuf, sync::OnceLock, time::Duration};

use ::windows_service::{
    define_windows_service,
    service::{
        ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
        ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use tokio_util::sync::CancellationToken;

use super::{Backend, FileConfig, RunArgs, management_pool, run};

const NAME: &str = "locall";
static CONTEXT: OnceLock<(PathBuf, FileConfig, RunArgs)> = OnceLock::new();

#[derive(Subcommand)]
pub enum ServiceCommand {
    #[command(about = tr!("help.scmInstall"))]
    Install {
        #[arg(long, help = tr!("help.scmAccount"))]
        account: String,
        #[arg(long, help = tr!("help.scmAuto"))]
        auto_start: bool,
    },
    #[command(about = tr!("help.scmUninstall"))]
    Uninstall,
    #[command(about = tr!("help.scmRun"))]
    #[command(hide = true)]
    Run(RunArgs),
}

pub async fn execute(
    command: ServiceCommand,
    data_dir: PathBuf,
    config: FileConfig,
    config_path: Option<PathBuf>,
) -> Result<()> {
    match command {
        ServiceCommand::Install {
            account,
            auto_start,
        } => {
            let directory = data_dir.canonicalize().context(tr!("runtime.init"))?;
            let database = locall_core::store::database_path(&directory);
            if !database.is_file()
                || Backend::new(management_pool(&database).await?)
                    .administrator()
                    .await?
                    .is_none()
            {
                bail!(tr!("runtime.account"));
            }
            let password = rpassword::prompt_password(tr!("runtime.accountPassword"))?;
            let manager = ServiceManager::local_computer(
                None::<&str>,
                ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
            )?;
            let mut arguments = vec![OsString::from("--data-dir"), directory.into_os_string()];
            if let Some(path) = config_path {
                arguments.extend([
                    OsString::from("--config"),
                    path.canonicalize()?.into_os_string(),
                ]);
            }
            arguments.extend([OsString::from("windows-service"), OsString::from("run")]);
            let service = manager
                .create_service(
                    &ServiceInfo {
                        name: NAME.into(),
                        display_name: "locall".into(),
                        service_type: ServiceType::OWN_PROCESS,
                        start_type: if auto_start {
                            ServiceStartType::AutoStart
                        } else {
                            ServiceStartType::OnDemand
                        },
                        error_control: ServiceErrorControl::Normal,
                        executable_path: std::env::current_exe()?,
                        launch_arguments: arguments,
                        dependencies: vec![],
                        account_name: Some(account.into()),
                        account_password: Some(password.into()),
                    },
                    ServiceAccess::CHANGE_CONFIG,
                )
                .context(tr!("runtime.register"))?;
            service.set_description(tr!("runtime.scmDescription"))?;
            println!("{}", tr!("runtime.scmInstalled"));
        }
        ServiceCommand::Uninstall => {
            let manager =
                ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
            let service =
                manager.open_service(NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::DELETE)?;
            if service.query_status()?.current_state != ServiceState::Stopped {
                bail!(tr!("runtime.scmStop"));
            }
            service.delete()?;
            println!("{}", tr!("runtime.scmRemoved"));
        }
        ServiceCommand::Run(mut args) => {
            args.open = false;
            CONTEXT
                .set((data_dir, config, args))
                .map_err(|_| anyhow::anyhow!("service context already set"))?;
            service_dispatcher::start(NAME, ffi_main).context(tr!("runtime.scm"))?;
        }
    }
    Ok(())
}

define_windows_service!(ffi_main, service_main);

fn service_main(_arguments: Vec<OsString>) {
    if let Err(error) = serve() {
        tracing::error!(%error, "Windows service backend failed");
    }
}

fn status(
    handle: &ServiceStatusHandle,
    state: ServiceState,
    exit_code: ServiceExitCode,
) -> Result<()> {
    let pending = matches!(
        state,
        ServiceState::StartPending | ServiceState::StopPending
    );
    handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code,
        checkpoint: u32::from(pending),
        wait_hint: if pending {
            Duration::from_secs(30)
        } else {
            Duration::ZERO
        },
        process_id: None,
    })?;
    Ok(())
}

fn serve() -> Result<()> {
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let handle = service_control_handler::register(NAME, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            cancel.cancel();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    status(
        &handle,
        ServiceState::StartPending,
        ServiceExitCode::Win32(0),
    )?;
    let result = (|| {
        let (directory, config, args) = CONTEXT.get().context("missing service context")?.clone();
        let runtime = tokio::runtime::Runtime::new()?;
        runtime.block_on(run(
            directory,
            config,
            args,
            async {
                stop.cancelled().await;
                if let Err(error) = status(
                    &handle,
                    ServiceState::StopPending,
                    ServiceExitCode::Win32(0),
                ) {
                    tracing::warn!(%error, "could not report SCM stop progress");
                }
                Ok(())
            },
            |_, _, _| status(&handle, ServiceState::Running, ServiceExitCode::Win32(0)),
        ))
    })();
    status(
        &handle,
        ServiceState::Stopped,
        if result.is_ok() {
            ServiceExitCode::Win32(0)
        } else {
            ServiceExitCode::ServiceSpecific(1)
        },
    )?;
    result
}
