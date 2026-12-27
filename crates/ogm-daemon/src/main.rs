// SPDX-License-Identifier: MIT
//! `ogmd`: the OpenGearManager daemon.

use clap::{Parser, ValueEnum};
use ogm_daemon::{DaemonOptions, Ended, init_logging, prepare, run, shutdown_signal, start_again};
use ogm_platform::{Endpoint, Scope};

#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    User,
    System,
}

#[derive(Parser)]
#[command(version, about = "OpenGearManager daemon")]
struct Args {
    /// Per-user or system-wide instance (default: user on Linux, system on Windows).
    #[arg(long, value_enum)]
    scope: Option<ScopeArg>,
    /// Listen endpoint: socket path or `pipe:<name>`.
    #[arg(long)]
    socket: Option<String>,
    /// Run under the Windows service manager (used by the installed service).
    #[arg(long, hide = true)]
    service: bool,
}

fn options(args: &Args) -> std::io::Result<DaemonOptions> {
    let scope = match args.scope {
        Some(ScopeArg::User) => Scope::User,
        Some(ScopeArg::System) => Scope::System,
        None => Scope::default_daemon(),
    };
    let mut opts = DaemonOptions::new(scope)?;
    prepare(scope, &opts.paths)?;
    if let Some(s) = &args.socket {
        opts.endpoint = Endpoint::parse(s);
    }
    Ok(opts)
}

fn service_main(stop: tokio::sync::oneshot::Receiver<()>) -> std::io::Result<()> {
    let mut opts = DaemonOptions::new(Scope::System)?;
    prepare(Scope::System, &opts.paths)?;
    // The service runs in session 0: desktop actions go to `ogm agent` in the user session.
    opts.agents = Some(std::sync::Arc::new(
        ogm_protocol::agent::AgentRegistry::new(Some(ogm_platform::console_session)),
    ));
    block_on(run(opts, async {
        let _ = stop.await;
    }))
    .map(|_| ())
}

/// Run `f` on a new runtime; whatever still runs on it afterwards gets a second to end.
fn block_on<T>(f: impl std::future::Future<Output = std::io::Result<T>>) -> std::io::Result<T> {
    let runtime = tokio::runtime::Runtime::new()?;
    let result = runtime.block_on(f);
    runtime.shutdown_timeout(std::time::Duration::from_secs(1));
    result
}

fn main() -> std::process::ExitCode {
    if let Some(code) = ogm_store::probe::describe_for_parent() {
        return code;
    }
    let args = Args::parse();
    init_logging("info");
    let exe = std::env::current_exe();
    let result = if args.service {
        ogm_platform::service::run_as_service(service_main).map(|()| Ended::Stopped)
    } else {
        options(&args).and_then(|opts| block_on(run(opts, shutdown_signal())))
    };
    let result = match (result, exe) {
        (Ok(Ended::Restart), Ok(exe)) => Err(start_again(&exe)),
        (Ok(Ended::Restart), Err(e)) => Err(e),
        (Ok(Ended::Stopped), _) => Ok(()),
        (Err(e), _) => Err(e),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
