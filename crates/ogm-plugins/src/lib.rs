// SPDX-License-Identifier: MIT
//! Finds and loads the plugins of a program (docs/PLUGINS.md of ogm-sdk §5).
//!
//! In order of precedence, highest first:
//! 1. plugin libraries in the plugin folders ([`standard_folders`]; a later folder wins),
//! 2. plugins linked into the program (cargo features, off by default).
//!
//! The host only loads libraries. A plugin that runs in a process of its own (an executable,
//! a root helper on a socket) comes with a proxy library that forwards the messages
//! (`ogm_plugin_sdk::export_proxy!`).
//!
//! `plugins.disabled` is checked against the manifest before a library is started. A plugin
//! is a driver (registered with the [`PluginHost`]), an extension or an action provider
//! (both handed to the core, see [`load`]), or several of them.

pub mod library;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ogm_core::{CoreParts, Extension, PluginsConfig};
use ogm_plugin_api::{
    API_VERSION, Plugin, PluginInit, PluginManifest, PluginSource, PluginTransport, safe_file_name,
};
use ogm_plugin_host::PluginHost;
use ogm_protocol::actions::{ActionProvider, RemoteActionProvider};
use ogm_protocol::desktop::Desktop;
use ogm_protocol::extension::{ExtensionInit, RemoteExtension};
use ogm_protocol::plugin::RemotePlugin;

pub use library::Library;

/// Drivers linked into this build (cargo features), created with their config.
pub fn builtin(cfg: &PluginsConfig) -> Vec<Arc<dyn Plugin>> {
    #[allow(unused_mut)]
    let mut plugins: Vec<Arc<dyn Plugin>> = Vec::new();
    #[allow(unused)]
    let init = |id: &str| PluginInit {
        config: cfg.plugin_config(id).unwrap_or_default(),
        ..Default::default()
    };
    // Without devices the dummy plugin stays out of the list.
    #[cfg(feature = "dummy")]
    if has_dummy_devices(cfg) {
        match ogm_plugin_dummy::DummyPlugin::from_init(&init(ogm_plugin_dummy::PLUGIN_ID)) {
            Ok(p) => plugins.push(Arc::new(p)),
            Err(e) => tracing::warn!(plugin = "dummy", "{e}"),
        }
    }
    plugins
}

#[cfg(feature = "dummy")]
fn has_dummy_devices(cfg: &PluginsConfig) -> bool {
    cfg.plugin_config("dummy")
        .and_then(|c| c.get("devices")?.as_u64())
        .is_some_and(|n| n > 0)
}

/// Action providers linked into this build (cargo feature `actions`).
/// `data_dir`: OGM's data directory (a provider keeps files in
/// `<data_dir>/plugin-data/<id>`); `None` disables what needs them.
pub fn builtin_providers(
    cfg: &PluginsConfig,
    desktop: Arc<dyn Desktop>,
    data_dir: Option<&Path>,
) -> Vec<Arc<dyn ActionProvider>> {
    builtin_provider_list(
        cfg,
        desktop,
        &PluginDirs {
            data: data_dir.map(|d| d.join("plugin-data")),
            config: None,
        },
    )
    .into_iter()
    .map(|(_, p)| p)
    .collect()
}

/// The folders that hold a folder for each plugin.
#[derive(Debug, Clone, Default)]
struct PluginDirs {
    /// `<data dir>/plugin-data`
    data: Option<PathBuf>,
    /// `<config dir>/plugins`
    config: Option<PathBuf>,
}

impl PluginDirs {
    /// What a plugin is created with.
    fn init(&self, cfg: &PluginsConfig, id: &str) -> PluginInit {
        let of_plugin = |dir: &Option<PathBuf>| Some(dir.as_ref()?.join(safe_file_name(id)));
        PluginInit {
            data_dir: of_plugin(&self.data),
            config_dir: of_plugin(&self.config),
            config: cfg.plugin_config(id).unwrap_or_default(),
            ..Default::default()
        }
    }
}

/// Linked-in action providers with their manifests.
#[allow(unused)]
fn builtin_provider_list(
    cfg: &PluginsConfig,
    desktop: Arc<dyn Desktop>,
    dirs: &PluginDirs,
) -> Vec<(PluginManifest, Arc<dyn ActionProvider>)> {
    let init = |id: &str| ExtensionInit {
        init: dirs.init(cfg, id),
        desktop: desktop.clone(),
    };
    #[allow(unused_mut)]
    let mut list: Vec<(PluginManifest, Arc<dyn ActionProvider>)> = Vec::new();
    #[cfg(feature = "actions")]
    {
        let m = ogm_plugin_actions::manifest();
        let provider = ogm_plugin_actions::BuiltinActions::new(&init(&m.id));
        list.push((m, Arc::new(provider)));
    }
    list
}

/// Manifests of every plugin linked into this build.
pub fn builtin_manifests() -> Vec<PluginManifest> {
    vec![
        #[cfg(feature = "actions")]
        ogm_plugin_actions::manifest(),
        #[cfg(feature = "dummy")]
        ogm_plugin_dummy::DummyPlugin::default().manifest(),
    ]
}

/// A folder searched for plugin libraries. Not searched recursively; only files with the
/// platform's library extension (`so`, `dll`, `dylib`) count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginFolder {
    pub path: PathBuf,
    /// Only files named `ogm_plugin_*` / `libogm_plugin_*` (the executable's own folder,
    /// which holds other libraries too).
    pub prefixed_only: bool,
}

impl PluginFolder {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            prefixed_only: false,
        }
    }

    /// Plugin library files in this folder, sorted.
    pub fn libraries(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.path) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                p.extension()
                    .is_some_and(|e| e == std::env::consts::DLL_EXTENSION)
                    && (!self.prefixed_only
                        || name.starts_with("ogm_plugin_")
                        || name.starts_with("libogm_plugin_")
                        || has_former_name(p))
                    && p.is_file()
            })
            .collect();
        // The later file wins for the same plugin id: a rebuilt plugin over the old library.
        files.sort_by_cached_key(|file| (!has_former_name(file), file.clone()));
        files
    }
}

/// Whether this is a library built before the rename ([`library`]), by its name.
fn has_former_name(file: &Path) -> bool {
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.starts_with("opm_plugin_") || name.starts_with("libopm_plugin_")
}

/// The folders searched for plugin libraries, in order (for the same plugin id a later
/// folder wins):
///
/// 1. next to the executable: `ogm_plugin_*` / `libogm_plugin_*` files,
/// 2. the system folder: `<exe dir>/plugins`, on Unix also
///    `<exe dir>/../lib/opengearmanager/plugins`,
/// 3. the user folder: `<data dir>/plugins`,
/// 4. `plugins.dirs` from `ogm.toml`, then the `OGM_PLUGIN_PATH` environment variable.
///
/// A process running as root or as the Windows service only searches 1 and 2, which are as
/// protected as the executable itself: anything else may be writable by ordinary users.
pub fn standard_folders(cfg: &PluginsConfig, data_dir: Option<&Path>) -> Vec<PluginFolder> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf));
    let elevated = ogm_platform::privilege::is_elevated();
    if elevated {
        tracing::debug!("elevated: plugin libraries only from the program's folders");
    }
    folders(
        exe_dir.as_deref(),
        data_dir,
        &cfg.dirs,
        ogm_platform::env::var_os("OGM_PLUGIN_PATH"),
        elevated,
    )
}

fn folders(
    exe_dir: Option<&Path>,
    data_dir: Option<&Path>,
    dirs: &[PathBuf],
    env: Option<OsString>,
    elevated: bool,
) -> Vec<PluginFolder> {
    let mut list = Vec::new();
    if let Some(exe) = exe_dir {
        list.push(PluginFolder {
            path: exe.to_path_buf(),
            prefixed_only: true,
        });
        list.push(PluginFolder::new(exe.join("plugins")));
        if cfg!(unix) {
            list.push(PluginFolder::new(
                exe.join("../lib/opengearmanager/plugins"),
            ));
        }
    }
    if !elevated {
        if let Some(data) = data_dir {
            list.push(PluginFolder::new(data.join("plugins")));
        }
        list.extend(dirs.iter().map(PluginFolder::new));
        if let Some(env) = env {
            list.extend(
                std::env::split_paths(&env)
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(PluginFolder::new),
            );
        }
    }
    let mut unique: Vec<PluginFolder> = Vec::new();
    for f in list {
        if !unique.iter().any(|u| u.path == f.path) {
            unique.push(f);
        }
    }
    unique
}

/// Whether a library is in a folder that belongs to the program ([`standard_folders`] 1 and 2):
/// whatever installed OGM put it there.
pub fn in_system_folder(library: &Path) -> bool {
    let exe = std::env::current_exe().ok();
    let own = folders(exe.as_deref().and_then(Path::parent), None, &[], None, true);
    own.iter().any(|f| library.parent() == Some(&f.path))
}

/// The libraries in `folders`, one per plugin id (a later folder wins), with the manifests
/// read. Nothing is started. Files that are not plugins become warnings.
pub fn scan(folders: &[PluginFolder]) -> (Vec<Library>, Vec<String>) {
    let (libraries, _, warnings) = scan_all(folders);
    (libraries, warnings)
}

/// [`scan`], and in the middle the libraries that others with their id came before.
fn scan_all(folders: &[PluginFolder]) -> (Vec<Library>, Vec<Library>, Vec<String>) {
    let mut libraries: Vec<Library> = Vec::new();
    let mut hidden = Vec::new();
    let mut warnings = Vec::new();
    for file in folders.iter().flat_map(PluginFolder::libraries) {
        match Library::open(&file) {
            Ok(lib) => match libraries
                .iter_mut()
                .find(|l| l.manifest().id == lib.manifest().id)
            {
                Some(earlier) => {
                    tracing::info!(plugin = %lib.manifest().id, file = %file.display(), replaces = %earlier.path().display(), "plugin library overrides another");
                    hidden.push(std::mem::replace(earlier, lib));
                }
                None => libraries.push(lib),
            },
            Err(e) => warnings.push(format!("{}: {e}", file.display())),
        }
    }
    (libraries, hidden, warnings)
}

/// Manifests of every plugin available without starting any: libraries in the standard
/// folders and plugins linked in (for `ogm udev-rules` without a daemon).
pub fn available_manifests(cfg: &PluginsConfig, data_dir: Option<&Path>) -> Vec<PluginManifest> {
    let (libraries, warnings) = scan(&standard_folders(cfg, data_dir));
    for w in warnings {
        tracing::warn!("{w}");
    }
    let mut list: Vec<PluginManifest> = libraries.iter().map(|l| l.manifest().clone()).collect();
    for m in builtin_manifests() {
        if !list.iter().any(|l| l.id == m.id) {
            list.push(m);
        }
    }
    list
}

/// Where a host gets its plugins from.
#[derive(Debug, Clone, Default)]
pub struct HostOptions {
    /// OGM's data directory: plugins keep files in `<data_dir>/plugin-data/<id>`, and
    /// `<data_dir>/plugins` is the user's plugin folder.
    pub data_dir: Option<PathBuf>,
    /// OGM's config directory: plugins get `<config_dir>/plugins/<id>` for files the user
    /// may edit (`PluginInit::config_dir`).
    pub config_dir: Option<PathBuf>,
    /// Folders searched for plugin libraries; `None`: [`standard_folders`].
    pub folders: Option<Vec<PluginFolder>>,
}

/// The plugins of a program, started: drivers in the host, extensions and action providers
/// for the core (`ogm_core::Core::with_parts`, see [`Loaded::parts`]).
pub struct Loaded {
    pub host: PluginHost,
    pub extensions: Vec<Arc<dyn Extension>>,
    /// Plugins of kind `actions`.
    pub providers: Vec<Arc<dyn ActionProvider>>,
    /// Every started plugin library, to stop them explicitly (`RemotePlugin::stop`, e.g.
    /// from `Core::on_shutdown`) while others still hold them; dropping them all stops
    /// them too.
    pub libraries: Vec<Arc<RemotePlugin>>,
    /// Libraries that were not used, as another with the same id in a later folder came first.
    pub hidden: Vec<(PluginManifest, PathBuf)>,
    /// Problems with single plugins (one bad plugin does not stop the daemon).
    pub warnings: Vec<String>,
}

impl Loaded {
    /// What the core runs besides the drivers: the extensions and providers, which perform
    /// desktop actions with `desktop` (the one given to [`load`]).
    pub fn parts(&mut self, desktop: Arc<dyn Desktop>) -> CoreParts {
        CoreParts {
            extensions: std::mem::take(&mut self.extensions),
            providers: std::mem::take(&mut self.providers),
            desktop: Some(desktop),
            ..CoreParts::default()
        }
    }
}

/// Load and start the drivers, extensions and action providers of the standard places (or
/// `opts.folders`). `desktop` performs their desktop actions (`host.desktop.perform`); on
/// the Windows service it hands them to the user's agent.
pub async fn load(cfg: &PluginsConfig, opts: &HostOptions, desktop: Arc<dyn Desktop>) -> Loaded {
    load_with(cfg, opts, Some(desktop)).await
}

/// Build a host with the drivers of the standard places; extensions and action providers
/// are not started.
/// Problems become warnings so one bad plugin cannot stop the daemon. `data_dir`: OGM's
/// data directory; the plugins get no config directory ([`HostOptions::config_dir`]).
pub async fn build_host(cfg: &PluginsConfig, data_dir: Option<&Path>) -> (PluginHost, Vec<String>) {
    build_host_with(
        cfg,
        &HostOptions {
            data_dir: data_dir.map(Path::to_path_buf),
            ..Default::default()
        },
    )
    .await
}

/// [`build_host`] with explicit options.
pub async fn build_host_with(cfg: &PluginsConfig, opts: &HostOptions) -> (PluginHost, Vec<String>) {
    let loaded = load_with(cfg, opts, None).await;
    (loaded.host, loaded.warnings)
}

/// What a started plugin is used as.
struct Parts {
    driver: bool,
    extension: bool,
    actions: bool,
}

impl Parts {
    /// The kinds of `m` this host runs: extensions and action providers only when it has a
    /// desktop for them.
    fn of(m: &PluginManifest, desktop: bool) -> Self {
        Self {
            driver: m.is_driver(),
            extension: desktop && m.is_extension(),
            actions: desktop && m.is_action_provider(),
        }
    }

    fn any(&self) -> bool {
        self.driver || self.extension || self.actions
    }
}

/// Started plugins in order of precedence, with what each is used as.
#[derive(Default)]
struct Started {
    drivers: Vec<(Arc<dyn Plugin>, PluginSource)>,
    extensions: Vec<(Arc<dyn Extension>, PluginManifest, PluginSource)>,
    providers: Vec<(Arc<dyn ActionProvider>, PluginManifest, PluginSource)>,
    libraries: Vec<Arc<RemotePlugin>>,
}

impl Started {
    fn has(&self, id: &str) -> bool {
        self.drivers.iter().any(|(p, _)| p.manifest().id == id)
            || self.extensions.iter().any(|(e, _, _)| e.id() == id)
            || self.providers.iter().any(|(p, _, _)| p.id() == id)
    }

    fn add(
        &mut self,
        plugin: RemotePlugin,
        source: PluginSource,
        desktop: Option<&Arc<dyn Desktop>>,
    ) {
        let manifest = plugin.manifest();
        let parts = Parts::of(&manifest, desktop.is_some());
        let plugin = Arc::new(plugin);
        self.libraries.push(plugin.clone());
        if let (true, Some(desktop)) = (parts.extension, desktop) {
            let ext = RemoteExtension::new(plugin.clone(), desktop.clone());
            self.extensions
                .push((Arc::new(ext), manifest.clone(), source.clone()));
        }
        if let (true, Some(desktop)) = (parts.actions, desktop) {
            let provider = RemoteActionProvider::new(plugin.clone(), desktop.clone());
            self.providers
                .push((Arc::new(provider), manifest.clone(), source.clone()));
        }
        if parts.driver {
            self.drivers.push((plugin, source));
        }
    }
}

/// [`load`]; without a desktop, extensions and action providers are not started.
async fn load_with(
    cfg: &PluginsConfig,
    opts: &HostOptions,
    desktop: Option<Arc<dyn Desktop>>,
) -> Loaded {
    let mut host = PluginHost::new();
    let mut warnings = Vec::new();
    let dirs = PluginDirs {
        data: opts.data_dir.as_ref().map(|d| {
            warnings.extend(move_plugin_data(d));
            d.join("plugin-data")
        }),
        config: opts.config_dir.as_ref().map(|d| d.join("plugins")),
    };
    if let Some(dir) = &dirs.data {
        host.set_data_dir(dir);
    }
    let disabled = |id: &str| {
        let off = cfg.disabled.iter().any(|d| d == id);
        if off {
            tracing::info!(plugin = %id, "disabled in config");
        }
        off
    };

    let folders = match &opts.folders {
        Some(f) => f.clone(),
        None => standard_folders(cfg, opts.data_dir.as_deref()),
    };
    let (libraries, hidden, scan_warnings) = scan_all(&folders);
    warnings.extend(scan_warnings);

    warnings.extend(cfg.obsolete_keys());
    let mut started = Started::default();
    // Libraries, unless disabled: only then do they start.
    for lib in libraries {
        let m = lib.manifest();
        let file = lib.path().display();
        if disabled(&m.id) {
            continue;
        }
        if !m.supports_current_platform() {
            tracing::info!(plugin = %m.id, %file, "not for this platform");
            continue;
        }
        if m.api_version != API_VERSION {
            warnings.push(format!(
                "{file}: plugin `{}` uses API version {}, this host {API_VERSION}",
                m.id, m.api_version
            ));
            continue;
        }
        if !Parts::of(m, desktop.is_some()).any() {
            if m.is_extension() || m.is_action_provider() {
                // `build_host`: the program runs no extensions or providers.
                tracing::debug!(plugin = %m.id, %file, "extension / action provider not started");
            } else {
                warnings.push(format!(
                    "{file}: plugin `{}` provides nothing this program runs (kinds {:?})",
                    m.id, m.kinds
                ));
            }
            continue;
        }
        match lib.create(dirs.init(cfg, &m.id)).await {
            Ok(p) => started.add(
                p,
                PluginSource::new(PluginTransport::Library, lib.path()),
                desktop.as_ref(),
            ),
            Err(e) => warnings.push(format!("{file}: plugin `{}` failed to start: {e}", m.id)),
        }
    }

    // Linked-in plugins have the lowest priority.
    for p in builtin(cfg) {
        let id = p.manifest().id;
        if !started.has(&id) && !disabled(&id) {
            started.drivers.push((p, PluginSource::builtin()));
        }
    }
    if let Some(desktop) = &desktop {
        for (m, p) in builtin_provider_list(cfg, desktop.clone(), &dirs) {
            if !started.has(&m.id) && !disabled(&m.id) {
                started.providers.push((p, m, PluginSource::builtin()));
            }
        }
    }

    for (p, source) in started.drivers {
        let id = p.manifest().id;
        if let Err(e) = host.register_from(p, source) {
            warnings.push(format!("plugin {id}: {e}"));
        }
    }
    let mut extensions = Vec::new();
    for (e, m, source) in started.extensions {
        // A plugin that is a driver too is listed already.
        if !host.manifests().any(|x| x.id == m.id) {
            host.list(m, source);
        }
        extensions.push(e);
    }
    let mut providers = Vec::new();
    for (p, m, source) in started.providers {
        if !host.manifests().any(|x| x.id == m.id) {
            host.list(m, source);
        }
        providers.push(p);
    }
    Loaded {
        host,
        extensions,
        providers,
        libraries: started.libraries,
        hidden: (hidden.iter())
            .map(|l| (l.manifest().clone(), l.path().to_path_buf()))
            .collect(),
        warnings,
    }
}

/// Plugin data moved from `<data>/plugins/<id>` to `<data>/plugin-data/<id>`, so the plugins
/// folder holds only libraries. Folders are moved once; existing targets are left alone.
fn move_plugin_data(data_dir: &Path) -> Vec<String> {
    let (old, new) = (data_dir.join("plugins"), data_dir.join("plugin-data"));
    let Ok(entries) = std::fs::read_dir(&old) else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for entry in entries.flatten() {
        let from = entry.path();
        let to = new.join(entry.file_name());
        if !from.is_dir() || to.exists() {
            continue;
        }
        match std::fs::create_dir_all(&new).and_then(|_| std::fs::rename(&from, &to)) {
            Ok(()) => {
                tracing::info!(from = %from.display(), to = %to.display(), "moved plugin data")
            }
            Err(e) => warnings.push(format!(
                "moving plugin data {} to {}: {e}",
                from.display(),
                to.display()
            )),
        }
    }
    warnings
}

/// Helpers for tests in this workspace.
#[doc(hidden)]
pub mod testing {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;

    /// File name of a library crate's cdylib: `libogm_plugin_dummy.so`,
    /// `ogm_plugin_dummy.dll`, ...
    pub fn library_file_name(crate_name: &str) -> String {
        format!(
            "{}{crate_name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )
    }

    /// The dummy plugin library cargo built for the running test (see [`plugin_library`]).
    pub fn dummy_library() -> PathBuf {
        plugin_library("ogm-plugin-dummy")
    }

    /// The library of a first-party plugin crate (`ogm-plugin-dummy`, `ogm-plugin-actions`)
    /// that cargo built for the running test. Crates that use this list the plugin as a
    /// dev-dependency, so cargo builds it (all crate types) before the test. Found near the
    /// test executable: in `target/<profile>/deps` or, with cargo's newer build directory
    /// layout, `target/<profile>/build/<package>/*/out` (the newest that is a loadable
    /// plugin). Built into a target directory of its own if there is none.
    pub fn plugin_library(package: &'static str) -> PathBuf {
        // Tests of one binary run in parallel: one of them looks (or builds), the others wait.
        static FOUND: Mutex<Vec<(&str, PathBuf)>> = Mutex::new(Vec::new());
        let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, p)) = found.iter().find(|(name, _)| *name == package) {
            return p.clone();
        }
        let path = find(package).unwrap_or_else(|| build(package));
        found.push((package, path.clone()));
        path
    }

    fn crate_name(package: &str) -> String {
        package.replace('-', "_")
    }

    /// Libraries in `dir` that cargo made from the crate. For a crate from another repository
    /// (a git dependency) it puts a hash into the name: `libogm_plugin_dummy-0123456789abcdef.so`.
    fn built_in(dir: &Path, crate_name: &str) -> Vec<PathBuf> {
        let plain = library_file_name(crate_name);
        let start = plain.trim_end_matches(std::env::consts::DLL_SUFFIX);
        let ours = |name: &str| {
            let rest = name.strip_prefix(start)?;
            let hash = rest.strip_suffix(std::env::consts::DLL_SUFFIX)?;
            let is_hash = |h: &str| h.bytes().all(|b| b.is_ascii_hexdigit());
            (hash.is_empty() || hash.strip_prefix('-').is_some_and(is_hash)).then_some(())
        };
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        files
            .filter(|file| file.file_name().to_str().and_then(ours).is_some())
            .map(|file| file.path())
            .collect()
    }

    fn find(package: &str) -> Option<PathBuf> {
        let name = crate_name(package);
        let exe = std::env::current_exe().ok()?;
        let mut candidates = Vec::new();
        for dir in exe.ancestors().skip(1).take(5) {
            candidates.extend(built_in(dir, &name));
            candidates.extend(built_in(&dir.join("deps"), &name));
            if let Ok(builds) = std::fs::read_dir(dir.join("build").join(package)) {
                for build in builds.flatten() {
                    candidates.extend(built_in(&build.path().join("out"), &name));
                }
            }
        }
        let modified = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let mut found: Vec<_> = candidates
            .into_iter()
            .filter_map(|p| Some((modified(&p)?, p)))
            .collect();
        found.sort_by_key(|f| std::cmp::Reverse(f.0));
        found
            .into_iter()
            .map(|(_, p)| p)
            .find(|p| crate::Library::open(p).is_ok())
    }

    fn build(package: &str) -> PathBuf {
        let name = library_file_name(&crate_name(package));
        let exe = std::env::current_exe().expect("test executable");
        // Next to the workspace's target directory (the folder holding `debug`/`release`).
        let target = exe
            .ancestors()
            .find(|d| d.join("debug").is_dir() || d.join("release").is_dir())
            .unwrap_or(exe.parent().expect("test folder"))
            .join("ogm-test-plugins");
        let release = exe.ancestors().any(|d| d.ends_with("release"));
        let mut cmd = Command::new(env!("CARGO"));
        cmd.args(["build", "-p", package, "--lib", "--target-dir"])
            .arg(&target);
        if release {
            cmd.arg("--release");
        }
        let status = cmd.status().expect("run cargo");
        assert!(status.success(), "building the {package} library failed");
        let file = target
            .join(if release { "release" } else { "debug" })
            .join(&name);
        assert!(file.is_file(), "{} missing", file.display());
        file
    }

    /// A copy of the dummy library in `dir`, named after `tag` (see [`plugin_library_copy`]).
    pub fn dummy_library_copy(dir: &Path, tag: &str) -> PathBuf {
        plugin_library_copy("ogm-plugin-dummy", dir, tag)
    }

    /// A copy of a plugin library in `dir`, named after `tag`. A file of its own is a
    /// library of its own, so hosts in the same test process each get an instance.
    pub fn plugin_library_copy(package: &'static str, dir: &Path, tag: &str) -> PathBuf {
        std::fs::create_dir_all(dir).expect("create plugin folder");
        let file = dir.join(library_file_name(&format!("{}_{tag}", crate_name(package))));
        std::fs::copy(plugin_library(package), &file).expect("copy the plugin library");
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_follows_features_and_config() {
        let ids = |cfg: &PluginsConfig| -> Vec<String> {
            builtin(cfg).iter().map(|p| p.manifest().id).collect()
        };
        let default = ids(&PluginsConfig::default());
        assert!(!default.contains(&"dummy".to_string()), "dummy is opt-in");
        let with_dummy = ids(&PluginsConfig {
            dummy_devices: 1,
            ..Default::default()
        });
        assert_eq!(
            with_dummy.contains(&"dummy".to_string()),
            cfg!(feature = "dummy")
        );
        // Every built-in plugin is also listed for udev rules.
        let manifests: Vec<String> = builtin_manifests().into_iter().map(|m| m.id).collect();
        for id in with_dummy {
            assert!(manifests.contains(&id));
        }
    }

    #[test]
    fn folder_order() {
        let exe = Path::new("/opt/ogm/bin");
        let data = Path::new("/home/u/.local/share/ogm");
        let dirs = [PathBuf::from("/extra")];
        let env = std::env::join_paths(["/env1", "/env2"]).unwrap();
        let paths = |elevated| -> Vec<(PathBuf, bool)> {
            folders(Some(exe), Some(data), &dirs, Some(env.clone()), elevated)
                .into_iter()
                .map(|f| (f.path, f.prefixed_only))
                .collect()
        };
        let mut expected = vec![(exe.to_path_buf(), true), (exe.join("plugins"), false)];
        if cfg!(unix) {
            expected.push((exe.join("../lib/opengearmanager/plugins"), false));
        }
        let system = expected.clone();
        expected.extend([
            (data.join("plugins"), false),
            (PathBuf::from("/extra"), false),
            (PathBuf::from("/env1"), false),
            (PathBuf::from("/env2"), false),
        ]);
        assert_eq!(paths(false), expected);
        // Root / the Windows service: nothing a user could write to.
        assert_eq!(paths(true), system);
    }

    #[test]
    fn library_files() {
        let dir = std::env::temp_dir().join(format!("ogm-plugin-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub.dir")).unwrap();
        let ext = std::env::consts::DLL_EXTENSION;
        for name in [
            format!("libogm_plugin_a.{ext}"),
            format!("ogm_plugin_b.{ext}"),
            format!("other.{ext}"),
            // From before the rename: before the others, so a rebuilt plugin wins.
            format!("libopm_plugin_a.{ext}"),
            "ogm_plugin_c.txt".to_string(),
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let names = |f: PluginFolder| -> Vec<String> {
            f.libraries()
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            names(PluginFolder::new(&dir)),
            vec![
                format!("libopm_plugin_a.{ext}"),
                format!("libogm_plugin_a.{ext}"),
                format!("ogm_plugin_b.{ext}"),
                format!("other.{ext}")
            ]
        );
        let next_to_exe = PluginFolder {
            path: dir.clone(),
            prefixed_only: true,
        };
        assert_eq!(
            names(next_to_exe),
            vec![
                format!("libopm_plugin_a.{ext}"),
                format!("libogm_plugin_a.{ext}"),
                format!("ogm_plugin_b.{ext}")
            ]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn plugin_data_moves_once() {
        let dir = std::env::temp_dir().join(format!("ogm-plugin-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins/nvidia")).unwrap();
        std::fs::write(dir.join("plugins/nvidia/tuning.json"), b"{}").unwrap();
        std::fs::create_dir_all(dir.join("plugins/kept")).unwrap();
        std::fs::create_dir_all(dir.join("plugin-data/kept")).unwrap();
        std::fs::write(dir.join("plugins/libogm_plugin_x.so"), b"").unwrap();
        assert!(move_plugin_data(&dir).is_empty());
        assert!(dir.join("plugin-data/nvidia/tuning.json").is_file());
        assert!(!dir.join("plugins/nvidia").exists());
        // An existing target is left alone; library files stay.
        assert!(dir.join("plugins/kept").is_dir());
        assert!(dir.join("plugins/libogm_plugin_x.so").is_file());
        assert!(move_plugin_data(&dir).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
