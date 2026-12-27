// SPDX-License-Identifier: MIT
//! Finds, downloads, checks, installs and removes plugins for the user the daemon runs as
//! (docs/STORE.md). Clients reach it as the service [`ogm_store_api::SERVICE`].
//!
//! A plugin is native code that runs with the daemon's rights, so what matters is whose it is:
//! only repositories of the OpenGearManager organization are installed without asking. The
//! checksums of a release protect against broken downloads and nothing more.
//!
//! Plugins are loaded when the daemon starts and never unloaded, so changes take effect with
//! its next start ([`Settings::restart`]).

pub mod address;
pub mod files;
pub mod http;
pub mod index;
pub mod probe;
pub mod release;
mod todo;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ogm_core::{MainConfig, Service};
use ogm_platform::Paths;
use ogm_platform::usb::UsbDevice;
use ogm_plugin_api::{API_VERSION, PluginManifest, PluginTransport, UsbId, Value};
use ogm_protocol::api::{ApiResult, PluginInfo};
use ogm_protocol::rpc::{RpcError, params, to_value};
use ogm_store_api::{
    Check, Checks, Done, Entry, Install, Installed, Job, Keeper, Ogm, Origin, Pending, Plugin,
    Preview, Release, State, Suggestion,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;

use address::{Repository, Url};
use files::{Files, Record, Records, Source};
use http::{Http, Problem, Timeouts};
use index::Listed;
use release::{Checked, is_newer};

/// Between two looks for new versions that the user did not ask for.
const DAY: u64 = 24 * 60 * 60;
/// Nobody could be reached: not before this, unless the user asks.
const RETRY: Duration = Duration::from_secs(60 * 60);
const MAX_SOURCES: usize = 100;

const RELEASES: &str = "https://github.com/OpenGearManager/OpenGearManager/releases/latest";

/// The package manager that OGM was built for, if any: set by what builds the package
/// (`OGM_PACKAGE_MANAGER=pacman cargo build`).
const PACKAGE_MANAGER: Option<&str> = option_env!("OGM_PACKAGE_MANAGER");

/// Text of others for people to read: one line without control characters or those that turn
/// the direction of writing, and not endless.
pub fn clean(text: &str, max: usize) -> String {
    let hidden = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let text: String = (text.chars().take(max * 4))
        .filter(|c| c.is_whitespace() || !(c.is_control() || hidden(*c)))
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let mut text: String = text.chars().take(max - 1).collect();
    text.push('…');
    text
}

/// Reads the manifest of a library.
pub type Describe = Box<dyn Fn(&Path) -> Result<PluginManifest, String> + Send + Sync>;

/// What differs between the daemon, `ogm --direct` and tests.
pub struct Settings {
    /// Tries a library out ([`probe`]).
    pub describe: Describe,
    /// Told when the daemon is to start again; `None`: it cannot.
    pub restart: Option<Arc<Notify>>,
    /// Why nothing can be installed or removed.
    pub blocked: Option<String>,
    pub package_manager: Option<String>,
    /// OpenGearManager's list.
    pub index: String,
    /// Redirects to the newest release of OGM.
    pub releases: String,
    /// Allow `http://` on loopback. Only for tests: nothing a user can set leads here.
    pub loopback: bool,
    /// Asked in place of `https://github.com`. Only for tests, too.
    pub github: Option<String>,
    pub timeouts: Timeouts,
    pub usb: Box<dyn Fn() -> Vec<UsbDevice> + Send + Sync>,
    /// Files that may let the user at devices (udev).
    pub rules: Vec<PathBuf>,
    /// Seconds since 1970.
    pub now: Box<dyn Fn() -> u64 + Send + Sync>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            describe: Box::new(probe::here),
            restart: None,
            blocked: None,
            package_manager: PACKAGE_MANAGER.map(str::to_owned),
            index: index::URL.into(),
            releases: RELEASES.into(),
            loopback: false,
            github: None,
            timeouts: Timeouts::default(),
            usb: Box::new(ogm_platform::usb::hid_devices),
            rules: todo::rule_files(),
            now: Box::new(|| {
                let time = SystemTime::now().duration_since(UNIX_EPOCH);
                time.map_or(0, |t| t.as_secs())
            }),
        }
    }
}

/// The plugins this daemon runs, for comparing them with what is installed.
#[derive(Default)]
pub struct Running {
    pub plugins: Vec<PluginInfo>,
    /// Libraries that were not used because another with the same id came first.
    pub hidden: Vec<(PluginManifest, PathBuf)>,
    /// What went wrong when they were loaded.
    pub warnings: Vec<String>,
}

/// What was found out from servers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Cache {
    /// When, in seconds since 1970.
    checked: Option<u64>,
    /// The OGM that wrote this: a newer one brings a newer list.
    by: String,
    /// The list as text, which is read again each time with the same care.
    index: Option<String>,
    /// By repository.
    latest: BTreeMap<String, Latest>,
    ogm: Option<String>,
    errors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Latest {
    id: String,
    name: String,
    description: String,
    version: String,
    /// Why it cannot be installed here.
    problem: Option<String>,
}

impl Latest {
    fn of(release: &Checked) -> Self {
        Self {
            id: release.id.clone(),
            name: release.name.clone(),
            description: release.description.clone(),
            version: release.version.clone(),
            problem: release.files.as_ref().err().cloned(),
        }
    }
}

/// Before plugins are loaded: puts the plugin folder in order after a crash.
pub fn recover(data_dir: &Path) -> std::io::Result<()> {
    Files::new(data_dir).recover()
}

/// Manifests for the udev rules of plugins that may not be installed yet: those of
/// OpenGearManager's list as this program knows it, and those installed for this user.
pub fn known_manifests(data_dir: Option<&Path>) -> Vec<PluginManifest> {
    let manifest = |id: String, name: String, usb_ids: Vec<UsbId>| PluginManifest {
        id,
        name,
        version: String::new(),
        license: String::new(),
        description: String::new(),
        platforms: Vec::new(),
        usb_ids,
        api_version: API_VERSION,
        kinds: Vec::new(),
    };
    let listed = index::bundled().into_iter();
    let mut known: Vec<_> = listed.map(|e| manifest(e.id, e.name, e.usb_ids)).collect();
    let records = data_dir.and_then(|dir| Files::new(dir).records().ok());
    for (id, record) in records.unwrap_or_default().plugins {
        known.retain(|m| m.id != id);
        known.push(manifest(id, record.name, record.usb_ids));
    }
    known
}

type Failed = RpcError;

fn failed(text: impl Into<String>) -> Failed {
    RpcError::new(RpcError::PLUGIN, text)
}

fn refused(text: impl Into<String>) -> Failed {
    RpcError::new(RpcError::VALIDATION, text)
}

fn not_found(text: impl Into<String>) -> Failed {
    RpcError::new(RpcError::NOT_FOUND, text)
}

pub struct Store(Arc<Inner>);

struct Inner {
    settings: Settings,
    files: Files,
    config: PathBuf,
    config_dir: PathBuf,
    running: Running,
    /// Checksums of the libraries of installed plugins when the daemon started.
    started: BTreeMap<String, String>,
    http: Http,
    /// Held while something is downloaded or changed.
    work: Arc<tokio::sync::Mutex<()>>,
    job: Mutex<Option<Job>>,
    /// The last time that no server could be reached.
    offline: Mutex<Option<Instant>>,
}

impl Store {
    /// After [`recover`]. `running` is what was loaded since.
    pub fn new(paths: &Paths, running: Running, settings: Settings) -> Store {
        let files = Files::new(&paths.data_dir);
        let records = files.records().unwrap_or_else(|e| {
            tracing::warn!("{e}");
            Records::default()
        });
        let library = |(id, r): (&String, &Record)| Some((id.clone(), r.library()?.sha256.clone()));
        let store = Inner {
            started: records.plugins.iter().filter_map(library).collect(),
            http: Http::new(
                settings.loopback,
                settings.github.clone(),
                settings.timeouts.clone(),
            ),
            config: paths.main_config(),
            config_dir: paths.config_dir.clone(),
            files,
            running,
            settings,
            work: Arc::default(),
            job: Mutex::default(),
            offline: Mutex::default(),
        };
        let listed = store.index(&store.cache());
        for wanted in store.configured(&records, &store.config().0) {
            let how = if listed.iter().any(|e| e.id == wanted) {
                format!("The app offers it, or: ogm plugin install {wanted}")
            } else {
                "It is not in OpenGearManager's list: install it from its repository or a file"
                    .into()
            };
            tracing::warn!(
                "something is set up for the plugin `{wanted}`, which is not installed. {how}"
            );
        }
        Store(Arc::new(store))
    }

    /// Runs `f` on a thread that may block, to its end also if the caller goes away. Only one
    /// at a time. `what` is shown meanwhile, if it is not empty.
    async fn work<T: Send + 'static>(
        &self,
        what: &str,
        f: impl FnOnce(&Inner) -> Result<T, Failed> + Send + 'static,
    ) -> Result<T, Failed> {
        let Ok(turn) = self.0.work.clone().try_lock_owned() else {
            return Err(failed(
                "another plugin is being installed or looked up. Try again when that is done",
            ));
        };
        let inner = self.0.clone();
        if !what.is_empty() {
            let what = what.to_owned();
            inner.set_job(Some(Job {
                what,
                ..Job::default()
            }));
        }
        let task = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let result = f(&inner);
            inner.set_job(None);
            let _ = files::remove(&inner.files.staging());
            result
        });
        task.await.unwrap_or_else(|e| {
            self.0.set_job(None);
            Err(RpcError::internal(e.to_string()))
        })
    }

    async fn state(&self) -> Result<State, Failed> {
        let inner = self.0.clone();
        let task = tokio::task::spawn_blocking(move || inner.state());
        let result = task.await;
        result.unwrap_or_else(|e| Err(RpcError::internal(e.to_string())))
    }

    async fn check(&self, force: bool) -> Result<State, Failed> {
        if force {
            self.work("", |inner| inner.look()).await?;
        } else if self.0.is_due() {
            // Somebody else is at it: that will do.
            let _ = self.work("", |inner| inner.look()).await;
        }
        self.state().await
    }

    fn restart(&self) -> Result<(), Failed> {
        let restart = self.0.settings.restart.clone();
        let restart = restart.ok_or_else(|| {
            RpcError::new(
                RpcError::UNSUPPORTED,
                "this daemon cannot start itself again; restart its service",
            )
        })?;
        if self.0.work.try_lock().is_err() {
            return Err(failed("a plugin is being installed; restart after that"));
        }
        tokio::spawn(async move {
            // So that this answer still arrives.
            tokio::time::sleep(Duration::from_millis(200)).await;
            restart.notify_one();
        });
        Ok(())
    }
}

#[async_trait::async_trait]
impl Service for Store {
    fn name(&self) -> &str {
        ogm_store_api::SERVICE
    }

    async fn call(&self, method: &str, p: Value) -> ApiResult<Value> {
        use ogm_store_api as api;
        let plugin = |p: Value| -> Result<String, Failed> {
            let Plugin { id } = params(p)?;
            Ok(id)
        };
        let repository = |p: Value| -> Result<String, Failed> {
            let api::Repository { repository } = params(p)?;
            Ok(repository)
        };
        match method {
            api::STATE => to_value(self.state().await?),
            api::CHECK => {
                let Check { force } = if p.is_null() {
                    Check::default()
                } else {
                    params(p)?
                };
                to_value(self.check(force).await?)
            }
            api::INSPECT => {
                let r = repository(p)?;
                to_value(self.work("", move |i| i.inspect(&r)).await?)
            }
            api::INSTALL => {
                let what: Install = params(p)?;
                let name = match &what {
                    Install::Listed { id, .. } => id.clone(),
                    Install::Repository { repository, .. } => clean(repository, 200),
                    Install::File { path } => clean(path, 200),
                };
                to_value(self.work(&name, move |i| i.install(what)).await?)
            }
            api::UPDATE => {
                let id = plugin(p)?;
                let name = clean(&id, 80);
                to_value(self.work(&name, move |i| i.update(&id)).await?)
            }
            api::ROLLBACK => {
                let id = plugin(p)?;
                let name = clean(&id, 80);
                to_value(self.work(&name, move |i| i.rollback(&id)).await?)
            }
            api::REMOVE => {
                let id = plugin(p)?;
                let name = clean(&id, 80);
                to_value(self.work(&name, move |i| i.remove(&id)).await?)
            }
            api::DISMISS => {
                let id = plugin(p)?;
                to_value(self.work("", move |i| i.dismiss(&id)).await?)
            }
            api::ADD_SOURCE => {
                let r = repository(p)?;
                to_value(self.work("", move |i| i.add_source(&r)).await?)
            }
            api::REMOVE_SOURCE => {
                let r = repository(p)?;
                to_value(self.work("", move |i| i.remove_source(&r)).await?)
            }
            api::SET_CHECKS => {
                let Checks { enabled } = params(p)?;
                to_value(self.work("", move |i| i.set_checks(enabled)).await?)
            }
            api::RESTART => to_value(self.restart()?),
            other => Err(RpcError::method_not_found(other)),
        }
    }
}

impl Inner {
    fn set_job(&self, job: Option<Job>) {
        *self.job.lock().unwrap_or_else(PoisonError::into_inner) = job;
    }

    /// The main config, or the default one and what is wrong with it.
    fn config(&self) -> (MainConfig, Option<String>) {
        match MainConfig::load(&self.config) {
            Ok(config) => (config, None),
            Err(e) => (MainConfig::default(), Some(e.to_string())),
        }
    }

    fn cache(&self) -> Cache {
        let cache = files::read_json(&self.files.cache()).unwrap_or_else(|e| {
            tracing::debug!("{e}");
            None
        });
        cache.unwrap_or_default()
    }

    fn index(&self, cache: &Cache) -> Vec<Listed> {
        let fresh = cache.by == env!("CARGO_PKG_VERSION");
        let fetched = cache.index.as_ref().filter(|_| fresh);
        (fetched.and_then(|text| index::parse(text).ok())).unwrap_or_else(index::bundled)
    }

    fn records(&self) -> Result<Records, Failed> {
        self.files.records().map_err(|e| failed(e.to_string()))
    }

    fn changeable(&self) -> Result<(), Failed> {
        match &self.settings.blocked {
            Some(why) => Err(RpcError::new(RpcError::UNSUPPORTED, why.clone())),
            None => Ok(()),
        }
    }

    fn repository(&self, text: &str) -> Result<Repository, Failed> {
        Repository::parse(text, self.settings.loopback).map_err(refused)
    }

    fn origin(&self, repository: &Repository, index: &[Listed]) -> Origin {
        if repository.is_ours() {
            Origin::OpenGearManager
        } else if index.iter().any(|e| e.repository.same(repository)) {
            let by = repository.owner().to_owned();
            Origin::Listed { by }
        } else {
            Origin::Custom
        }
    }

    fn origin_of(&self, record: &Record, index: &[Listed]) -> Origin {
        let repository = record.source.repository();
        match repository.and_then(|r| Repository::parse(r, self.settings.loopback).ok()) {
            Some(repository) => self.origin(&repository, index),
            None => Origin::File,
        }
    }

    // ---- what there is

    fn state(&self) -> Result<State, Failed> {
        let (config, config_error) = self.config();
        let cache = self.cache();
        let index = self.index(&cache);
        let records = self.records()?;
        let platform = release::platform();
        let mut plugins: BTreeMap<String, Entry> = BTreeMap::new();
        for listed in &index {
            let latest = cache.latest.get(&listed.repository.to_string());
            let unavailable = if listed.platforms.contains(&platform) {
                latest.and_then(|l| l.problem.clone())
            } else {
                Some(format!("there is no build for this system ({platform})"))
            };
            let entry = Entry {
                id: listed.id.clone(),
                name: listed.name.clone(),
                description: listed.description.clone(),
                origin: self.origin(&listed.repository, &index),
                repository: Some(listed.repository.to_string()),
                categories: listed.categories.clone(),
                latest: latest.map(|l| l.version.clone()),
                unavailable,
                ..Entry::default()
            };
            plugins.insert(listed.id.clone(), entry);
        }
        let mut sources = Vec::new();
        for text in config.plugins.sources.iter().take(MAX_SOURCES) {
            let mut source = ogm_store_api::Source {
                repository: clean(text, 300),
                plugin: None,
                problem: None,
            };
            match Repository::parse(text, self.settings.loopback) {
                Err(e) => source.problem = Some(e),
                Ok(repository) => {
                    source.repository = repository.to_string();
                    match cache.latest.get(&source.repository) {
                        None => source.problem = Some("it was not looked up yet".into()),
                        Some(latest) => {
                            source.plugin = Some(latest.id.clone());
                            let known = plugins.get(&latest.id);
                            let known = known.and_then(|e| e.repository.clone());
                            match known {
                                Some(other) if other != source.repository => {
                                    source.problem = Some(format!(
                                        "its plugin `{}` is offered from {other} already",
                                        latest.id
                                    ));
                                }
                                Some(_) => {}
                                None => {
                                    let entry = Entry {
                                        id: latest.id.clone(),
                                        name: latest.name.clone(),
                                        description: latest.description.clone(),
                                        origin: self.origin(&repository, &index),
                                        repository: Some(source.repository.clone()),
                                        latest: Some(latest.version.clone()),
                                        unavailable: latest.problem.clone(),
                                        ..Entry::default()
                                    };
                                    plugins.insert(latest.id.clone(), entry);
                                }
                            }
                        }
                    }
                }
            }
            sources.push(source);
        }
        for (id, record) in &records.plugins {
            let entry = plugins.entry(id.clone()).or_default();
            let repository = record.source.repository();
            let latest = repository.and_then(|r| cache.latest.get(r));
            let latest = latest.filter(|l| l.id == *id);
            let update = latest
                .is_some_and(|l| l.problem.is_none() && is_newer(&l.version, &record.version));
            *entry = Entry {
                id: id.clone(),
                name: record.name.clone(),
                description: record.description.clone(),
                origin: self.origin_of(record, &index),
                repository: repository.map(str::to_owned),
                categories: std::mem::take(&mut entry.categories),
                latest: latest.map(|l| l.version.clone()),
                update,
                unavailable: None,
                disabled: false,
                installed: Some(self.installed(id, record, &config, &index)),
            };
        }
        for info in &self.running.plugins {
            let m = &info.manifest;
            if records.plugins.contains_key(&m.id) {
                continue;
            }
            let path = info.source.as_ref().and_then(|s| s.path.as_deref());
            let library =
                (info.source.as_ref()).is_some_and(|s| s.transport == PluginTransport::Library);
            let removed = self.started.contains_key(&m.id);
            let keeper = match path {
                _ if removed => Keeper::Ogm,
                Some(path) if library && !ogm_plugins::in_system_folder(path) => Keeper::Hand,
                _ => Keeper::System,
            };
            let entry = plugins.entry(m.id.clone()).or_insert_with(|| Entry {
                id: m.id.clone(),
                name: clean(&m.name, 80),
                description: clean(&m.description, 400),
                origin: match keeper {
                    Keeper::System => Origin::OpenGearManager,
                    _ => Origin::File,
                },
                ..Entry::default()
            });
            entry.installed = Some(Installed {
                version: clean(&m.version, 80),
                keeper,
                path: path.map(|p| p.display().to_string()),
                pending: removed.then_some(Pending::Stop),
                previous: None,
                hides: self.hidden_version(&m.id),
                problem: None,
                todo: Vec::new(),
            });
        }
        for id in &config.plugins.disabled {
            if let Some(entry) = plugins.get_mut(id) {
                entry.disabled = true;
            }
        }
        let suggestions = self.suggestions(&records, &config, &index, &plugins);
        let mut unknown = self.configured(&records, &config);
        unknown.retain(|id| !plugins.contains_key(id));
        let restart_needed =
            (plugins.values()).any(|e| e.installed.as_ref().is_some_and(|i| i.pending.is_some()));
        let mut plugins: Vec<_> = plugins.into_values().collect();
        plugins.sort_by_cached_key(|e| (e.name.to_lowercase(), e.id.clone()));
        let current = env!("CARGO_PKG_VERSION");
        let newer = (cache.ogm.as_ref())
            .filter(|v| self.settings.package_manager.is_none() && is_newer(v, current));
        let mut check_errors = cache.errors;
        check_errors.extend(config_error);
        Ok(State {
            plugins,
            sources,
            suggestions,
            unknown: unknown.into_iter().collect(),
            ogm: Ogm {
                version: current.into(),
                update: newer.map(|version| Release {
                    version: version.clone(),
                    url: self.settings.releases.clone(),
                }),
                package_manager: self.settings.package_manager.clone(),
            },
            checks: config.updates.check,
            checked: cache.checked,
            check_errors,
            blocked: self.settings.blocked.clone(),
            restart_needed,
            can_restart: self.settings.restart.is_some(),
            job: (self.job.lock().unwrap_or_else(PoisonError::into_inner)).clone(),
        })
    }

    fn installed(
        &self,
        id: &str,
        record: &Record,
        config: &MainConfig,
        index: &[Listed],
    ) -> Installed {
        let sha256 = record.library().map(|l| l.sha256.as_str());
        let pending = match self.started.get(id) {
            None => Some(Pending::Start),
            Some(before) if Some(before.as_str()) != sha256 => Some(Pending::Change),
            Some(_) => None,
        };
        let library = record.library().map(|l| self.files.plugins().join(&l.name));
        let running = self.running.plugins.iter().find(|p| p.manifest.id == id);
        let disabled = config.plugins.disabled.iter().any(|d| d == id);
        let problem = match running {
            _ if pending.is_some() || disabled => None,
            Some(running) => {
                let used = running.source.as_ref().and_then(|s| s.path.as_ref());
                (used != library.as_ref()).then(|| match used {
                    Some(path) => format!("the copy at {} is used instead", path.display()),
                    None => "the one that is part of this program is used instead".into(),
                })
            }
            None => {
                let name = library.as_ref().and_then(|l| l.file_name()?.to_str());
                let why = (self.running.warnings.iter())
                    .find(|w| name.is_some_and(|name| w.contains(name)));
                Some(match why {
                    Some(why) => format!("it did not start: {}", clean(why, 400)),
                    None => "it did not start; the daemon's log may say why".into(),
                })
            }
        };
        Installed {
            version: record.version.clone(),
            keeper: Keeper::Ogm,
            path: library.map(|p| p.display().to_string()),
            pending,
            previous: (record.previous.as_ref()).map(|p| p.record.version.clone()),
            hides: self.hidden_version(id),
            problem,
            todo: self.todo(id, record, &self.origin_of(record, index)),
        }
    }

    /// The version of a copy in the system's folder that is not used.
    fn hidden_version(&self, id: &str) -> Option<String> {
        let mut hidden = self.running.hidden.iter();
        let (m, _) = hidden.find(|(m, p)| m.id == id && ogm_plugins::in_system_folder(p))?;
        Some(clean(&m.version, 80))
    }

    fn todo(&self, id: &str, record: &Record, origin: &Origin) -> Vec<ogm_store_api::Todo> {
        let mut list = Vec::new();
        let ours = *origin == Origin::OpenGearManager;
        list.extend(todo::system_files(
            &record.system,
            &self.files.system(id),
            ours,
        ));
        list.extend(todo::device_access(&record.usb_ids, &self.settings.rules));
        list
    }

    /// Plugins that have settings, or devices with settings, and are not here.
    fn configured(&self, records: &Records, config: &MainConfig) -> BTreeSet<String> {
        let mut wanted = BTreeSet::new();
        if let Some(devices) = &config.devices {
            let ids = devices.managed.iter().chain(&devices.paused);
            wanted.extend(ids.filter_map(|id| Some(id.split_once(':')?.0.to_owned())));
        }
        // `PluginInit::config_dir`: a folder for each plugin that keeps settings.
        let folders = std::fs::read_dir(self.config_dir.join("plugins"));
        for folder in folders.into_iter().flatten().flatten() {
            let used = std::fs::read_dir(folder.path()).is_ok_and(|mut d| d.next().is_some());
            wanted.extend(folder.file_name().into_string().ok().filter(|_| used));
        }
        wanted.retain(|id| release::is_id(id) && self.is_wanting(id, records, config));
        wanted
    }

    /// Not here, and nobody said that this is how it should be.
    fn is_wanting(&self, id: &str, records: &Records, config: &MainConfig) -> bool {
        !(records.plugins.contains_key(id)
            || records.declined.contains(id)
            || config.plugins.disabled.iter().any(|d| d == id)
            || self.running.plugins.iter().any(|p| p.manifest.id == id))
    }

    fn suggestions(
        &self,
        records: &Records,
        config: &MainConfig,
        index: &[Listed],
        plugins: &BTreeMap<String, Entry>,
    ) -> Vec<Suggestion> {
        let configured = self.configured(records, config);
        let devices = (self.settings.usb)();
        let handles = |ids: &[UsbId], d: &UsbDevice| {
            let product = |id: &UsbId| id.product_id.is_none_or(|p| p == d.product_id);
            (ids.iter()).any(|id| id.vendor_id == d.vendor_id && product(id))
        };
        let handled = |d: &UsbDevice| {
            let running = self.running.plugins.iter();
            running.clone().any(|p| handles(&p.manifest.usb_ids, d))
                || records.plugins.values().any(|r| handles(&r.usb_ids, d))
        };
        let free: Vec<_> = devices.iter().filter(|d| !handled(d)).collect();
        let can_be = |e: &&Listed| {
            plugins.get(&e.id).is_some_and(|e| e.unavailable.is_none())
                && self.is_wanting(&e.id, records, config)
        };
        index
            .iter()
            .filter(can_be)
            .filter_map(|e| {
                let connected = free.iter().filter(|d| handles(&e.usb_ids, d));
                let mut connected: Vec<_> = connected
                    .map(|d| match clean(&d.name, 80) {
                        name if name.is_empty() => {
                            format!("USB device {:04x}:{:04x}", d.vendor_id, d.product_id)
                        }
                        name => name,
                    })
                    .collect();
                connected.dedup();
                let configured = configured.contains(&e.id);
                (configured || !connected.is_empty()).then(|| Suggestion {
                    plugin: e.id.clone(),
                    connected,
                    configured,
                })
            })
            .collect()
    }

    // ---- looking for new versions

    /// Whether to look without being asked.
    fn is_due(&self) -> bool {
        let offline = *self.offline.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.config().0.updates.check || offline.is_some_and(|t| t.elapsed() < RETRY) {
            return false;
        }
        let now = (self.settings.now)();
        // Also if the clock was wrong then.
        (self.cache().checked).is_none_or(|then| then > now || now - then >= DAY)
    }

    /// Asks the servers: the list, the plugins that are installed or that the user added the
    /// repository of, and OGM itself unless a package manager looks after it.
    fn look(&self) -> Result<(), Failed> {
        let records = self.records()?;
        let mut cache = self.cache();
        if cache.by != env!("CARGO_PKG_VERSION") {
            cache.index = None;
            cache.ogm = None;
            cache.by = env!("CARGO_PKG_VERSION").into();
        }
        cache.errors.clear();
        let mut reached = false;
        let mut note = |what: &str, problem: Problem| {
            reached |= !matches!(problem, Problem::Unreachable(_));
            cache.errors.push(format!("{what}: {problem}"));
        };
        let url = |text: &str| Url::parse(text, self.settings.loopback).map_err(RpcError::internal);
        let list = (self.http.text(&url(&self.settings.index)?, index::MAX_SIZE))
            .and_then(|text| index::parse(&text).map(|_| text).map_err(Problem::Bad));
        let mut any = list.is_ok();
        match list {
            Ok(text) => cache.index = Some(text),
            Err(e) => note("OpenGearManager's list of plugins", e),
        }
        let sources = self.config().0.plugins.sources;
        let sources = sources.into_iter().take(MAX_SOURCES);
        let installed = records.plugins.values();
        let installed = installed.filter_map(|r| r.source.repository().map(str::to_owned));
        let repositories: BTreeSet<_> = (sources.chain(installed))
            .filter_map(|text| Repository::parse(&text, self.settings.loopback).ok())
            .collect();
        for repository in &repositories {
            match self.release(repository) {
                Ok(release) => {
                    any = true;
                    let name = repository.to_string();
                    cache.latest.insert(name, Latest::of(&release));
                }
                Err(e) => note(&repository.to_string(), e),
            }
        }
        if self.settings.package_manager.is_none() {
            match self.http.location(&url(&self.settings.releases)?) {
                // Without a release GitHub leads to the page that says so.
                Ok(to) => {
                    any = true;
                    let version = to.as_ref().and_then(|to| to.as_str().split_once("/tag/v"));
                    cache.ogm = version
                        .map(|(_, version)| version.to_owned())
                        .filter(|v| semver::Version::parse(v).is_ok());
                }
                Err(Problem::Missing) => {}
                Err(e) => note("OpenGearManager", e),
            }
        }
        let known: BTreeSet<_> = repositories.iter().map(ToString::to_string).collect();
        cache
            .latest
            .retain(|repository, _| known.contains(repository));
        let offline = !(any || reached);
        *self.offline.lock().unwrap_or_else(PoisonError::into_inner) = offline.then(Instant::now);
        if !offline {
            cache.checked = Some((self.settings.now)());
        }
        self.save(&cache)
    }

    fn save(&self, cache: &Cache) -> Result<(), Failed> {
        files::write_json(&self.files.cache(), cache).map_err(|e| failed(e.to_string()))
    }

    fn release(&self, repository: &Repository) -> Result<Checked, Problem> {
        let url = repository.release(self.settings.loopback);
        let text = self
            .http
            .text(&url.map_err(Problem::Bad)?, release::MAX_MANIFEST)?;
        release::check(&text).map_err(Problem::Bad)
    }

    /// The same, for somebody who asked for just this.
    fn ask(&self, repository: &Repository) -> Result<Checked, Failed> {
        self.release(repository).map_err(|e| match e {
            Problem::Missing => not_found(format!(
                "{repository} has no release with a plugin for OGM ({} is missing)",
                ogm_plugin_release::RELEASE_FILE
            )),
            e => failed(format!("{repository}: {e}")),
        })
    }

    fn remember(&self, repository: &Repository, release: &Checked) -> Result<(), Failed> {
        let mut cache = self.cache();
        let latest = Latest::of(release);
        cache.latest.insert(repository.to_string(), latest);
        self.save(&cache)
    }

    fn set_checks(&self, enabled: bool) -> Result<(), Failed> {
        self.changeable()?;
        (ogm_core::config::save_update_check(&self.config, enabled))
            .map_err(|e| failed(e.to_string()))
    }

    // ---- sources

    fn inspect(&self, text: &str) -> Result<Preview, Failed> {
        let repository = self.repository(text)?;
        let release = self.ask(&repository)?;
        let index = self.index(&self.cache());
        let problem = match &release.files {
            Err(e) => Some(e.clone()),
            Ok(_) => self
                .conflict(&release.id, Some(&repository.to_string()))
                .err()
                .map(|e| e.message),
        };
        Ok(Preview {
            origin: self.origin(&repository, &index),
            repository: repository.to_string(),
            size: release.files.as_ref().map_or(0, release::Files::size),
            problem,
            id: release.id,
            name: release.name,
            description: release.description,
            version: release.version,
            license: release.license,
        })
    }

    fn add_source(&self, text: &str) -> Result<(), Failed> {
        self.changeable()?;
        let repository = self.repository(text)?;
        // It must be one: a typing error is found now.
        let release = self.ask(&repository)?;
        self.remember(&repository, &release)?;
        self.keep_source(&repository)
    }

    fn keep_source(&self, repository: &Repository) -> Result<(), Failed> {
        let (config, error) = self.config();
        if let Some(e) = error {
            return Err(failed(e));
        }
        let mut sources = config.plugins.sources;
        let parse = |s: &String| Repository::parse(s, self.settings.loopback).ok();
        if sources.iter().filter_map(parse).any(|s| s.same(repository)) {
            return Ok(());
        }
        if sources.len() >= MAX_SOURCES {
            return Err(failed("there are too many repositories already"));
        }
        sources.push(repository.to_string());
        self.save_sources(&sources)
    }

    fn save_sources(&self, sources: &[String]) -> Result<(), Failed> {
        (ogm_core::config::save_plugin_sources(&self.config, sources))
            .map_err(|e| failed(e.to_string()))
    }

    fn remove_source(&self, text: &str) -> Result<(), Failed> {
        self.changeable()?;
        let (config, error) = self.config();
        if let Some(e) = error {
            return Err(failed(e));
        }
        let mut sources = config.plugins.sources;
        let wanted = Repository::parse(text, self.settings.loopback).ok();
        let is_it = |s: &String| match (&wanted, Repository::parse(s, self.settings.loopback)) {
            (Some(wanted), Ok(s)) => s.same(wanted),
            // One that somebody wrote into the file and that is none.
            _ => clean(s, 300) == text,
        };
        let records = self.records()?;
        let mut installed = records.plugins.iter();
        let user =
            installed.find(|(_, r)| r.source.repository().is_some_and(|r| is_it(&r.to_owned())));
        if let Some((id, _)) = user {
            return Err(refused(format!(
                "the plugin `{id}` comes from there; remove it first"
            )));
        }
        let before = sources.len();
        sources.retain(|s| !is_it(s));
        if sources.len() == before {
            return Err(not_found(format!(
                "`{}` is not among the repositories you added",
                clean(text, 200)
            )));
        }
        self.save_sources(&sources)
    }

    // ---- installing

    /// Whether `id` may be installed from `repository` (`None`: from a file) as far as other
    /// copies go.
    fn conflict(&self, id: &str, repository: Option<&str>) -> Result<(), Failed> {
        if let Some(record) = self.records()?.plugins.get(id) {
            let same = match (record.source.repository(), repository) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                (a, b) => a.is_none() && b.is_none(),
            };
            // Another plugin with that id must not take the place of the one that is trusted.
            if !same {
                let from = record.source.repository().unwrap_or("a file");
                return Err(refused(format!(
                    "`{id}` is installed from {from}. Remove that one first"
                )));
            }
            return Ok(());
        }
        let running = self.running.plugins.iter().find(|p| p.manifest.id == id);
        let path = running.and_then(|p| p.source.as_ref()?.path.as_ref());
        match path {
            Some(path) if path.parent() == Some(self.files.plugins()) && path.exists() => {
                Err(refused(format!(
                    "`{id}` was put into the plugin folder by hand. Move {} away first",
                    path.display()
                )))
            }
            _ => Ok(()),
        }
    }

    fn consent(
        &self,
        origin: &Origin,
        repository: &Repository,
        trust: Option<&str>,
    ) -> Result<(), Failed> {
        if !origin.needs_consent() || trust == Some(&repository.to_string()) {
            return Ok(());
        }
        Err(refused(format!(
            "{repository} is not OpenGearManager's. A plugin can do everything that you can on \
             this computer, so say first that you trust it"
        )))
    }

    fn install(&self, what: Install) -> Result<Done, Failed> {
        self.changeable()?;
        let index = self.index(&self.cache());
        match what {
            Install::Listed { id, trust } => {
                let listed = index.iter().find(|e| e.id == id);
                let listed = listed.ok_or_else(|| {
                    not_found(format!(
                        "OpenGearManager's list has no plugin `{}`",
                        clean(&id, 80)
                    ))
                })?;
                let origin = self.origin(&listed.repository, &index);
                self.consent(&origin, &listed.repository, trust.as_deref())?;
                self.fetch(&listed.repository, Some(&id), &origin)
            }
            Install::Repository { repository, trust } => {
                let repository = self.repository(&repository)?;
                let origin = self.origin(&repository, &index);
                self.consent(&origin, &repository, trust.as_deref())?;
                let done = self.fetch(&repository, None, &origin)?;
                if origin == Origin::Custom {
                    self.keep_source(&repository)?;
                }
                Ok(done)
            }
            Install::File { path } => self.take(Path::new(&path)),
        }
    }

    fn update(&self, id: &str) -> Result<Done, Failed> {
        self.changeable()?;
        let records = self.records()?;
        let Some(record) = records.plugins.get(id) else {
            return Err(self.not_ours(id));
        };
        let repository = record.source.repository().ok_or_else(|| {
            refused(format!(
                "`{id}` was installed from a file; install the new file instead"
            ))
        })?;
        // The one that the user agreed to when installing it.
        let repository = self.repository(repository)?;
        let origin = self.origin(&repository, &self.index(&self.cache()));
        self.fetch(&repository, Some(id), &origin)
    }

    /// Why OGM leaves a plugin alone.
    fn not_ours(&self, id: &str) -> Failed {
        let id = clean(id, 80);
        let running = self.running.plugins.iter().find(|p| p.manifest.id == id);
        let Some(running) = running else {
            return not_found(format!("`{id}` is not installed"));
        };
        if self.started.contains_key(&id) {
            return not_found(format!("`{id}` is removed already"));
        }
        let path = running.source.as_ref().and_then(|s| s.path.as_deref());
        refused(match path {
            Some(path) if !ogm_plugins::in_system_folder(path) => format!(
                "`{id}` was not installed by OGM. It is the file {}",
                path.display()
            ),
            _ => format!("`{id}` came with OGM; whatever installed OGM updates and removes it"),
        })
    }

    /// Downloads, checks and installs the newest release.
    fn fetch(
        &self,
        repository: &Repository,
        id: Option<&str>,
        origin: &Origin,
    ) -> Result<Done, Failed> {
        let release = self.ask(repository)?;
        if let Some(id) = id
            && release.id != id
        {
            return Err(failed(format!(
                "{repository} has the plugin `{}` and not `{id}`",
                release.id
            )));
        }
        let from = repository.to_string();
        self.conflict(&release.id, Some(&from))?;
        let files = release.files.as_ref().map_err(|why| {
            failed(format!(
                "{} {} cannot be installed: {why}",
                release.name, release.version
            ))
        })?;
        let staging = self
            .files
            .new_staging()
            .map_err(|e| failed(e.to_string()))?;
        let system = staging.join("system");
        std::fs::create_dir_all(&system).map_err(|e| failed(e.to_string()))?;
        let total = files.size();
        let mut done = 0;
        let mut progress = |n| {
            done += n;
            self.set_job(Some(Job {
                what: release.name.clone(),
                done,
                total,
            }));
        };
        progress(0);
        for asset in files.all() {
            let is_system = files.system.iter().any(|(a, _)| a == asset);
            let folder = if is_system { &system } else { &staging };
            self.download(repository, &release, asset, folder, &mut progress)?;
        }
        let library = staging.join(&files.library.name);
        let manifest = (self.settings.describe)(&library)
            .map_err(|e| failed(format!("{}: {e}", release.name)))?;
        if (
            manifest.id.as_str(),
            manifest.version.as_str(),
            manifest.api_version,
        ) != (release.id.as_str(), release.version.as_str(), API_VERSION)
        {
            return Err(failed(format!(
                "the library is not what the release says: it is `{}` {}",
                clean(&manifest.id, 80),
                clean(&manifest.version, 80)
            )));
        }
        let own = std::iter::once(&files.library).chain(&files.extra);
        let record = Record {
            name: release.name.clone(),
            description: release.description.clone(),
            version: release.version.clone(),
            source: Source::Repository { repository: from },
            files: own
                .map(|a| files::Installed {
                    name: a.name.clone(),
                    sha256: a.sha256.clone(),
                })
                .collect(),
            system: files.system.iter().map(|(_, s)| s.clone()).collect(),
            usb_ids: release.usb_ids.clone(),
            previous: None,
        };
        self.put(&release.id, &staging, record.clone())?;
        self.remember(repository, &release)?;
        tracing::info!(plugin = %release.id, version = %release.version, %repository, "installed");
        Ok(self.done(&release.id, &record, origin))
    }

    fn put(&self, id: &str, staging: &Path, record: Record) -> Result<(), Failed> {
        let system = !record.system.is_empty();
        (self.files.replace(id, Some((staging, record)))).map_err(failed)?;
        if system {
            let place = self.files.system(id);
            files::remove(&place)
                .and_then(|()| std::fs::create_dir_all(place.parent().unwrap_or(&place)))
                .and_then(|()| std::fs::rename(staging.join("system"), &place))
                .map_err(|e| failed(format!("{}: {e}", place.display())))?;
        }
        Ok(())
    }

    fn done(&self, id: &str, record: &Record, origin: &Origin) -> Done {
        let now = record.library().map(|l| &l.sha256);
        Done {
            id: id.to_owned(),
            name: record.name.clone(),
            version: Some(record.version.clone()),
            restart_needed: self.started.get(id) != now,
            todo: self.todo(id, record, origin),
        }
    }

    fn download(
        &self,
        repository: &Repository,
        release: &Checked,
        asset: &release::Asset,
        folder: &Path,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), Failed> {
        let name = &asset.asset;
        let bad = |e: String| failed(format!("`{name}` of {repository}: {e}"));
        let url = repository.asset(&release.version, name, self.settings.loopback);
        let url = url.map_err(bad)?;
        let path = folder.join(&asset.name);
        let mut file = std::fs::File::create_new(&path).map_err(|e| bad(e.to_string()))?;
        let mut hash = Sha256::new();
        let mut size = 0;
        (self.http)
            .file(&url, asset.size, &mut |piece| {
                hash.update(piece);
                size += piece.len() as u64;
                progress(piece.len() as u64);
                file.write_all(piece).map_err(|e| e.to_string())
            })
            .map_err(|e| bad(e.to_string()))?;
        if size != asset.size {
            return Err(bad(format!(
                "it has {size} bytes instead of {}",
                asset.size
            )));
        }
        let hash: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if hash != asset.sha256 {
            return Err(bad(
                "its checksum is not the one the release gives; the file is damaged or was \
                 exchanged"
                    .into(),
            ));
        }
        set_mode(&file, asset.executable)
            .and_then(|()| file.sync_all())
            .map_err(|e| bad(e.to_string()))
    }

    /// Installs a library of this machine.
    fn take(&self, path: &Path) -> Result<Done, Failed> {
        let bad = |e: String| failed(format!("{}: {e}", clean(&path.display().to_string(), 300)));
        if !path.is_absolute() {
            return Err(refused("give the whole path of the file"));
        }
        let info = std::fs::metadata(path).map_err(|e| bad(e.to_string()))?;
        if !info.is_file() || info.len() > release::MAX_FILE {
            return Err(bad("this is not a plugin library".into()));
        }
        let staging = self
            .files
            .new_staging()
            .map_err(|e| failed(e.to_string()))?;
        let copy = staging.join(release::library_name("new"));
        std::fs::copy(path, &copy).map_err(|e| bad(e.to_string()))?;
        let manifest = (self.settings.describe)(&copy).map_err(bad)?;
        let id = manifest.id;
        if !release::is_id(&id) {
            return Err(bad(format!("`{}` cannot be a plugin's id", clean(&id, 80))));
        }
        if manifest.api_version != API_VERSION {
            return Err(bad(format!(
                "it has plugin interface {}, this OGM has {API_VERSION}",
                manifest.api_version
            )));
        }
        self.conflict(&id, None)?;
        let name = release::library_name(&id);
        std::fs::rename(&copy, staging.join(&name)).map_err(|e| bad(e.to_string()))?;
        let file = std::fs::File::open(staging.join(&name)).map_err(|e| bad(e.to_string()))?;
        let _ = set_mode(&file, false);
        let bytes = std::fs::read(staging.join(&name)).map_err(|e| bad(e.to_string()))?;
        let record = Record {
            name: clean(&manifest.name, 80),
            description: clean(&manifest.description, 400),
            version: clean(&manifest.version, 80),
            source: Source::File {
                path: path.display().to_string(),
            },
            files: vec![files::Installed {
                name,
                sha256: ogm_plugin_release::sha256(&bytes),
            }],
            system: Vec::new(),
            usb_ids: manifest.usb_ids,
            previous: None,
        };
        self.put(&id, &staging, record.clone())?;
        tracing::info!(plugin = %id, version = %record.version, file = %path.display(), "installed");
        Ok(self.done(&id, &record, &Origin::File))
    }

    fn rollback(&self, id: &str) -> Result<Done, Failed> {
        self.changeable()?;
        if !self.records()?.plugins.contains_key(id) {
            return Err(self.not_ours(id));
        }
        self.files.rollback(id).map_err(failed)?;
        let records = self.records()?;
        let record = (records.plugins.get(id)).ok_or_else(|| RpcError::internal("no record"))?;
        tracing::info!(plugin = %id, version = %record.version, "rolled back");
        let index = self.index(&self.cache());
        Ok(self.done(id, record, &self.origin_of(record, &index)))
    }

    fn remove(&self, id: &str) -> Result<Done, Failed> {
        self.changeable()?;
        let records = self.records()?;
        let Some(record) = records.plugins.get(id) else {
            return Err(self.not_ours(id));
        };
        self.files.replace(id, None).map_err(failed)?;
        self.dismiss(id)?;
        tracing::info!(plugin = %id, version = %record.version, "removed");
        Ok(Done {
            id: id.to_owned(),
            name: record.name.clone(),
            version: None,
            restart_needed: self.started.contains_key(id),
            todo: todo::left_behind(&record.system).into_iter().collect(),
        })
    }

    fn dismiss(&self, id: &str) -> Result<(), Failed> {
        self.changeable()?;
        if !release::is_id(id) {
            return Err(refused("this is not the id of a plugin"));
        }
        let mut records = self.records()?;
        records.declined.insert(id.to_owned());
        (self.files.save(&records)).map_err(|e| failed(e.to_string()))
    }
}

#[cfg(unix)]
fn set_mode(file: &std::fs::File, executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = if executable { 0o755 } else { 0o644 };
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &std::fs::File, _: bool) -> std::io::Result<()> {
    Ok(())
}
