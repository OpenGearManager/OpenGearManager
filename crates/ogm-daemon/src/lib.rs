// SPDX-License-Identifier: MIT
//! The daemon: loads plugins, starts the core and serves the client API on the local
//! socket / named pipe. Also provides [`build_core`] for the CLI's direct mode.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use ogm_core::{Core, CoreOptions, MainConfig};
use ogm_desktop::{Desktop, DesktopAction, DesktopQuery, LocalDesktop};
use ogm_platform::{Endpoint, Paths, Scope, Uses};
use ogm_plugins::{HostOptions, PluginFolder};
use ogm_protocol::Peer;
use ogm_protocol::agent::AgentRegistry;
use ogm_protocol::api::{ApiServer, Caller, PluginInfo};
use ogm_store::{Running, Settings, Store};
use tokio::sync::Notify;

/// How long [`Core::shutdown`] may take when a program stops: the actions router, devices
/// and extensions get half, plugin libraries the rest (a library's own `destroy` allows its plugin 10 s to
/// close devices, which a misbehaving plugin does not get here).
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);

/// Before the configuration is read: moves the settings and data of OpenPeripheralsManager
/// here ([`ogm_platform::migrate`]) and says which variables have another name now. An error
/// means that they are still where they were, and that this program must not start without.
pub fn prepare(scope: Scope, paths: &Paths) -> io::Result<()> {
    for warning in ogm_platform::env::renamed() {
        tracing::warn!("{warning}");
    }
    let report = ogm_platform::migrate(scope, paths, Uses::ConfigAndData)?;
    if let Some(moved) = report.moved {
        tracing::info!("{moved}");
    }
    for warning in report.warnings {
        tracing::warn!("{warning}");
    }
    Ok(())
}

/// Load config and plugins, create the core and open devices. Desktop actions run in this
/// process (CLI direct mode, the UI's built-in core). Call [`Core::shutdown`] (with
/// [`SHUTDOWN_TIMEOUT`]) before the program ends.
pub async fn build_core(paths: &Paths, mode: &str) -> io::Result<(Arc<Core>, Vec<String>)> {
    build_core_with_plugins(paths, mode, None).await
}

/// [`build_core`] with plugin libraries from `plugin_folders` (`None`: the standard folders).
pub async fn build_core_with_plugins(
    paths: &Paths,
    mode: &str,
    plugin_folders: Option<Vec<PluginFolder>>,
) -> io::Result<(Arc<Core>, Vec<String>)> {
    // A daemon may be running, whose plugins these are too.
    let store = Settings {
        blocked: Some("only the daemon installs and removes plugins".into()),
        ..Settings::default()
    };
    let desktop = Arc::new(LocalDesktop::new());
    let (core, _, warnings) =
        build_core_with_config(paths, mode, desktop, plugin_folders, store).await?;
    Ok((core, warnings))
}

/// Hands desktop actions to the `ogm agent` running in the user's session.
pub struct AgentDesktop(pub Arc<AgentRegistry>);

#[async_trait::async_trait]
impl Desktop for AgentDesktop {
    async fn perform(&self, action: DesktopAction) -> Result<(), String> {
        let v = serde_json::to_value(&action).map_err(|e| e.to_string())?;
        self.0.perform(v).await.map(|_| ()).map_err(|e| e.message)
    }

    async fn query(&self, query: DesktopQuery) -> Result<serde_json::Value, String> {
        let v = serde_json::to_value(&query).map_err(|e| e.to_string())?;
        self.0.query(v).await.map_err(|e| e.message)
    }
}

/// Performs `agent.perform` and answers `agent.query` requests in this process (for `ogm agent` and the UI).
pub struct DesktopPerformer(pub LocalDesktop);

#[async_trait::async_trait]
impl ogm_protocol::api::AgentPerformer for DesktopPerformer {
    async fn perform(
        &self,
        action: serde_json::Value,
    ) -> Result<serde_json::Value, ogm_protocol::rpc::RpcError> {
        use ogm_protocol::rpc::RpcError;
        let action: DesktopAction =
            serde_json::from_value(action).map_err(RpcError::invalid_params)?;
        tracing::debug!(?action, "agent: performing");
        self.0
            .perform(action)
            .await
            .map_err(|e| RpcError::new(RpcError::UNSUPPORTED, e))?;
        Ok(serde_json::Value::Null)
    }

    async fn query(
        &self,
        query: serde_json::Value,
    ) -> Result<serde_json::Value, ogm_protocol::rpc::RpcError> {
        use ogm_protocol::rpc::RpcError;
        let query: DesktopQuery =
            serde_json::from_value(query).map_err(RpcError::invalid_params)?;
        self.0
            .query(query)
            .await
            .map_err(|e| RpcError::new(RpcError::UNSUPPORTED, e))
    }
}

async fn build_core_with_config(
    paths: &Paths,
    mode: &str,
    desktop: Arc<dyn Desktop>,
    plugin_folders: Option<Vec<PluginFolder>>,
    store: Settings,
) -> io::Result<(Arc<Core>, MainConfig, Vec<String>)> {
    let cfg = MainConfig::load(&paths.main_config())?;
    // Extensions and action providers perform desktop actions with `desktop`: on the
    // Windows service, the agent.
    let mut loaded = ogm_plugins::load(
        &cfg.plugins,
        &HostOptions {
            data_dir: Some(paths.data_dir.clone()),
            config_dir: Some(paths.config_dir.clone()),
            folders: plugin_folders,
        },
        desktop.clone(),
    )
    .await;
    let mut warnings = std::mem::take(&mut loaded.warnings);
    let running = Running {
        plugins: (loaded.host.sources())
            .map(|(manifest, source)| PluginInfo {
                manifest: manifest.clone(),
                source: Some(source.clone()),
            })
            .collect(),
        hidden: std::mem::take(&mut loaded.hidden),
        warnings: warnings.clone(),
    };
    let mut parts = loaded.parts(desktop);
    parts
        .services
        .push(Arc::new(Store::new(paths, running, store)));
    let core = Core::with_parts(
        loaded.host,
        CoreOptions {
            paths: paths.clone(),
            mode: mode.into(),
        },
        parts,
    );
    // `Core::shutdown` destroys the library instances, whoever still holds the core.
    for library in loaded.libraries {
        core.on_shutdown(move || library.stop());
    }
    warnings.extend(core.start().await);
    Ok((core, cfg, warnings))
}

pub struct DaemonOptions {
    pub scope: Scope,
    pub paths: Paths,
    pub endpoint: Endpoint,
    /// Desktop agents, when the daemon cannot reach the user's desktop itself (Windows
    /// service). `None`: desktop actions run in the daemon process.
    pub agents: Option<Arc<AgentRegistry>>,
    /// Folders searched for plugin libraries; `None`: the standard ones
    /// (`ogm_plugins::standard_folders`).
    pub plugin_folders: Option<Vec<PluginFolder>>,
    /// Installing plugins. [`run`] adds how to restart, and what an elevated daemon may not.
    pub store: Settings,
}

/// Why [`run`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Stopped,
    /// A client asked the daemon to start again ([`start_again`]).
    Restart,
}

/// Replaces this process with a new one of the same program, `exe`, and the same arguments.
/// `exe` is from the start of the program: an update may have moved the file since. Only
/// returns if that failed.
#[cfg(unix)]
pub fn start_again(exe: &std::path::Path) -> io::Error {
    use std::os::unix::process::CommandExt as _;
    // The same process for systemd, and nothing of the plugins is left in it.
    std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .exec()
}

/// Starts the program again and ends this process. Only returns if that failed.
#[cfg(not(unix))]
pub fn start_again(exe: &std::path::Path) -> io::Error {
    let new = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .spawn();
    match new {
        Ok(_) => std::process::exit(0),
        Err(e) => e,
    }
}

impl DaemonOptions {
    pub fn new(scope: Scope) -> io::Result<Self> {
        let paths = Paths::new(scope)?;
        let endpoint = Endpoint::default_for(scope, &paths);
        Ok(Self {
            scope,
            paths,
            endpoint,
            agents: None,
            plugin_folders: None,
            store: match std::env::current_exe() {
                Ok(exe) => Settings {
                    describe: Box::new(move |lib| ogm_store::probe::in_child(&exe, lib)),
                    ..Settings::default()
                },
                Err(_) => Settings::default(),
            },
        })
    }
}

/// Run until `shutdown` resolves or a client asks for a restart.
pub async fn run(opts: DaemonOptions, shutdown: impl Future<Output = ()>) -> io::Result<Ended> {
    // Listen first: fails fast if another daemon is running.
    let listener = ogm_platform::listen(&opts.endpoint, opts.scope).await?;
    tracing::info!(endpoint = %opts.endpoint, config = %opts.paths.config_dir.display(), "daemon starting");

    let desktop: Arc<dyn Desktop> = match &opts.agents {
        Some(agents) => Arc::new(AgentDesktop(agents.clone())),
        None => Arc::new(LocalDesktop::new()),
    };
    if let Err(e) = ogm_store::recover(&opts.paths.data_dir) {
        tracing::warn!("the folder of installed plugins: {e}");
    }
    let restart = Arc::new(Notify::new());
    let mut store = opts.store;
    if ogm_platform::privilege::is_elevated() {
        // It would not load them either (`ogm_plugins::standard_folders`).
        store.blocked = Some(
            "This service runs as administrator, so it only uses plugins from its own folder. \
             An administrator can put plugin libraries into the folder `plugins` beside ogmd and \
             restart the service."
                .into(),
        );
    } else {
        store.restart = Some(restart.clone());
    }
    let folders = opts.plugin_folders;
    let (core, cfg, warnings) =
        build_core_with_config(&opts.paths, "daemon", desktop, folders, store).await?;
    for w in warnings {
        tracing::warn!("{w}");
    }
    if cfg.daemon.rescan_interval_s > 0 {
        core.spawn_rescan(std::time::Duration::from_secs(cfg.daemon.rescan_interval_s));
    }
    let _watcher = match core.watch_config() {
        Ok(w) => Some(w),
        Err(e) => {
            tracing::warn!("config hot-reload disabled: {e}");
            None
        }
    };

    let agents = opts.agents.clone();
    // Connections, ended on shutdown (each holds the core).
    let mut clients: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let ended = {
        let accept = async {
            loop {
                match listener.accept().await {
                    Ok(((r, w), info)) => {
                        tracing::debug!(privileged = info.privileged, session = ?info.session, "client connected");
                        let caller = Caller {
                            privileged: info.privileged,
                            session: info.session,
                        };
                        let server = ApiServer::for_caller(core.clone(), caller, agents.clone());
                        let (_, connection) = Peer::start(r, w, server);
                        clients.retain(|c| !c.is_finished());
                        clients.push(connection);
                    }
                    Err(e) => {
                        tracing::warn!("accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        };
        tokio::select! {
            _ = accept => Ended::Stopped,
            _ = shutdown => {
                tracing::info!("shutting down");
                Ended::Stopped
            }
            _ = restart.notified() => {
                tracing::info!("restarting");
                Ended::Restart
            }
        }
    };
    drop(listener);
    for client in &clients {
        client.abort();
    }
    // Bounded, whatever the plugins do; the clients' connections are gone or failing.
    core.shutdown(SHUTDOWN_TIMEOUT).await;
    Ok(ended)
}

/// Resolves on Ctrl-C, or SIGTERM on Unix (systemd stop).
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Log to stderr; `RUST_LOG` overrides the default level.
pub fn init_logging(default: &str) {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init();
}
