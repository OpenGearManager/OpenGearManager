// SPDX-License-Identifier: MIT
//! `ogm plugin ...`: installing plugins (docs/STORE.md), through the daemon's service
//! `ogm.plugins`.

use std::io::{IsTerminal as _, Write as _};
use std::time::Duration;

use clap::Subcommand;
use ogm_plugin_api::Value;
use ogm_protocol::api::Api;
use ogm_protocol::rpc::RpcError;
use ogm_store_api::{
    self as store, Check, Checks, Done, Entry, Install, Keeper, Origin, Pending, Plugin, Preview,
    Repository, SERVICE, State, Todo,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::print_json;

type Result<T = ()> = std::result::Result<T, RpcError>;

#[derive(Subcommand)]
pub enum PluginCmd {
    /// The installed plugins, with their versions and where they come from.
    List,
    /// Plugins that can be installed, and those that your devices need.
    Available,
    /// Install plugins by their id, or one from a repository or a file.
    Install {
        /// Ids from `ogm plugin available`, or the address of a repository.
        #[arg(required_unless_present_any = ["file", "missing"])]
        what: Vec<String>,
        /// A plugin library on this computer instead.
        #[arg(long, value_name = "LIBRARY", conflicts_with = "what")]
        file: Option<std::path::PathBuf>,
        /// Those that something is set up for, but that are not there (after an update from a
        /// package that had them).
        #[arg(long, conflicts_with_all = ["what", "file"])]
        missing: bool,
        /// Do not ask whether you trust a repository that is not OpenGearManager's.
        #[arg(long)]
        trust: bool,
        /// Restart the daemon afterwards, to use them at once.
        #[arg(long)]
        restart: bool,
    },
    /// Look for new versions, or install the one of a plugin.
    Update {
        id: Option<String>,
        /// Of all plugins.
        #[arg(long, conflicts_with = "id")]
        all: bool,
        /// Restart the daemon afterwards, to use them at once.
        #[arg(long)]
        restart: bool,
    },
    /// Remove an installed plugin. Your settings for it stay.
    Remove {
        id: String,
        /// Restart the daemon afterwards. The plugin runs until then.
        #[arg(long)]
        restart: bool,
    },
    /// Back to the version that was installed before.
    Rollback {
        id: String,
        /// Restart the daemon afterwards, to use it at once.
        #[arg(long)]
        restart: bool,
    },
    /// Repositories that you added.
    Sources {
        #[command(subcommand)]
        cmd: Option<SourcesCmd>,
    },
    /// Whether to look for new versions once a day while the app is used.
    Checks {
        #[arg(value_enum)]
        state: OnOff,
    },
}

#[derive(Subcommand)]
pub enum SourcesCmd {
    /// Offer the plugin of a repository. Installs nothing.
    Add {
        repository: String,
    },
    Remove {
        repository: String,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

async fn call<R: DeserializeOwned>(
    api: &dyn Api,
    method: &str,
    params: impl Serialize,
) -> Result<R> {
    let params = serde_json::to_value(params).map_err(RpcError::invalid_params)?;
    let answer = api.extension_call(SERVICE, method, params).await;
    let answer = answer.map_err(|e| {
        // A daemon from before this.
        if e.message.contains("no extension or action provider") {
            let text = "the daemon is older than this program and cannot install plugins. \
                        Restart it: systemctl --user restart ogm";
            return RpcError::new(RpcError::UNSUPPORTED, text);
        }
        e
    })?;
    serde_json::from_value(answer).map_err(|e| RpcError::internal(e.to_string()))
}

pub async fn restart(api: &dyn Api) -> Result {
    let _: Value = call(api, store::RESTART, ()).await?;
    out!("the daemon starts again");
    Ok(())
}

pub async fn run(api: &dyn Api, cmd: &PluginCmd, json: bool) -> Result {
    match cmd {
        PluginCmd::List => {
            let state: State = call(api, store::STATE, ()).await?;
            if json {
                print_json(&state);
            } else {
                list(&state);
            }
        }
        PluginCmd::Available => {
            let state: State = call(api, store::CHECK, Check::default()).await?;
            if json {
                print_json(&state);
            } else {
                available(&state);
            }
        }
        PluginCmd::Install {
            what,
            file,
            missing,
            trust,
            restart: again,
        } => {
            let mut done = Vec::new();
            if let Some(file) = file {
                // The daemon has another working directory.
                let path = std::path::absolute(file)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let path = path.display().to_string();
                done.push(install(api, Install::File { path }).await?);
            }
            // The list may be newer than the one in the program.
            let state: State = call(api, store::CHECK, Check::default()).await?;
            let ids = if *missing {
                let configured = state.suggestions.iter().filter(|s| s.configured);
                configured.map(|s| s.plugin.clone()).collect()
            } else {
                what.clone()
            };
            if *missing && !json {
                if ids.is_empty() && state.unknown.is_empty() {
                    out!("nothing is missing");
                }
                unknown(&state);
            }
            for id in ids {
                let request = request(api, &state, id, *trust).await?;
                done.push(install(api, request).await?);
            }
            told(api, &done, *again, json).await?;
        }
        PluginCmd::Update { id, all, restart } => {
            let ids = match id {
                Some(id) => vec![id.clone()],
                None => {
                    let state: State = call(api, store::CHECK, Check { force: true }).await?;
                    if !all {
                        return updates(&state, json);
                    }
                    let newer = state.plugins.into_iter().filter(|e| e.update);
                    newer.map(|e| e.id).collect()
                }
            };
            if ids.is_empty() && !json {
                out!("everything is up to date");
            }
            let mut done = Vec::new();
            for id in ids {
                done.push(working(api, store::UPDATE, Plugin { id }).await?);
            }
            told(api, &done, *restart, json).await?;
        }
        PluginCmd::Remove { id, restart } => {
            let done = call(api, store::REMOVE, Plugin { id: id.clone() }).await?;
            told(api, &[done], *restart, json).await?;
        }
        PluginCmd::Rollback { id, restart } => {
            let done = call(api, store::ROLLBACK, Plugin { id: id.clone() }).await?;
            told(api, &[done], *restart, json).await?;
        }
        PluginCmd::Sources { cmd } => {
            match cmd {
                None => {}
                Some(SourcesCmd::Add { repository }) => {
                    let repository = repository.clone();
                    let _: Value = call(api, store::ADD_SOURCE, Repository { repository }).await?;
                }
                Some(SourcesCmd::Remove { repository }) => {
                    let repository = repository.clone();
                    let _: Value =
                        call(api, store::REMOVE_SOURCE, Repository { repository }).await?;
                }
            }
            let state: State = call(api, store::STATE, ()).await?;
            if json {
                print_json(&state.sources);
            } else if state.sources.is_empty() {
                out!("you added no repositories");
            }
            for s in state.sources.iter().filter(|_| !json) {
                let plugin = s.plugin.as_deref().unwrap_or("?");
                out!("{plugin:<14} {}", s.repository);
                if let Some(problem) = &s.problem {
                    out!("{:<14} {problem}", "");
                }
            }
        }
        PluginCmd::Checks { state } => {
            let enabled = matches!(state, OnOff::On);
            let _: Value = call(api, store::SET_CHECKS, Checks { enabled }).await?;
        }
    }
    Ok(())
}

/// What to ask the daemon to install, after asking the user where that is needed.
async fn request(api: &dyn Api, state: &State, what: String, trust: bool) -> Result<Install> {
    if !what.contains(['/', ':']) {
        let entry = state.plugins.iter().find(|e| e.id == what);
        let entry = entry.filter(|e| e.origin.needs_consent());
        let trust = match entry.and_then(|e| Some((e, e.repository.clone()?))) {
            Some((entry, repository)) => {
                if entry.origin == Origin::Custom {
                    consent(&entry.name, &repository, trust)?;
                    return Ok(Install::Repository {
                        trust: Some(repository.clone()),
                        repository,
                    });
                }
                consent(&entry.name, &repository, trust)?;
                Some(repository)
            }
            None => None,
        };
        return Ok(Install::Listed { id: what, trust });
    }
    let preview: Preview = call(api, store::INSPECT, Repository { repository: what }).await?;
    if let Some(problem) = &preview.problem {
        let text = format!("{} {}: {problem}", preview.name, preview.version);
        return Err(RpcError::new(RpcError::PLUGIN, text));
    }
    if preview.origin.needs_consent() {
        let name = format!("{} {}", preview.name, preview.version);
        consent(&name, &preview.repository, trust)?;
    }
    Ok(Install::Repository {
        repository: preview.repository.clone(),
        trust: Some(preview.repository),
    })
}

fn consent(name: &str, repository: &str, given: bool) -> Result {
    if given {
        return Ok(());
    }
    eprintln!(
        "{name} is not made by OpenGearManager. It comes from\n  {repository}\n\
         A plugin is a program: it can do everything that you can on this computer. OGM only \
         checks\nthat the download is complete, not what is in it. Install it only if you trust \
         its author."
    );
    let refused = |text: &str| Err(RpcError::new(RpcError::PERMISSION_DENIED, text));
    if !std::io::stdin().is_terminal() {
        return refused("nobody to ask; use --trust if you trust this repository");
    }
    eprint!("Do you trust it? [y/N] ");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => refused("not installed"),
    }
}

async fn install(api: &dyn Api, what: Install) -> Result<Done> {
    working(api, store::INSTALL, what).await
}

/// A call that downloads, with how far it is on a terminal.
async fn working(api: &dyn Api, method: &str, params: impl Serialize) -> Result<Done> {
    let work = call(api, method, params);
    tokio::pin!(work);
    let shown = std::io::stderr().is_terminal();
    let mut any = false;
    let result = loop {
        tokio::select! {
            result = &mut work => break result,
            () = tokio::time::sleep(Duration::from_millis(300)), if shown => {}
        }
        if let Ok(State { job: Some(job), .. }) = call(api, store::STATE, ()).await
            && let Some(percent) = (job.done * 100).checked_div(job.total)
        {
            eprint!("\r{}: {percent} % ", job.what);
            let _ = std::io::stderr().flush();
            any = true;
        }
    };
    if any {
        eprint!("\r\x1b[K");
    }
    result
}

async fn told(api: &dyn Api, done: &[Done], again: bool, json: bool) -> Result {
    if json {
        print_json(done);
    }
    for d in done.iter().filter(|_| !json) {
        match &d.version {
            Some(version) => out!("{} {version} is installed", d.name),
            None => out!("{} is removed; its settings are kept", d.name),
        }
        todos(&d.todo);
    }
    if done.iter().any(|d| d.restart_needed) {
        if again {
            return restart(api).await;
        }
        if !json {
            out!("This takes effect when the daemon starts again: ogm daemon restart");
        }
    }
    Ok(())
}

fn todos(list: &[Todo]) {
    for todo in list {
        out!("  {}", todo.text);
        for command in &todo.commands {
            out!("    {command}");
        }
    }
}

fn origin(e: &Entry) -> String {
    match &e.origin {
        Origin::OpenGearManager => "OpenGearManager".into(),
        Origin::Listed { by } => format!("by {by}"),
        Origin::Custom => e.repository.clone().unwrap_or_default(),
        Origin::File => "a file".into(),
    }
}

fn list(state: &State) {
    let installed = state.plugins.iter().filter(|e| e.installed.is_some());
    let mut any = false;
    for e in installed {
        let Some(i) = &e.installed else { continue };
        any = true;
        let from = match i.keeper {
            Keeper::Ogm => origin(e),
            Keeper::System => "came with OGM".into(),
            Keeper::Hand => "put there by hand".into(),
        };
        let mut notes = Vec::new();
        if e.disabled {
            notes.push("disabled".to_owned());
        }
        match i.pending {
            Some(Pending::Start) => notes.push("runs after a restart".into()),
            Some(Pending::Change) => notes.push("another version runs until a restart".into()),
            Some(Pending::Stop) => notes.push("removed; runs until a restart".into()),
            None => {}
        }
        if let (true, Some(latest)) = (e.update, &e.latest) {
            notes.push(format!("{latest} is available"));
        }
        if let Some(version) = &i.hides {
            notes.push(format!("used instead of {version} in the system's folder"));
        }
        let notes = match notes.join(", ") {
            text if text.is_empty() => text,
            text => format!("  [{text}]"),
        };
        out!("{:<14} {:<10} {}  ({from}){notes}", e.id, i.version, e.name);
        if let Some(problem) = &i.problem {
            out!("{:<14} {problem}", "");
        }
        todos(&i.todo);
    }
    if !any {
        out!("no plugins are installed; see: ogm plugin available");
    }
    if state.restart_needed {
        out!("Some of this takes effect when the daemon starts again: ogm daemon restart");
    }
}

fn available(state: &State) {
    for e in state.plugins.iter().filter(|e| e.installed.is_none()) {
        let version = e.latest.as_deref().unwrap_or("");
        out!("{:<14} {:<10} {}  ({})", e.id, version, e.name, origin(e));
        out!("{:<14} {}", "", e.description);
        if let Some(why) = &e.unavailable {
            out!("{:<14} not for this computer: {why}", "");
        }
    }
    for s in &state.suggestions {
        if s.configured {
            out!(
                "You have settings for `{0}`, which is not installed: ogm plugin install {0}",
                s.plugin
            );
        } else {
            let devices = s.connected.join(", ");
            out!(
                "Connected: {devices}. For it: ogm plugin install {}",
                s.plugin
            );
        }
    }
    unknown(state);
    if let Some(why) = &state.blocked {
        out!("{why}");
    }
    problems(state);
}

fn unknown(state: &State) {
    for id in &state.unknown {
        out!(
            "You have settings for `{id}`, which is not installed and in no list: ogm plugin \
             install <address of its repository>, or --file <library>"
        );
    }
}

fn problems(state: &State) {
    for e in &state.check_errors {
        eprintln!("warning: {e}");
    }
}

fn updates(state: &State, json: bool) -> Result {
    if json {
        print_json(state);
        return Ok(());
    }
    problems(state);
    let mut any = false;
    for e in state.plugins.iter().filter(|e| e.update) {
        let (Some(i), Some(latest)) = (&e.installed, &e.latest) else {
            continue;
        };
        any = true;
        out!(
            "{}: {} → {latest}   ogm plugin update {}",
            e.name,
            i.version,
            e.id
        );
    }
    if let Some(update) = &state.ogm.update {
        any = true;
        out!(
            "OpenGearManager: {} → {}   {}",
            state.ogm.version,
            update.version,
            update.url
        );
    }
    if let Some(manager) = &state.ogm.package_manager {
        out!("OpenGearManager itself is updated by your package manager ({manager}).");
    }
    if !any && state.check_errors.is_empty() {
        out!("no newer versions of the plugins you installed");
    }
    Ok(())
}
