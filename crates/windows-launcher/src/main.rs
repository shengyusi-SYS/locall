#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop {
    use std::{
        env,
        fs::OpenOptions,
        io,
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
        process::{self, Command, ExitStatus, Stdio},
        ptr,
    };

    use windows_sys::Win32::{
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject,
            },
            Threading::CREATE_NO_WINDOW,
        },
        UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
    };

    fn launch_error() -> &'static str {
        match sys_locale::get_locale().as_deref() {
            Some(locale) if locale.starts_with("zh") => "无法打开 Locall",
            _ => "Could not open Locall",
        }
    }

    pub fn run() {
        let mut args = env::args_os().skip(1).peekable();
        let opening = args.peek().is_none_or(|arg| arg == "open");
        let result = (|| -> io::Result<ExitStatus> {
            let mut executable = env::current_exe()?;
            executable.pop(); // windows/locall-launch.exe
            executable.pop();
            let mut command = Command::new(executable.join("locall.exe"));
            command
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null());
            if opening {
                if args.peek().is_none() {
                    command.arg("open");
                }
                let output = command.args(args).output()?;
                if !output.status.success() {
                    let message = String::from_utf8_lossy(&output.stderr);
                    let message = message.trim();
                    show_error(if message.is_empty() {
                        launch_error()
                    } else {
                        message
                    });
                }
                return Ok(output.status);
            }
            let hosted = args.next_if_eq("--hosted").is_some();
            if args.next_if_eq("--log-file").is_some() {
                let path = args.next().ok_or(io::ErrorKind::InvalidInput)?;
                let log = OpenOptions::new().create(true).append(true).open(path)?;
                command
                    .stdout(Stdio::from(log.try_clone()?))
                    .stderr(Stdio::from(log));
            }
            command.args(args);
            if hosted {
                run_hosted(&mut command)
            } else {
                command.status()
            }
        })();

        match result {
            Ok(status) => process::exit(status.code().unwrap_or(1)),
            Err(error) => {
                if opening {
                    show_error(&format!("{}\n{error}", launch_error()));
                }
                process::exit(1);
            }
        }
    }

    fn run_hosted(command: &mut Command) -> io::Result<ExitStatus> {
        // Task Scheduler stops its action process. The job ties the node's
        // lifetime to that process even if the scheduler terminates it.
        let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Only the node belongs to this job. A browser opened from the tray
        // belongs to the desktop session and can outlive Locall.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        let configured = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut child = command.spawn()?;
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            let error = io::Error::last_os_error();
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            return Err(error);
        }
        child.wait()
    }

    fn show_error(message: &str) {
        let message: Vec<_> = message.encode_utf16().chain([0]).collect();
        let title: Vec<_> = "Locall".encode_utf16().chain([0]).collect();
        // Both strings are NUL-terminated and live until the dialog returns.
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_ICONERROR,
            )
        };
    }
}

#[cfg(windows)]
fn main() {
    desktop::run();
}

#[cfg(not(windows))]
fn main() {}
