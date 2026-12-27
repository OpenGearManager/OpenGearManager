// SPDX-License-Identifier: MIT
//! `ogm`: command-line interface. Talks to the daemon, or with `--direct` runs the core
//! in-process (same API either way).

/// `println!` that exits quietly when stdout is closed (`ogm show | head`).
macro_rules! out {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        if let Err(e) = writeln!(std::io::stdout(), $($t)*) {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                std::process::exit(0);
            }
        }
    }};
}

mod actions;
mod format;
mod mixer;
mod plugin;

use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use ogm_daemon::{DaemonOptions, Ended, shutdown_signal, start_again};
use ogm_platform::{Endpoint, Paths, Scope};
use ogm_plugin_api::schema::Kind;
use ogm_plugin_api::{DeviceDescriptor, DeviceId, Management, Value, Values};
use ogm_protocol::api::{Api, ApiClient};
use ogm_protocol::rpc::RpcError;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    User,
    System,
}

#[derive(Parser)]
#[command(
    name = "ogm",
    version,
    about = "OpenGearManager command-line interface"
)]
struct Cli {
    /// Run without a daemon: load plugins in this process, run the command, exit.
    #[arg(long, global = true)]
    direct: bool,
    /// Daemon endpoint: socket path or `pipe:<name>`.
    #[arg(long, global = true)]
    socket: Option<String>,
    /// Which daemon/config to use (default: user on Linux, system on Windows).
    #[arg(long, global = true, value_enum)]
    scope: Option<ScopeArg>,
    /// JSON output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Daemon status.
    Status,
    /// List loaded plugins.
    Plugins,
    /// Install, update and remove plugins.
    Plugin {
        #[command(subcommand)]
        cmd: plugin::PluginCmd,
    },
    /// List devices: managed, paused and unmanaged (found but left alone).
    Devices {
        /// Re-run discovery first.
        #[arg(long)]
        rescan: bool,
    },
    /// Let OGM control a device: open it and apply its settings.
    Manage { device: String },
    /// Release a managed device for now (other software may use it); settings are kept.
    Pause { device: String },
    /// Take a paused device back.
    Resume { device: String },
    /// Stop managing a device. Its settings file is kept, so managing it again restores them.
    Unmanage { device: String },
    /// Show all settings and state of a device.
    Show { device: String },
    /// Describe a device's settings.
    Schema {
        device: String,
        /// Print the JSON Schema of the device's config file.
        #[arg(long)]
        json_schema: bool,
    },
    /// Read settings (all if no keys given).
    Get { device: String, keys: Vec<String> },
    /// Change settings: `ogm set mouse pointer.dpi=800 lighting.color=#ff0000`.
    /// Values are JSON; anything that is not valid JSON is taken as a string.
    Set {
        device: String,
        #[arg(required = true)]
        assignments: Vec<String>,
        /// Apply without writing the config file.
        #[arg(long)]
        no_save: bool,
    },
    /// Run a device action; ARGS is JSON.
    Action {
        device: String,
        action: String,
        args: Option<String>,
    },
    /// Read-only state (battery, temperature, ...).
    State { device: String },
    /// Print events as they happen.
    Watch,
    /// Re-read config files.
    Reload,
    /// Daemon control.
    Daemon {
        #[command(subcommand)]
        cmd: DaemonCmd,
    },
    /// Install/remove the OS service (Windows; needs admin).
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Print udev rules for supported devices (Linux).
    UdevRules,
    /// Perform desktop actions (key presses, commands) for the daemon in this session.
    /// Needed when the daemon runs as the Windows service; the desktop app does the same
    /// while it runs. Reconnects until stopped.
    Agent,
    /// Print config/runtime paths.
    Paths,
    /// Actions: instances of action types, linked to the controls of devices.
    Actions {
        #[command(subcommand)]
        cmd: actions::ActionsCmd,
    },
    /// Audio mixer: channels with their own volume and output devices (Linux).
    Mixer {
        #[command(subcommand)]
        cmd: mixer::MixerCmd,
    },
}

#[derive(Subcommand)]
enum DaemonCmd {
    /// Run the daemon in the foreground.
    Run,
    /// Let the running daemon start again, for example to load new plugins.
    Restart,
}

#[derive(Subcommand)]
enum ServiceCmd {
    Install,
    Uninstall,
}

fn main() -> ExitCode {
    // `ogm daemon run` is a daemon too, and tries new plugins out with this program.
    if let Some(code) = ogm_store::probe::describe_for_parent() {
        return code;
    }
    let exe = std::env::current_exe();
    let cli = Cli::parse();
    let daemon = matches!(
        cli.cmd,
        Cmd::Daemon {
            cmd: DaemonCmd::Run
        }
    );
    ogm_daemon::init_logging(if daemon { "info" } else { "warn" });
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = rt.block_on(run(cli));
    // Whatever still runs (a connection's tasks) gets a second to end.
    rt.shutdown_timeout(std::time::Duration::from_secs(1));
    let result = match result {
        Ok(Ended::Restart) => Err(exe.map_or_else(|e| e, |exe| start_again(&exe)).into()),
        Ok(Ended::Stopped) => Ok(()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn scope(cli: &Cli) -> Scope {
    match cli.scope {
        Some(ScopeArg::User) => Scope::User,
        Some(ScopeArg::System) => Scope::System,
        None => Scope::default_daemon(),
    }
}

fn endpoint(cli: &Cli, paths: &Paths) -> Endpoint {
    match &cli.socket {
        Some(s) => Endpoint::parse(s),
        None => Endpoint::default_for(scope(cli), paths),
    }
}

async fn connect(cli: &Cli) -> Result<Arc<dyn Api>> {
    let paths = Paths::new(scope(cli))?;
    let ep = endpoint(cli, &paths);
    let (r, w) = ogm_platform::connect(&ep).await.map_err(|e| {
        format!(
            "cannot reach the daemon at {ep}: {e}\n\
             Start it with `ogm daemon run` (Linux: `systemctl --user start ogm`), or use --direct."
        )
    })?;
    Ok(Arc::new(ApiClient::connect(r, w)))
}

/// Serve as the daemon's desktop agent; reconnect when the daemon restarts.
async fn run_agent(cli: &Cli) -> Result {
    let performer = Arc::new(ogm_daemon::DesktopPerformer(
        ogm_desktop::LocalDesktop::new(),
    ));
    let paths = Paths::new(scope(cli))?;
    let ep = endpoint(cli, &paths);
    let mut announced = false;
    loop {
        match ogm_platform::connect(&ep).await {
            Ok((r, w)) => {
                let client = ApiClient::connect(r, w);
                match client.register_agent(performer.clone()).await {
                    Ok(()) => {
                        eprintln!("agent: serving desktop actions for {ep}");
                        announced = false;
                        client.peer().closed().await;
                        eprintln!("agent: daemon went away; reconnecting");
                    }
                    Err(e) => {
                        return Err(format!("agent: {}", format::rpc_error(&e)).into());
                    }
                }
            }
            Err(e) if !announced => {
                eprintln!("agent: waiting for the daemon at {ep} ({e})");
                announced = true;
            }
            Err(_) => {}
        }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {}
            _ = shutdown_signal() => return Ok(()),
        }
    }
}

/// The API: the daemon's, or with `--direct` a core in this process (also returned, to be
/// shut down at the end).
async fn api(cli: &Cli) -> Result<(Arc<dyn Api>, Option<Arc<ogm_core::Core>>)> {
    if !cli.direct {
        return Ok((connect(cli).await?, None));
    }
    let paths = Paths::new(scope(cli))?;
    ogm_daemon::prepare(scope(cli), &paths)?;
    let (core, warnings) = ogm_daemon::build_core(&paths, "direct").await?;
    for w in warnings {
        eprintln!("warning: {w}");
    }
    Ok((core.clone(), Some(core)))
}

async fn run(cli: Cli) -> Result<Ended> {
    if let Cmd::Daemon {
        cmd: DaemonCmd::Run,
    } = &cli.cmd
    {
        let mut opts = DaemonOptions::new(scope(&cli))?;
        ogm_daemon::prepare(scope(&cli), &opts.paths)?;
        if let Some(s) = &cli.socket {
            opts.endpoint = Endpoint::parse(s);
        }
        return Ok(ogm_daemon::run(opts, shutdown_signal()).await?);
    }
    client(cli).await.map(|()| Ended::Stopped)
}

async fn client(cli: Cli) -> Result {
    // Commands that do not need the API.
    match &cli.cmd {
        Cmd::Service { cmd } => {
            match cmd {
                ServiceCmd::Install => {
                    let exe = daemon_exe()?;
                    ogm_platform::service::install(&exe)?;
                    out!(
                        "installed and started service `{}`",
                        ogm_platform::service::SERVICE_NAME
                    );
                }
                ServiceCmd::Uninstall => {
                    ogm_platform::service::uninstall()?;
                    out!("removed service `{}`", ogm_platform::service::SERVICE_NAME);
                }
            }
            return Ok(());
        }
        Cmd::Agent => return run_agent(&cli).await,
        Cmd::UdevRules => {
            let paths = Paths::new(scope(&cli))?;
            // Prefer the daemon's view (the plugins it actually loaded).
            let mut manifests: Vec<_> = match connect(&cli).await {
                Ok(api) => api
                    .plugins()
                    .await?
                    .into_iter()
                    .map(|p| p.manifest)
                    .collect(),
                Err(_) => {
                    // The plugin libraries this daemon would load (their manifests only).
                    let cfg = ogm_core::MainConfig::load(&paths.main_config())?;
                    ogm_plugins::available_manifests(&cfg.plugins, Some(&paths.data_dir))
                }
            };
            // And those that can be installed: that must not need an administrator.
            for known in ogm_store::known_manifests(Some(&paths.data_dir)) {
                if !manifests.iter().any(|m| m.id == known.id) {
                    manifests.push(known);
                }
            }
            manifests.sort_by(|a, b| a.id.cmp(&b.id));
            print!("{}", ogm_platform::udev::rules(&manifests));
            return Ok(());
        }
        Cmd::Paths => {
            let paths = Paths::new(scope(&cli))?;
            let ep = endpoint(&cli, &paths);
            if cli.json {
                print_json(&serde_json::json!({
                    "config_dir": paths.config_dir,
                    "data_dir": paths.data_dir,
                    "runtime_dir": paths.runtime_dir,
                    "endpoint": ep.to_string(),
                }));
            } else {
                out!("config:   {}", paths.config_dir.display());
                out!("data:     {}", paths.data_dir.display());
                out!("runtime:  {}", paths.runtime_dir.display());
                out!("endpoint: {ep}");
            }
            return Ok(());
        }
        _ => {}
    }

    let (api, core) = api(&cli).await?;
    let result = command(&cli, api.as_ref()).await;
    if let Some(core) = core {
        // Devices closed, plugin libraries (and their processes) stopped, bounded.
        for w in core.shutdown(ogm_daemon::SHUTDOWN_TIMEOUT).await {
            eprintln!("warning: {w}");
        }
    }
    result
}

/// Run a command that needs the API.
async fn command(cli: &Cli, api: &dyn Api) -> Result {
    let r: std::result::Result<(), RpcError> = async {
        match &cli.cmd {
            Cmd::Status => {
                let s = api.status().await?;
                if cli.json {
                    print_json(&s);
                } else {
                    out!(
                        "ogm {} ({}), pid {}, up {}s",
                        s.version,
                        s.mode,
                        s.pid,
                        s.uptime_s
                    );
                    out!("platform: {}", s.platform.as_str());
                    out!("config:   {}", s.config_dir);
                }
            }
            Cmd::Plugins => {
                let plugins = api.plugins().await?;
                if cli.json {
                    print_json(&plugins);
                } else if plugins.is_empty() {
                    out!("no plugins loaded");
                } else {
                    for p in plugins {
                        let m = &p.manifest;
                        // Drivers alone are the usual case; otherwise the kinds are named.
                        let kinds = format::plugin_kinds(m);
                        out!(
                            "{:<14} {:<10} {:<10} {}{kinds}",
                            m.id,
                            m.version,
                            m.license,
                            m.name
                        );
                        if let Some(source) = &p.source {
                            out!("{:<14} {}", "", format::plugin_source(source));
                        }
                    }
                }
            }
            Cmd::Devices { rescan } => {
                let devices = if *rescan {
                    api.rescan().await?
                } else {
                    api.devices().await?
                };
                if cli.json {
                    print_json(&devices);
                } else if devices.is_empty() {
                    out!("no devices found");
                } else {
                    for (i, d) in devices.iter().enumerate() {
                        let status = match (d.management, &d.error, d.open) {
                            (Management::Unmanaged, ..) => "unmanaged".into(),
                            (Management::Paused, ..) => "paused".into(),
                            (_, Some(e), _) => format!("error: {e}"),
                            (_, None, true) => "ok".into(),
                            (_, None, false) => "not open".into(),
                        };
                        out!(
                            "{:>2}  {:<36} {:<28} {}",
                            i + 1,
                            d.info.id,
                            d.info.name,
                            status
                        );
                    }
                }
            }
            Cmd::Manage { device }
            | Cmd::Pause { device }
            | Cmd::Resume { device }
            | Cmd::Unmanage { device } => {
                let m = match &cli.cmd {
                    Cmd::Pause { .. } => Management::Paused,
                    Cmd::Unmanage { .. } => Management::Unmanaged,
                    _ => Management::Managed,
                };
                let id = resolve(api, device).await?;
                let s = api.set_management(&id, m).await?;
                if cli.json {
                    print_json(&s);
                } else {
                    let what = match (m, &s.error) {
                        (Management::Managed, Some(e)) => {
                            format!("managed, but opening failed: {e}")
                        }
                        (Management::Managed, None) => "managed".into(),
                        (Management::Paused, _) => "paused (settings kept)".into(),
                        (Management::Unmanaged, _) => {
                            "no longer managed (its settings file is kept)".into()
                        }
                    };
                    out!("{id}: {what}");
                }
            }
            Cmd::Show { device } => {
                let id = resolve(api, device).await?;
                let d = api.describe(&id).await?;
                let values = api.get(&id, &[]).await?;
                let state = if d.state.is_empty() {
                    Values::new()
                } else {
                    api.state(&id).await?
                };
                if cli.json {
                    print_json(&serde_json::json!({"settings": values, "state": state}));
                } else {
                    format::show(&id, &d, &values, &state);
                }
            }
            Cmd::Schema {
                device,
                json_schema,
            } => {
                let id = resolve(api, device).await?;
                let d = api.describe(&id).await?;
                if *json_schema {
                    print_json(&d.config_json_schema(id.as_str()));
                } else if cli.json {
                    print_json(&d);
                } else {
                    format::schema(&d);
                }
            }
            Cmd::Get { device, keys } => {
                let id = resolve(api, device).await?;
                let values = api.get(&id, keys).await?;
                if cli.json {
                    print_json(&values);
                } else {
                    for (k, v) in values {
                        out!("{k} = {v}");
                    }
                }
            }
            Cmd::Set {
                device,
                assignments,
                no_save,
            } => {
                let id = resolve(api, device).await?;
                let d = api.describe(&id).await?;
                let values = parse_assignments(&d, assignments)?;
                let report = api.set(&id, &values, !no_save).await?;
                if cli.json {
                    print_json(&report);
                } else {
                    for f in &report.failed {
                        eprintln!("failed: {}: {}", f.path, f.reason);
                    }
                    if report.needs_reconnect {
                        out!("note: some changes take effect after the device reconnects");
                    }
                }
                if let Some(c) = &report.confirm {
                    confirm_change(api, &id, c, cli.json).await?;
                }
                if !report.failed.is_empty() {
                    return Err(RpcError::new(
                        RpcError::PLUGIN,
                        "some settings were not applied",
                    ));
                }
            }
            Cmd::Action {
                device,
                action,
                args,
            } => {
                let id = resolve(api, device).await?;
                let args = args.as_deref().map(parse_value).unwrap_or(Value::Null);
                let result = api.action(&id, action, args).await?;
                if cli.json || !result.is_null() {
                    print_json(&result);
                }
            }
            Cmd::State { device } => {
                let id = resolve(api, device).await?;
                let state = api.state(&id).await?;
                if cli.json {
                    print_json(&state);
                } else {
                    let d = api.describe(&id).await?;
                    format::state(&d, &state);
                }
            }
            Cmd::Watch => {
                let mut rx = api.subscribe().await?;
                while let Some(event) = rx.recv().await {
                    out!("{}", serde_json::to_string(&event).unwrap_or_default());
                }
            }
            Cmd::Reload => {
                for w in api.reload_config().await? {
                    eprintln!("warning: {w}");
                }
            }
            Cmd::Actions { cmd } => actions::run(api, cmd, cli.json).await?,
            Cmd::Mixer { cmd } => mixer::run(api, cmd, cli.json).await?,
            Cmd::Plugin { cmd } => plugin::run(api, cmd, cli.json).await?,
            Cmd::Daemon {
                cmd: DaemonCmd::Restart,
            } => plugin::restart(api).await?,
            Cmd::Daemon { .. } | Cmd::Service { .. } | Cmd::UdevRules | Cmd::Paths | Cmd::Agent => {
                unreachable!()
            }
        }
        Ok(())
    }
    .await;
    r.map_err(|e| format::rpc_error(&e).into())
}

fn print_json<T: serde::Serialize + ?Sized>(v: &T) {
    out!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn daemon_exe() -> Result<std::path::PathBuf> {
    let exe =
        std::env::current_exe()?.with_file_name(format!("ogmd{}", std::env::consts::EXE_SUFFIX));
    if !exe.exists() {
        return Err(format!("daemon executable not found at {}", exe.display()).into());
    }
    Ok(exe)
}

/// Find a device by exact id, 1-based index (as in `ogm devices`), or unique substring of
/// id or name.
async fn resolve(api: &dyn Api, selector: &str) -> std::result::Result<DeviceId, RpcError> {
    let devices = api.devices().await?;
    let not_found = || {
        RpcError::new(
            RpcError::UNKNOWN_DEVICE,
            format!("no device matches `{selector}`"),
        )
    };
    if let Some(d) = devices.iter().find(|d| d.info.id.as_str() == selector) {
        return Ok(d.info.id.clone());
    }
    if let Ok(i) = selector.parse::<usize>() {
        return devices
            .get(i.wrapping_sub(1))
            .map(|d| d.info.id.clone())
            .ok_or_else(not_found);
    }
    let needle = selector.to_lowercase();
    let matches: Vec<_> = devices
        .iter()
        .filter(|d| {
            d.info.id.as_str().to_lowercase().contains(&needle)
                || d.info.name.to_lowercase().contains(&needle)
        })
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.info.id.clone()),
        [] => Err(not_found()),
        many => Err(RpcError::new(
            RpcError::UNKNOWN_DEVICE,
            format!(
                "`{selector}` matches several devices: {}",
                many.iter()
                    .map(|d| d.info.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

fn parse_value(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_owned()))
}

/// Ask whether to keep a change on probation. Without a terminal, say how to keep it.
async fn confirm_change(
    api: &dyn Api,
    id: &DeviceId,
    c: &ogm_plugin_api::ConfirmRequest,
    json: bool,
) -> std::result::Result<(), RpcError> {
    use std::io::IsTerminal;
    if json || !std::io::stdin().is_terminal() {
        eprintln!(
            "note: reverted in {} s unless confirmed: ogm action {id} {}",
            c.seconds, c.confirm_action
        );
        return Ok(());
    }
    eprint!("{} Keep? [y/N] ", c.message);
    let answer = tokio::time::timeout(
        std::time::Duration::from_secs(u64::from(c.seconds.saturating_sub(1).max(1))),
        tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).map(|_| line)
        }),
    )
    .await;
    let keep = matches!(&answer, Ok(Ok(Ok(line))) if line.trim().eq_ignore_ascii_case("y") || line.trim().eq_ignore_ascii_case("yes"));
    if answer.is_err() {
        eprintln!();
    }
    let action = if keep {
        &c.confirm_action
    } else {
        &c.revert_action
    };
    api.action(id, action, serde_json::Value::Null).await?;
    out!("{}", if keep { "kept" } else { "reverted" });
    Ok(())
}

/// `key=value` pairs. String-like kinds always take the raw text, so `report_rate=1000`
/// works for an enum whose values are strings.
fn parse_assignments(
    d: &DeviceDescriptor,
    assignments: &[String],
) -> std::result::Result<Values, RpcError> {
    let mut out = Values::new();
    for a in assignments {
        let (key, raw) = a
            .split_once('=')
            .ok_or_else(|| RpcError::invalid_params(format!("expected key=value, got `{a}`")))?;
        let key = key.trim();
        let stringy = d.setting(key).is_some_and(|s| {
            matches!(
                s.kind,
                Kind::Enum { .. } | Kind::String { .. } | Kind::Color { .. } | Kind::Image { .. }
            )
        });
        let value = if stringy {
            match serde_json::from_str::<Value>(raw) {
                Ok(Value::String(s)) => Value::String(s),
                _ => Value::String(raw.to_owned()),
            }
        } else {
            parse_value(raw)
        };
        out.insert(key.to_owned(), value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assignments_coerce_by_kind() {
        let d = ogm_plugin_api::schema::DeviceDescriptor {
            groups: vec![
                ogm_plugin_api::schema::Group::new("p", "P")
                    .setting(ogm_plugin_api::schema::Setting::new(
                        "rate",
                        "Rate",
                        Kind::options([("1000", "1000")]),
                    ))
                    .setting(ogm_plugin_api::schema::Setting::new(
                        "dpi",
                        "DPI",
                        Kind::int(0, 9999),
                    ))
                    .setting(ogm_plugin_api::schema::Setting::new("on", "On", Kind::Bool))
                    .setting(ogm_plugin_api::schema::Setting::new(
                        "name",
                        "Name",
                        Kind::string(),
                    )),
            ],
            ..Default::default()
        };
        let v = parse_assignments(
            &d,
            &[
                "p.rate=1000".into(),
                "p.dpi=800".into(),
                "p.on=true".into(),
                "p.name=\"quoted\"".into(),
                "x.list=[1,2]".into(),
            ],
        )
        .unwrap();
        assert_eq!(v["p.rate"], json!("1000"));
        assert_eq!(v["p.dpi"], json!(800));
        assert_eq!(v["p.on"], json!(true));
        assert_eq!(v["p.name"], json!("quoted"));
        assert_eq!(v["x.list"], json!([1, 2]));
        assert!(parse_assignments(&d, &["nokey".into()]).is_err());
    }
}
