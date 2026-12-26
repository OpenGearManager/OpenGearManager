// SPDX-License-Identifier: MIT
//! Running as and managing the OS service.
//!
//! - Windows: Windows service (`ogmd --service`), installed with `ogm service install`.
//! - Linux: systemd units are shipped as files (`packaging/linux`); nothing to do at runtime.
//! - Others: not implemented yet.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const SERVICE_NAME: &str = "ogm";
pub const SERVICE_DISPLAY_NAME: &str = "OpenGearManager";
pub const SERVICE_DESCRIPTION: &str = "Peripheral configuration daemon (OpenGearManager)";

/// Entry point the service runs. Must return when `stop` resolves.
pub type ServiceMain = fn(stop: tokio::sync::oneshot::Receiver<()>) -> io::Result<()>;

#[cfg(windows)]
mod imp {
    use std::ffi::OsString;
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use windows_service::service::{
        ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
        ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    use windows_service::{define_windows_service, service_dispatcher};

    use super::*;

    static MAIN: OnceLock<ServiceMain> = OnceLock::new();

    fn to_io(e: windows_service::Error) -> io::Error {
        io::Error::other(e.to_string())
    }

    define_windows_service!(ffi_service_main, service_main);

    fn service_main(_args: Vec<OsString>) {
        if let Err(e) = run() {
            tracing::error!("service failed: {e}");
        }
    }

    fn status(state: ServiceState, code: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        }
    }

    fn run() -> io::Result<()> {
        let main = *MAIN.get().expect("service main set");
        let (tx, rx) = tokio::sync::oneshot::channel();
        let tx = Mutex::new(Some(tx));
        let handle = service_control_handler::register(SERVICE_NAME, move |ctrl| match ctrl {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(());
                }
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })
        .map_err(to_io)?;
        handle
            .set_service_status(status(ServiceState::Running, 0))
            .map_err(to_io)?;
        let result = main(rx);
        let code = if result.is_ok() { 0 } else { 1 };
        handle
            .set_service_status(status(ServiceState::Stopped, code))
            .map_err(to_io)?;
        result
    }

    pub fn run_as_service(main: ServiceMain) -> io::Result<()> {
        let _ = MAIN.set(main);
        service_dispatcher::start(SERVICE_NAME, ffi_service_main).map_err(to_io)
    }

    pub fn install(executable: &Path) -> io::Result<()> {
        let manager = ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        )
        .map_err(to_io)?;
        let info = ServiceInfo {
            name: SERVICE_NAME.into(),
            display_name: SERVICE_DISPLAY_NAME.into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: executable.to_path_buf(),
            launch_arguments: vec!["--service".into()],
            dependencies: vec![],
            account_name: None, // LocalSystem
            account_password: None,
        };
        let service = manager
            .create_service(&info, ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)
            .map_err(to_io)?;
        service
            .set_description(SERVICE_DESCRIPTION)
            .map_err(to_io)?;
        service.start::<&str>(&[]).map_err(to_io)
    }

    pub fn uninstall() -> io::Result<()> {
        let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
            .map_err(to_io)?;
        let service = manager
            .open_service(
                SERVICE_NAME,
                ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
            )
            .map_err(to_io)?;
        if service.query_status().map_err(to_io)?.current_state != ServiceState::Stopped {
            let _ = service.stop();
        }
        service.delete().map_err(to_io)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "service management is not implemented on this OS; use the shipped systemd unit on Linux",
        )
    }

    pub fn run_as_service(_main: ServiceMain) -> io::Result<()> {
        Err(unsupported())
    }

    pub fn install(_executable: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    pub fn uninstall() -> io::Result<()> {
        Err(unsupported())
    }
}

static RUNNING_AS_SERVICE: AtomicBool = AtomicBool::new(false);

/// Hand control to the OS service manager (blocks until the service stops).
pub fn run_as_service(main: ServiceMain) -> io::Result<()> {
    RUNNING_AS_SERVICE.store(true, Ordering::SeqCst);
    imp::run_as_service(main)
}

/// Whether this process runs as the OS service ([`run_as_service`]).
pub fn running_as_service() -> bool {
    RUNNING_AS_SERVICE.load(Ordering::SeqCst)
}

/// Register the daemon executable as an auto-start service and start it. Needs admin.
pub fn install(executable: &Path) -> io::Result<()> {
    imp::install(executable)
}

/// Stop and remove the service. Needs admin.
pub fn uninstall() -> io::Result<()> {
    imp::uninstall()
}
