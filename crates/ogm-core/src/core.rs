// SPDX-License-Identifier: MIT
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ogm_actions::{ControlEvent, Router, RouterHost};
use ogm_platform::Paths;
use ogm_plugin_api::schema::Persist;
use ogm_plugin_api::{
    ApplyReport, DeviceDescriptor, DeviceId, DeviceInfo, Event, Management, Platform, Value, Values,
};
use ogm_plugin_host::{HostError, HostedDevice, PluginHost};
use ogm_protocol::actions::{
    ActionProvider, ActionsDocument, AutolinkProposal, AutolinkRequest, ProviderTypes,
};
use ogm_protocol::api::{Api, ApiResult, DeviceSummary, PluginInfo, Status};
use ogm_protocol::desktop::{Desktop, DesktopAction};
use ogm_protocol::plugin::plugin_error_to_rpc;
use ogm_protocol::rpc::RpcError;
use serde_json::json;
use tokio::sync::{Mutex, broadcast, mpsc};

use crate::config::{
    ConfigStore, DevicesConfig, MainConfig, actions_path, load_actions, save_actions,
    save_devices_config, stored_actions,
};
use crate::extension::{Extension, GroupsChanged};
use crate::service::Service;

pub struct CoreOptions {
    pub paths: Paths,
    /// Reported in [`Status::mode`]: `daemon` or `direct`.
    pub mode: String,
}

/// What a core runs besides drivers: extensions, action providers, and the desktop the
/// providers perform desktop actions with (`None`: they cannot).
#[derive(Default)]
pub struct CoreParts {
    pub extensions: Vec<Arc<dyn Extension>>,
    pub providers: Vec<Arc<dyn ActionProvider>>,
    pub desktop: Option<Arc<dyn Desktop>>,
    /// Parts of the program that clients call like extensions.
    pub services: Vec<Arc<dyn Service>>,
}

/// Maps router errors to client API errors.
pub fn router_error_to_rpc(e: ogm_actions::Error) -> RpcError {
    match e {
        ogm_actions::Error::Validation(errors) => {
            let data = errors
                .iter()
                .map(|e| json!({"path": e.path, "reason": e.reason}))
                .collect();
            RpcError::new(
                RpcError::VALIDATION,
                ogm_actions::Error::Validation(errors).to_string(),
            )
            .with_data(Value::Array(data))
        }
        ogm_actions::Error::NotFound(m) | ogm_actions::Error::Invalid(m) => {
            RpcError::invalid_params(m)
        }
        e @ ogm_actions::Error::Save(_) => RpcError::new(RpcError::CONFIG, e.to_string()),
        e @ ogm_actions::Error::Stopped => RpcError::new(RpcError::UNSUPPORTED, e.to_string()),
    }
}

/// Maps host errors to client API errors.
pub fn host_error_to_rpc(e: HostError) -> RpcError {
    match e {
        HostError::UnknownDevice(id) => {
            RpcError::new(RpcError::UNKNOWN_DEVICE, format!("unknown device `{id}`"))
        }
        HostError::UnknownAction(a) => {
            RpcError::new(RpcError::UNKNOWN_ACTION, format!("unknown action `{a}`"))
        }
        HostError::Validation(errors) => {
            let data = errors
                .iter()
                .map(|e| json!({"path": e.path, "reason": e.reason}))
                .collect();
            RpcError::new(
                RpcError::VALIDATION,
                HostError::Validation(errors).to_string(),
            )
            .with_data(Value::Array(data))
        }
        HostError::Plugin(p) => plugin_error_to_rpc(p),
        other => RpcError::internal(other.to_string()),
    }
}

pub struct Core {
    host: PluginHost,
    store: ConfigStore,
    opts: CoreOptions,
    started: Instant,
    /// Per device: its config file as last read or written, and which apply each key's
    /// value came from. Locked only briefly (never across a call into a plugin); config
    /// files are read and written under it.
    persisted: std::sync::Mutex<HashMap<DeviceId, Persisted>>,
    /// Numbers applies in the order they return.
    stamps: AtomicU64,
    /// Changes to one device from clients, reloads and opening run one at a time. Changes an
    /// extension makes through its API do not wait here: the operation in progress may be
    /// waiting for that extension.
    operations: std::sync::Mutex<HashMap<DeviceId, Arc<Mutex<()>>>>,
    errors: std::sync::Mutex<HashMap<DeviceId, String>>,
    services: Vec<Arc<dyn Service>>,
    extensions: Vec<Arc<dyn Extension>>,
    /// The API the extensions got in `start`.
    extension_api: OnceLock<Arc<dyn Api>>,
    /// Full descriptors of open devices, so extensions are not asked for their groups each
    /// time one is needed. Valid for the driver descriptor's revision and `groups_epoch`.
    descriptors: std::sync::Mutex<HashMap<DeviceId, Cached>>,
    /// Changes whenever an extension says its groups changed.
    groups_epoch: AtomicU64,
    /// Where the core runs (from `start`), for work started outside it.
    runtime: OnceLock<tokio::runtime::Handle>,
    /// Set by [`Core::shutdown`]: devices are not opened any more.
    stopping: AtomicBool,
    /// Stops the plugins on shutdown (destroys library instances): blocking, each on a
    /// thread of its own.
    plugin_stops: std::sync::Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    /// Which devices OGM manages (`[devices]` in `ogm.toml`).
    managed: std::sync::Mutex<Managed>,
    /// Routes device controls to action providers (`actions.toml`).
    router: Router,
    actions: Arc<ActionsFile>,
    /// What the action providers perform desktop actions with.
    desktop: Arc<dyn Desktop>,
    /// Warnings of the construction, returned by `start`.
    early_warnings: std::sync::Mutex<Vec<String>>,
    /// This core, for tasks started from `&self` methods.
    me: Weak<Core>,
}

/// `actions.toml`, and the router's way to devices and clients.
struct ActionsFile {
    core: Weak<Core>,
    path: std::path::PathBuf,
    /// Why the file may not be written: it exists but could not be read, and writing would
    /// lose it. Cleared when it reads again.
    blocked: std::sync::Mutex<Option<String>>,
}

impl ActionsFile {
    fn blocked(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.blocked.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl RouterHost for ActionsFile {
    async fn invoke(&self, device: &DeviceId, action: &str, args: Value) -> Result<(), String> {
        let core = self.core.upgrade().ok_or("the core is gone")?;
        let dev = core
            .host
            .get_open(device)
            .await
            .ok_or_else(|| format!("`{device}` is not open"))?;
        dev.invoke(action, args)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn save(&self, document: &ActionsDocument) -> Result<(), String> {
        if let Some(why) = &*self.blocked() {
            return Err(format!(
                "{} could not be read ({why}); fix or remove it first",
                self.path.display()
            ));
        }
        save_actions(&self.path, document).map_err(|e| e.to_string())
    }

    fn changed(&self) {
        if let Some(core) = self.core.upgrade() {
            core.host.emit(Event::ActionsChanged);
        }
    }
}

/// For providers of a core without a desktop.
struct NoDesktop;

#[async_trait]
impl Desktop for NoDesktop {
    async fn perform(&self, _: DesktopAction) -> Result<(), String> {
        Err("desktop actions are not available here".into())
    }
}

/// A device's config file as the core knows it.
#[derive(Debug, Default)]
struct Persisted {
    /// Values last loaded from (or written to) the file. Reload applies only the
    /// difference, so the core's own writes do not re-apply anything.
    file: Values,
    /// For each key, the stamp of the latest apply that returned: only that apply's value
    /// may be saved, so a change that finished earlier never overwrites a later one.
    applied: HashMap<String, u64>,
}

/// A device's descriptor with the extensions' groups.
struct Described {
    descriptor: DeviceDescriptor,
    owners: Owners,
}

/// A [`Described`] and what it was built from.
struct Cached {
    /// [`HostedDevice::revision`] of the driver descriptor.
    revision: u64,
    /// [`Core::groups_epoch`] when the groups were asked for.
    epoch: u64,
    described: Arc<Described>,
}

/// Which apply (stamp) each applied key of one operation came from.
type Stamps = HashMap<String, u64>;

/// Who asks for a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// A client, a reload or the core itself: one operation per device at a time.
    Core,
    /// An extension through its API: may come from within an operation that waits for the
    /// extension, so it does not wait for operations in progress.
    Extension,
}

/// `[devices]` in memory. `paused` is a subset of `managed`.
#[derive(Debug, Default, Clone, PartialEq)]
struct Managed {
    managed: BTreeSet<DeviceId>,
    paused: BTreeSet<DeviceId>,
    /// The config has no `[devices]` table yet (written before device management).
    legacy: bool,
}

impl Managed {
    fn load(paths: &Paths) -> Self {
        match MainConfig::load(&paths.main_config()) {
            Ok(MainConfig {
                devices: Some(d), ..
            }) => Self::from_config(&d),
            Ok(_) => Self {
                legacy: true,
                ..Default::default()
            },
            Err(e) => {
                tracing::warn!("{e}; no devices are managed");
                Self::default()
            }
        }
    }

    fn from_config(c: &DevicesConfig) -> Self {
        let ids = |l: &[String]| l.iter().map(|s| DeviceId::from_raw(s.as_str())).collect();
        let paused: BTreeSet<DeviceId> = ids(&c.paused);
        let mut managed: BTreeSet<DeviceId> = ids(&c.managed);
        managed.extend(paused.iter().cloned());
        Self {
            managed,
            paused,
            legacy: false,
        }
    }

    fn to_config(&self) -> DevicesConfig {
        let strs = |s: &BTreeSet<DeviceId>| s.iter().map(|i| i.as_str().to_owned()).collect();
        DevicesConfig {
            managed: strs(&self.managed),
            paused: strs(&self.paused),
        }
    }

    fn state(&self, id: &DeviceId) -> Management {
        if self.paused.contains(id) {
            Management::Paused
        } else if self.managed.contains(id) {
            Management::Managed
        } else {
            Management::Unmanaged
        }
    }

    fn set(&mut self, id: &DeviceId, m: Management) {
        match m {
            Management::Unmanaged => {
                self.managed.remove(id);
                self.paused.remove(id);
            }
            Management::Managed => {
                self.managed.insert(id.clone());
                self.paused.remove(id);
            }
            Management::Paused => {
                self.managed.insert(id.clone());
                self.paused.insert(id.clone());
            }
        }
    }
}

/// Which extension owns which top-level group of a device.
type Owners = Vec<(String, usize)>;

impl Core {
    pub fn new(host: PluginHost, opts: CoreOptions) -> Arc<Core> {
        Self::with_extensions(host, opts, Vec::new())
    }

    pub fn with_extensions(
        host: PluginHost,
        opts: CoreOptions,
        extensions: Vec<Arc<dyn Extension>>,
    ) -> Arc<Core> {
        Self::with_parts(
            host,
            opts,
            CoreParts {
                extensions,
                ..CoreParts::default()
            },
        )
    }

    /// A core with extensions and action providers. The actions document is read from
    /// `<config dir>/actions.toml`; providers start in [`Core::start`], before devices open.
    pub fn with_parts(host: PluginHost, opts: CoreOptions, parts: CoreParts) -> Arc<Core> {
        let CoreParts {
            extensions,
            providers,
            desktop,
            services,
        } = parts;
        let mut early_warnings = Vec::new();
        let path = actions_path(&opts.paths.config_dir);
        let (document, blocked) = match load_actions(&path) {
            Ok(doc) => (doc.unwrap_or_default(), None),
            Err(e) => {
                early_warnings.push(format!("{e}; actions are off until it is fixed"));
                (ActionsDocument::default(), Some(e.to_string()))
            }
        };
        let providers: Vec<(Arc<dyn ActionProvider>, String)> = providers
            .into_iter()
            .map(|p| {
                let name = host
                    .manifests()
                    .find(|m| m.id == p.id())
                    .map_or_else(|| p.id().to_owned(), |m| m.name.clone());
                (p, name)
            })
            .collect();
        Arc::new_cyclic(|me| {
            let actions = Arc::new(ActionsFile {
                core: me.clone(),
                path,
                blocked: std::sync::Mutex::new(blocked),
            });
            Core {
                me: me.clone(),
                router: Router::new(actions.clone(), document, providers),
                actions,
                desktop: desktop.unwrap_or_else(|| Arc::new(NoDesktop)),
                early_warnings: std::sync::Mutex::new(early_warnings),
                managed: std::sync::Mutex::new(Managed::load(&opts.paths)),
                store: ConfigStore::new(opts.paths.devices_dir()),
                host,
                opts,
                started: Instant::now(),
                persisted: std::sync::Mutex::new(HashMap::new()),
                stamps: AtomicU64::new(1),
                operations: std::sync::Mutex::new(HashMap::new()),
                errors: std::sync::Mutex::new(HashMap::new()),
                extensions,
                services,
                extension_api: OnceLock::new(),
                descriptors: std::sync::Mutex::new(HashMap::new()),
                groups_epoch: AtomicU64::new(0),
                runtime: OnceLock::new(),
                stopping: AtomicBool::new(false),
                plugin_stops: std::sync::Mutex::new(Vec::new()),
            }
        })
    }

    fn service(&self, name: &str) -> Option<&Arc<dyn Service>> {
        self.services.iter().find(|s| s.name() == name)
    }

    /// The actions router.
    pub fn router(&self) -> &Router {
        &self.router
    }

    /// Driver descriptor plus extension groups, and who owns those groups. Built once per
    /// driver descriptor (see [`Core::described`]).
    async fn describe_full(&self, dev: &HostedDevice) -> Arc<Described> {
        let id = &dev.info().id;
        if self.extensions.is_empty() {
            let (descriptor, _) = dev.descriptor_with_revision().await;
            return Arc::new(Described {
                descriptor,
                owners: Owners::new(),
            });
        }
        // Read before the extensions are asked: groups that change meanwhile make this
        // result stale at once.
        let epoch = self.groups_epoch.load(Ordering::SeqCst);
        let revision = dev.revision().await;
        if let Some(cached) = self.described().get(id)
            && cached.revision == revision
            && cached.epoch == epoch
        {
            return cached.described.clone();
        }
        let (driver, revision) = dev.descriptor_with_revision().await;
        let mut full = driver.clone();
        let mut owners = Owners::new();
        for (i, ext) in self.extensions.iter().enumerate() {
            for g in ext.groups(dev.info(), &driver).await {
                if full.groups.iter().any(|x| x.key == g.key) {
                    tracing::warn!(device = %id, extension = ext.id(), group = %g.key, "group key taken; skipped");
                    continue;
                }
                owners.push((g.key.clone(), i));
                full.groups.push(g);
            }
        }
        let described = Arc::new(Described {
            descriptor: full,
            owners,
        });
        self.described().insert(
            id.clone(),
            Cached {
                revision,
                epoch,
                described: described.clone(),
            },
        );
        described
    }

    fn described(&self) -> std::sync::MutexGuard<'_, HashMap<DeviceId, Cached>> {
        self.descriptors.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An extension's groups changed (for `devices`, or all): build descriptors again, and
    /// tell clients.
    fn groups_changed(self: &Arc<Self>, devices: Option<Vec<DeviceId>>) {
        self.groups_epoch.fetch_add(1, Ordering::SeqCst);
        let core = Arc::downgrade(self);
        let Some(runtime) = self.runtime.get() else {
            return;
        };
        runtime.spawn(async move {
            let Some(core) = core.upgrade() else { return };
            let open = core.host.opened().await;
            for device in open {
                if devices.as_ref().is_none_or(|d| d.contains(&device)) {
                    core.host.emit(Event::DescriptorChanged { device });
                }
            }
        });
    }

    fn owner(owners: &Owners, path: &str) -> Option<usize> {
        let top = path.split('.').next().unwrap_or(path);
        owners.iter().find(|(g, _)| g == top).map(|(_, i)| *i)
    }

    /// Apply values, routing extension paths to their extension. Also returns which apply
    /// each applied key came from (see [`Persisted::applied`]).
    async fn apply_full(
        &self,
        dev: &HostedDevice,
        values: &Values,
    ) -> ApiResult<(ApplyReport, Stamps)> {
        let described = self.describe_full(dev).await;
        let (full, owners) = (&described.descriptor, &described.owners);
        let mut driver = Values::new();
        let mut per_ext: BTreeMap<usize, Values> = BTreeMap::new();
        for (k, v) in values {
            match Self::owner(owners, k) {
                Some(i) => {
                    per_ext.entry(i).or_default().insert(k.clone(), v.clone());
                }
                None => {
                    driver.insert(k.clone(), v.clone());
                }
            }
        }
        for vals in per_ext.values() {
            full.validate_values(vals)
                .map_err(|e| host_error_to_rpc(HostError::Validation(e)))?;
        }
        let id = &dev.info().id;
        let mut stamps = Stamps::new();
        let mut report = if driver.is_empty() {
            ApplyReport::default()
        } else {
            let r = dev.apply(&driver).await.map_err(host_error_to_rpc)?;
            self.applied(id, &r.applied, &mut stamps);
            r
        };

        for (i, vals) in per_ext {
            let r = self.extensions[i].apply(dev.info(), full, &vals).await;
            self.applied(id, &r.applied, &mut stamps);
            report.applied.extend(r.applied);
            report.failed.extend(r.failed);
            report.needs_reconnect |= r.needs_reconnect;
            if r.confirm.is_some() {
                report.confirm = r.confirm;
            }
        }
        Ok((report, stamps))
    }

    /// `keys` of `id` were just applied: they get the next stamp.
    fn applied(&self, id: &DeviceId, keys: &[String], stamps: &mut Stamps) {
        if keys.is_empty() {
            return;
        }
        let stamp = self.stamps.fetch_add(1, Ordering::SeqCst);
        let mut persisted = self.persisted();
        let entry = persisted.entry(id.clone()).or_default();
        for k in keys {
            entry.applied.insert(k.clone(), stamp);
            stamps.insert(k.clone(), stamp);
        }
    }

    fn persisted(&self) -> std::sync::MutexGuard<'_, HashMap<DeviceId, Persisted>> {
        self.persisted.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Write `values` (applied with `stamps`) to the device's config file, each only if its
    /// apply is still the latest of that key: a change that finished later was saved by
    /// its own operation (or will be). With `only_differing`, only keys the file holds with
    /// another value are written (a reload: the file is what it applied, unless a change
    /// was saved in between).
    fn persist(
        &self,
        id: &DeviceId,
        descriptor: &DeviceDescriptor,
        values: &Values,
        stamps: &Stamps,
        only_differing: bool,
    ) -> std::io::Result<()> {
        let mut persisted = self.persisted();
        let entry = persisted.entry(id.clone()).or_default();
        let write: Values = values
            .iter()
            .filter(|(k, v)| {
                stamps
                    .get(*k)
                    .is_some_and(|s| entry.applied.get(*k) == Some(s))
                    && (!only_differing || entry.file.get(*k).is_some_and(|old| old != *v))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if write.is_empty() {
            return Ok(());
        }
        self.store.save_device(id, descriptor, &write)?;
        for (k, v) in write {
            if descriptor
                .setting(&k)
                .is_some_and(|s| s.persist != Persist::None)
            {
                entry.file.insert(k, v);
            }
        }
        Ok(())
    }

    /// Wait for the operation in progress on `id`, if `origin` has to (see
    /// [`Core::operations`]). Held until the returned guard is dropped.
    async fn operation(
        &self,
        id: &DeviceId,
        origin: Origin,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        if origin == Origin::Extension {
            return None;
        }
        let lock = self
            .operations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.clone())
            .or_default()
            .clone();
        Some(lock.lock_owned().await)
    }

    async fn notify_closed(&self, id: &DeviceId) {
        self.described().remove(id);
        self.router.device_closed(id);
        for ext in &self.extensions {
            ext.closed(id).await;
        }
    }

    pub fn host(&self) -> &PluginHost {
        &self.host
    }

    /// `stop` stops a plugin on [`Core::shutdown`], after devices are closed and
    /// extensions stopped (for a plugin library: destroys its instance). It may block; it
    /// runs on a thread of its own, at the same time as the others.
    pub fn on_shutdown(&self, stop: impl FnOnce() + Send + 'static) {
        self.plugin_stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Box::new(stop));
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Stop for good, within `timeout` whatever plugins do: stop the actions router (its
    /// providers detach and stop), close every device (telling extensions), stop the
    /// extensions, then stop the plugins ([`Core::on_shutdown`]). The router, devices and
    /// extensions get half of `timeout`, plugins the rest; what is not done by
    /// then is left to the end of the process (and reported in the returned warnings).
    /// Clients still holding the core get errors afterwards; it opens no device again.
    /// Only the first call does anything.
    pub async fn shutdown(self: &Arc<Self>, timeout: Duration) -> Vec<String> {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return Vec::new();
        }
        let start = tokio::time::Instant::now();
        let (half, end) = (start + timeout / 2, start + timeout);
        let mut warnings = Vec::new();

        // Actions first, while devices are open: instances detached, screens and lights
        // cleared, providers stopped.
        if tokio::time::timeout_at(half, self.router.stop())
            .await
            .is_err()
        {
            warnings.push("action providers did not stop in time".into());
        }

        // Devices, all at once: one that hangs does not keep the others open.
        let mut closing = tokio::task::JoinSet::new();
        let opened = tokio::time::timeout_at(half, self.host.opened())
            .await
            .unwrap_or_default();
        for id in opened {
            let core = self.clone();
            closing.spawn(async move {
                let closed = core.host.close(&id).await;
                core.notify_closed(&id).await;
                (id, closed)
            });
        }
        let done = tokio::time::timeout_at(half, async {
            while let Some(r) = closing.join_next().await {
                if let Ok((id, Err(e))) = r {
                    tracing::warn!(device = %id, "closing failed: {e}");
                }
            }
        });
        if done.await.is_err() {
            warnings.push(format!("{} device(s) did not close in time", closing.len()));
            closing.abort_all();
        }

        for ext in &self.extensions {
            if tokio::time::timeout_at(half, ext.stop()).await.is_err() {
                warnings.push(format!("extension `{}` did not stop in time", ext.id()));
            }
        }

        // Plugins (library instances), each on a thread: stopping blocks.
        let stops =
            std::mem::take(&mut *self.plugin_stops.lock().unwrap_or_else(|e| e.into_inner()));
        let count = stops.len();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        for stop in stops {
            let tx = tx.clone();
            let spawned = std::thread::Builder::new()
                .name("ogm-stop".into())
                .spawn(move || {
                    stop();
                    let _ = tx.send(());
                });
            if spawned.is_err() {
                warnings.push("cannot start a thread to stop a plugin".into());
            }
        }
        drop(tx);
        let mut stopped = 0;
        let all = tokio::time::timeout_at(end, async {
            while rx.recv().await.is_some() {
                stopped += 1;
            }
        });
        if all.await.is_err() {
            warnings.push(format!(
                "{} of {count} plugin(s) did not stop in time",
                count - stopped
            ));
        }
        for w in &warnings {
            tracing::warn!("shutdown: {w}");
        }
        warnings
    }

    pub fn store(&self) -> &ConfigStore {
        &self.store
    }

    fn managed(&self) -> std::sync::MutexGuard<'_, Managed> {
        self.managed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether OGM manages `id`.
    pub fn management(&self, id: &DeviceId) -> Management {
        self.managed().state(id)
    }

    fn save_managed(&self, m: &Managed) -> std::io::Result<()> {
        save_devices_config(&self.opts.paths.main_config(), &m.to_config())
    }

    /// Open (and apply stored settings) or close a device to match its management state.
    async fn enforce(&self, id: &DeviceId) {
        let want_open = self.management(id) == Management::Managed;
        let is_open = self.host.get_open(id).await.is_some();
        if want_open && !is_open {
            let info = self.host.devices().await.into_iter().find(|i| &i.id == id);
            if let Some(info) = info {
                self.open_and_apply(&info).await;
            }
        } else if !want_open && is_open {
            let _ = self.host.close(id).await;
            self.notify_closed(id).await;
            self.persisted().remove(id);
            self.set_error(id, None);
        }
    }

    /// Re-read `[devices]` (edited by hand) and open or close what changed.
    async fn reload_managed(&self) {
        let new = Managed::load(&self.opts.paths);
        if new.legacy {
            return;
        }
        let changed: Vec<DeviceId> = {
            let mut cur = self.managed();
            if *cur == new {
                return;
            }
            let ids: BTreeSet<DeviceId> = cur
                .managed
                .iter()
                .chain(new.managed.iter())
                .cloned()
                .collect();
            let changed = ids
                .into_iter()
                .filter(|id| cur.state(id) != new.state(id))
                .collect();
            *cur = new;
            changed
        };
        for id in changed {
            tracing::info!(device = %id, management = ?self.management(&id), "management changed in config");
            self.enforce(&id).await;
            self.host.emit(Event::ManagementChanged {
                management: self.management(&id),
                device: id,
            });
        }
    }

    fn set_error(&self, id: &DeviceId, error: Option<String>) {
        let mut errors = self.errors.lock().unwrap_or_else(|e| e.into_inner());
        match error {
            Some(e) => errors.insert(id.clone(), e),
            None => errors.remove(id),
        };
    }

    /// Discover devices, open them and apply their stored settings. Returns warnings.
    pub async fn start(self: &Arc<Self>) -> Vec<String> {
        let _ = self.runtime.set(tokio::runtime::Handle::current());
        self.spawn_event_loop();
        let mut warnings = std::mem::take(
            &mut *self
                .early_warnings
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        if !self.extensions.is_empty() {
            for ext in &self.extensions {
                let core = Arc::downgrade(self);
                ext.watch_groups(GroupsChanged::new(move |devices| {
                    if let Some(core) = core.upgrade() {
                        core.groups_changed(devices);
                    }
                }));
            }
            let weak = Arc::downgrade(self.provider_api());
            for ext in &self.extensions {
                ext.start(weak.clone()).await;
            }
        }
        // Providers know their types before devices open, so the first attachments are
        // complete.
        let api = Arc::downgrade(self.provider_api());
        warnings.extend(self.router.start(api, self.desktop.clone()).await);
        let devices = self.host.discover().await;
        self.migrate(&devices);
        for info in devices {
            if self.management(&info.id) == Management::Managed {
                warnings.extend(self.open_and_apply(&info).await);
            }
        }
        warnings
    }

    /// The API extensions and action providers get (see [`ExtensionApi`]).
    fn provider_api(&self) -> &Arc<dyn Api> {
        self.extension_api.get_or_init(|| {
            Arc::new(ExtensionApi {
                core: self.me.clone(),
            })
        })
    }

    /// Tell the router a device is open, with the controls of its descriptor.
    async fn notify_opened(&self, dev: &HostedDevice) {
        let controls = dev.descriptor().await.controls;
        self.router.device_opened(dev.info().id.clone(), controls);
    }

    /// First start with device management: devices that already have a config file were
    /// configured before, so they stay managed. Writes `[devices]` once.
    fn migrate(&self, found: &[DeviceInfo]) {
        let mut m = self.managed();
        if !m.legacy {
            return;
        }
        m.legacy = false;
        for info in found {
            if self.store.device_path(&info.id).exists() {
                tracing::info!(device = %info.id, "has a config file; now managed");
                m.managed.insert(info.id.clone());
            }
        }
        if let Err(e) = self.save_managed(&m) {
            tracing::warn!("writing [devices] to the main config: {e}");
        }
    }

    /// Open a device and apply stored settings that the host must re-apply
    /// (`persist = host`, or `none` if present in the file). Device-persisted settings are
    /// stored on the device and not re-written on every connect.
    async fn open_and_apply(&self, info: &DeviceInfo) -> Vec<String> {
        let id = &info.id;
        if self.is_stopping() {
            return Vec::new();
        }
        let dev = match self.host.open(id).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(device = %id, "open failed: {e}");
                self.set_error(id, Some(e.to_string()));
                return vec![format!("{id}: open failed: {e}")];
            }
        };
        self.set_error(id, None);
        let operation = self.operation(id, Origin::Core).await;
        let described = self.describe_full(&dev).await;
        let descriptor = &described.descriptor;
        let (values, mut warnings) = self.store.load_device(id, descriptor);
        let initial: Values = values
            .iter()
            .filter(|(k, _)| {
                descriptor
                    .setting(k)
                    .is_some_and(|s| s.persist != Persist::Device)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if !initial.is_empty() {
            match self.apply_full(&dev, &initial).await {
                Ok((report, _)) => warnings.extend(report_warnings(id, &report)),
                Err(e) => warnings.push(format!(
                    "{id}: applying stored settings failed: {}",
                    e.message
                )),
            }
        }
        self.persisted().entry(id.clone()).or_default().file = values;
        drop(operation);
        for ext in &self.extensions {
            ext.opened(dev.info(), descriptor).await;
        }
        self.notify_opened(&dev).await;
        for w in &warnings {
            tracing::warn!("{w}");
        }
        warnings
    }

    /// React to events from plugins. They come through the plugin host's event hook, which
    /// never drops one (unlike its broadcast, whose receivers lose events when they lag):
    ///
    /// - `control` input goes straight into the actions router's input queue, stamped as it
    ///   arrives, so it is never queued behind slow work (opening a device) and nothing is
    ///   lost (docs/ACTIONS.md §4.4).
    /// - Device added / removed, settings changed by a device and descriptor changes are
    ///   handled one after the other on a task of their own. Unbounded queue: these events
    ///   are rare (hotplug, a setting changed on the device).
    ///
    /// Everything else (state, echoes) is only for clients and not queued here.
    fn spawn_event_loop(self: &Arc<Self>) {
        let (slow_tx, mut slow_rx) = mpsc::unbounded_channel::<Event>();
        let input = self.router.input_sender();
        let hooked = {
            let slow_tx = slow_tx.clone();
            self.host
                .set_event_hook(move |e| route_event(&input, &slow_tx, e))
        };
        let core = Arc::downgrade(self);
        if !hooked {
            // Another consumer has the hook (not the case in OGM's programs): the broadcast,
            // which can lose events. Held controls are released when it does.
            tracing::warn!("the plugin host's event hook is taken; core events may be lost");
            let mut rx = self.host.subscribe();
            let input = self.router.input_sender();
            let core = core.clone();
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(e) => route_event(&input, &slow_tx, &e),
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!("core lagged {n} events; releasing held controls");
                            match core.upgrade() {
                                Some(core) => core.router.release_input(None),
                                None => break,
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        tokio::spawn(async move {
            while let Some(event) = slow_rx.recv().await {
                let Some(core) = core.upgrade().filter(|c| !c.is_stopping()) else {
                    break;
                };
                match event {
                    Event::DeviceAdded { info } => {
                        tracing::info!(device = %info.id, "device added");
                        // Refresh the known list so the host can open it.
                        core.host.discover().await;
                        if core.management(&info.id) == Management::Managed {
                            core.open_and_apply(&info).await;
                        }
                    }
                    Event::DeviceRemoved { device } => {
                        tracing::info!(device = %device, "device removed");
                        let _ = core.host.close(&device).await;
                        core.notify_closed(&device).await;
                    }
                    Event::SettingsChanged {
                        device,
                        values,
                        by_device: true,
                    } => {
                        core.persist_device_changes(&device, values).await;
                    }
                    Event::DescriptorChanged { device } => {
                        if let Some(d) = core.host.get_open(&device).await {
                            if let Err(e) = d.refresh_descriptor().await {
                                tracing::warn!(device = %device, "bad new descriptor: {e}");
                            }
                            core.notify_opened(&d).await;
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    /// A device changed settings by itself (a revert, a button on the device). Update the
    /// keys the config file already holds, so it does not re-apply stale values later.
    async fn persist_device_changes(&self, id: &DeviceId, values: Values) {
        let Some(dev) = self.host.get_open(id).await else {
            return;
        };
        let described = self.describe_full(&dev).await;
        let descriptor = &described.descriptor;
        let changed: Values = {
            let persisted = self.persisted();
            let Some(entry) = persisted.get(id) else {
                return;
            };
            values
                .into_iter()
                .filter(|(k, v)| {
                    entry.file.get(k).is_some_and(|old| old != v)
                        && descriptor
                            .setting(k)
                            .is_some_and(|s| s.persist != Persist::None)
                        && descriptor.validate_value(k, v).is_ok()
                })
                .collect()
        };
        if changed.is_empty() {
            return;
        }
        // The device's own change is the latest value of those keys.
        let mut stamps = Stamps::new();
        let keys: Vec<String> = changed.keys().cloned().collect();
        self.applied(id, &keys, &mut stamps);
        match self.persist(id, descriptor, &changed, &stamps, false) {
            Ok(()) => {
                tracing::info!(device = %id, keys = ?keys, "device changed settings; config updated")
            }
            Err(e) => tracing::warn!(device = %id, "saving device-side changes failed: {e}"),
        }
    }

    /// Rescan devices every `interval` (hotplug for plugins without OS notifications).
    pub fn spawn_rescan(self: &Arc<Self>, interval: Duration) {
        let core = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tick.tick().await;
                let Some(core) = core.upgrade().filter(|c| !c.is_stopping()) else {
                    break;
                };
                let _ = core.rescan_devices().await;
            }
        });
    }

    /// Discover; close devices that vanished, open new ones. A device that failed to open
    /// is not retried until it disappears and comes back (no log spam).
    async fn rescan_devices(&self) {
        let found = self.host.discover().await;
        let present: BTreeSet<&DeviceId> = found.iter().map(|i| &i.id).collect();
        for id in self.host.opened().await {
            if !present.contains(&id) {
                tracing::info!(device = %id, "device gone");
                let _ = self.host.close(&id).await;
                self.notify_closed(&id).await;
            }
        }
        let failed: BTreeSet<DeviceId> = {
            let mut errors = self.errors.lock().unwrap_or_else(|e| e.into_inner());
            errors.retain(|id, _| present.contains(id));
            errors.keys().cloned().collect()
        };
        let opened: BTreeSet<DeviceId> = self.host.opened().await.into_iter().collect();
        for info in &found {
            if self.management(&info.id) != Management::Managed {
                continue;
            }
            if !opened.contains(&info.id) && !failed.contains(&info.id) {
                tracing::info!(device = %info.id, "device found");
                self.open_and_apply(info).await;
            }
        }
    }

    /// Watch the config directory and reload on changes (debounced).
    /// The returned watcher must be kept alive.
    pub fn watch_config(self: &Arc<Self>) -> notify::Result<notify::RecommendedWatcher> {
        use notify::Watcher;

        let dir = self.store.devices_dir().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(notify::Error::io)?;
        let main = self.opts.paths.main_config();
        let actions = self.actions.path.clone();
        let watched = dir.clone();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(ev) = res
                    && (ev.kind.is_modify() || ev.kind.is_create() || ev.kind.is_remove())
                    && ev
                        .paths
                        .iter()
                        .any(|p| p.starts_with(&watched) || *p == main || *p == actions)
                {
                    let _ = tx.send(());
                }
            })?;
        watcher.watch(&dir, notify::RecursiveMode::NonRecursive)?;
        // The main config's directory: `[devices]` and `actions.toml` edits (other files
        // there are ignored).
        if let Some(parent) = self.opts.paths.main_config().parent() {
            watcher.watch(parent, notify::RecursiveMode::NonRecursive)?;
        }

        let core = Arc::downgrade(self);
        tokio::spawn(async move {
            while rx.recv().await.is_some() {
                // Debounce: editors write in several steps.
                tokio::time::sleep(Duration::from_millis(300)).await;
                while rx.try_recv().is_ok() {}
                let Some(core) = core.upgrade().filter(|c| !c.is_stopping()) else {
                    break;
                };
                for w in core.reload(Origin::Core).await {
                    tracing::warn!("{w}");
                }
            }
        });
        Ok(watcher)
    }

    /// Re-read config files of open devices and apply what changed.
    /// Keys removed from a file revert to the setting's default.
    async fn reload(&self, origin: Origin) -> Vec<String> {
        self.reload_managed().await;
        let mut warnings = self.reload_actions();
        for id in self.host.opened().await {
            let Some(dev) = self.host.get_open(&id).await else {
                continue;
            };
            let _operation = self.operation(&id, origin).await;
            let described = self.describe_full(&dev).await;
            let descriptor = &described.descriptor;
            // Read and compare under the lock, so a change saved meanwhile is either in
            // the file read here or recorded after it.
            let changes = {
                let mut persisted = self.persisted();
                let (new, w) = self.store.load_device(&id, descriptor);
                warnings.extend(w);
                let entry = persisted.entry(id.clone()).or_default();
                let old = &entry.file;
                let mut changes: Values = new
                    .iter()
                    .filter(|(k, v)| old.get(*k) != Some(*v))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for removed in old.keys().filter(|k| !new.contains_key(*k)) {
                    if let Some(default) =
                        descriptor.setting(removed).and_then(|s| s.default.clone())
                    {
                        changes.insert(removed.clone(), default);
                    }
                }
                entry.file = new;
                changes
            };
            if changes.is_empty() {
                continue;
            }
            tracing::info!(device = %id, keys = ?changes.keys().collect::<Vec<_>>(), "config changed");
            match self.apply_full(&dev, &changes).await {
                Ok((report, stamps)) => {
                    warnings.extend(report_warnings(&id, &report));
                    // A change saved while this one was applied, but applied before it: the
                    // file follows the device.
                    if let Err(e) = self.persist(&id, descriptor, &changes, &stamps, true) {
                        warnings.push(format!("{id}: {e}"));
                    }
                }
                Err(e) => warnings.push(format!("{id}: {}", e.message)),
            }
        }
        warnings
    }

    /// Re-read `actions.toml` and apply it if it differs from the router's document (the
    /// core's own writes do not). An invalid file is reported and not applied.
    fn reload_actions(&self) -> Vec<String> {
        let path = &self.actions.path;
        let doc = match load_actions(path) {
            Ok(doc) => {
                *self.actions.blocked() = None;
                doc.unwrap_or_default()
            }
            Err(e) => {
                *self.actions.blocked() = Some(e.to_string());
                return vec![format!("{e}; actions unchanged")];
            }
        };
        if doc == stored_actions(&self.router.document()) {
            return Vec::new();
        }
        tracing::info!("actions.toml changed");
        match self.router.load(doc) {
            Ok(()) => Vec::new(),
            Err(e) => vec![format!("{}: {e}; actions unchanged", path.display())],
        }
    }

    async fn device(&self, id: &DeviceId) -> ApiResult<Arc<HostedDevice>> {
        if self.is_stopping() {
            return Err(RpcError::new(RpcError::UNSUPPORTED, "OGM is stopping"));
        }
        if let Some(d) = self.host.get_open(id).await {
            return Ok(d);
        }
        match self.management(id) {
            Management::Managed => {
                let dev = self.host.open(id).await.map_err(host_error_to_rpc)?;
                self.notify_opened(&dev).await;
                Ok(dev)
            }
            _ if !self.host.devices().await.iter().any(|i| &i.id == id) => Err(RpcError::new(
                RpcError::UNKNOWN_DEVICE,
                format!("unknown device `{id}`"),
            )),
            Management::Paused => Err(RpcError::new(
                RpcError::NOT_MANAGED,
                format!("`{id}` is paused; resume it to use it"),
            )),
            Management::Unmanaged => Err(RpcError::new(
                RpcError::NOT_MANAGED,
                format!("`{id}` is not managed by OGM; manage it first"),
            )),
        }
    }

    async fn summaries(&self) -> Vec<DeviceSummary> {
        let opened: BTreeSet<DeviceId> = self.host.opened().await.into_iter().collect();
        let errors = self
            .errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let managed = self.managed().clone();
        self.host
            .devices()
            .await
            .into_iter()
            .map(|info| DeviceSummary {
                open: opened.contains(&info.id),
                management: managed.state(&info.id),
                error: errors.get(&info.id).cloned(),
                info,
            })
            .collect()
    }
}

impl Core {
    /// [`Api::set`] for `origin`. A client's change waits for the operation in progress on
    /// the device and runs alone; an extension's does not wait (it may come from within
    /// that operation, which waits for the extension). Either way the saved values are
    /// those of the latest applies (see [`Core::persist`]).
    async fn set_from(
        &self,
        device: &DeviceId,
        values: &Values,
        save: bool,
        origin: Origin,
    ) -> ApiResult<ApplyReport> {
        let dev = self.device(device).await?;
        let _operation = self.operation(device, origin).await;
        let (report, stamps) = self.apply_full(&dev, values).await?;
        if save {
            let described = self.describe_full(&dev).await;
            let descriptor = &described.descriptor;
            let applied: Values = values
                .iter()
                .filter(|(k, _)| report.applied.contains(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            self.persist(device, descriptor, &applied, &stamps, false)
                .map_err(|e| RpcError::new(RpcError::CONFIG, e.to_string()))?;
        }
        Ok(report)
    }

    async fn summary(&self, id: &DeviceId) -> ApiResult<DeviceSummary> {
        self.summaries()
            .await
            .into_iter()
            .find(|s| &s.info.id == id)
            .ok_or_else(|| {
                RpcError::new(RpcError::UNKNOWN_DEVICE, format!("unknown device `{id}`"))
            })
    }
}

/// Where the core's event loop sends an event (see `Core::spawn_event_loop`). Called from
/// the plugin host's event hook: never waits.
fn route_event(input: &ogm_actions::InputSender, slow: &mpsc::UnboundedSender<Event>, e: &Event) {
    match e {
        Event::Input {
            device,
            event,
            payload,
        } if event == ogm_actions::CONTROL_EVENT => {
            match <ControlEvent as serde::Deserialize>::deserialize(payload) {
                Ok(ev) => input.send(device.clone(), ev),
                Err(e) => tracing::debug!(device = %device, "malformed `control` event: {e}"),
            }
        }
        Event::DeviceAdded { .. }
        | Event::DeviceRemoved { .. }
        | Event::SettingsChanged {
            by_device: true, ..
        }
        | Event::DescriptorChanged { .. } => {
            let _ = slow.send(e.clone());
        }
        _ => {}
    }
}

fn report_warnings(id: &DeviceId, report: &ApplyReport) -> Vec<String> {
    report
        .failed
        .iter()
        .map(|f| format!("{id}: {}: {}", f.path, f.reason))
        .collect()
}

#[async_trait]
impl Api for Core {
    async fn status(&self) -> ApiResult<Status> {
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            pid: std::process::id(),
            uptime_s: self.started.elapsed().as_secs(),
            platform: Platform::current(),
            config_dir: self.opts.paths.config_dir.display().to_string(),
            mode: self.opts.mode.clone(),
        })
    }

    async fn plugins(&self) -> ApiResult<Vec<PluginInfo>> {
        Ok(self
            .host
            .sources()
            .map(|(manifest, source)| PluginInfo {
                manifest: manifest.clone(),
                source: Some(source.clone()),
            })
            .collect())
    }

    async fn devices(&self) -> ApiResult<Vec<DeviceSummary>> {
        Ok(self.summaries().await)
    }

    async fn rescan(&self) -> ApiResult<Vec<DeviceSummary>> {
        // Explicit rescan retries devices that failed before.
        self.errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.rescan_devices().await;
        Ok(self.summaries().await)
    }

    async fn describe(&self, device: &DeviceId) -> ApiResult<DeviceDescriptor> {
        let dev = self.device(device).await?;
        Ok(self.describe_full(&dev).await.descriptor.clone())
    }

    async fn get(&self, device: &DeviceId, paths: &[String]) -> ApiResult<Values> {
        let dev = self.device(device).await?;
        let described = self.describe_full(&dev).await;
        let owners = &described.owners;
        if owners.is_empty() {
            return dev.get(paths).await.map_err(host_error_to_rpc);
        }
        let driver_paths: Vec<String> = paths
            .iter()
            .filter(|p| Self::owner(owners, p).is_none())
            .cloned()
            .collect();
        let mut values = if paths.is_empty() || !driver_paths.is_empty() {
            dev.get(&driver_paths).await.map_err(host_error_to_rpc)?
        } else {
            Values::new()
        };
        let mut exts: Vec<usize> = owners.iter().map(|(_, i)| *i).collect();
        exts.dedup();
        for i in exts {
            for (k, v) in self.extensions[i].get(device).await {
                if paths.is_empty() || paths.contains(&k) {
                    values.insert(k, v);
                }
            }
        }
        Ok(values)
    }

    async fn set(&self, device: &DeviceId, values: &Values, save: bool) -> ApiResult<ApplyReport> {
        self.set_from(device, values, save, Origin::Core).await
    }

    async fn action(&self, device: &DeviceId, action: &str, args: Value) -> ApiResult<Value> {
        self.device(device)
            .await?
            .invoke(action, args)
            .await
            .map_err(host_error_to_rpc)
    }

    async fn state(&self, device: &DeviceId) -> ApiResult<Values> {
        self.device(device)
            .await?
            .read_state()
            .await
            .map_err(host_error_to_rpc)
    }

    async fn reload_config(&self) -> ApiResult<Vec<String>> {
        Ok(self.reload(Origin::Core).await)
    }

    async fn extension_call(
        &self,
        extension: &str,
        method: &str,
        params: ogm_plugin_api::Value,
    ) -> ApiResult<ogm_plugin_api::Value> {
        if let Some(service) = self.service(extension) {
            return service.call(method, params).await;
        }
        // Action providers first: their settings components call them this way.
        if let Some(provider) = self.router.provider(extension) {
            return provider
                .call(method, params)
                .await
                .map_err(|e| RpcError::new(RpcError::UNSUPPORTED, e));
        }
        let ext = self
            .extensions
            .iter()
            .find(|e| e.id() == extension)
            .ok_or_else(|| {
                RpcError::new(
                    RpcError::UNSUPPORTED,
                    format!("no extension or action provider `{extension}` is loaded"),
                )
            })?;
        ext.call(method, params)
            .await
            .map_err(|e| RpcError::new(RpcError::UNSUPPORTED, e))
    }

    async fn set_management(
        &self,
        device: &DeviceId,
        management: Management,
    ) -> ApiResult<DeviceSummary> {
        if !self.host.devices().await.iter().any(|i| &i.id == device) {
            return Err(RpcError::new(
                RpcError::UNKNOWN_DEVICE,
                format!("unknown device `{device}`"),
            ));
        }
        let changed = {
            let mut m = self.managed();
            let old = m.state(device);
            if management == Management::Paused && old == Management::Unmanaged {
                return Err(RpcError::new(
                    RpcError::NOT_MANAGED,
                    format!("`{device}` is not managed; only managed devices can be paused"),
                ));
            }
            if old != management {
                let mut next = m.clone();
                next.set(device, management);
                self.save_managed(&next)
                    .map_err(|e| RpcError::new(RpcError::CONFIG, e.to_string()))?;
                *m = next;
            }
            old != management
        };
        if !changed {
            return self.summary(device).await;
        }
        tracing::info!(device = %device, ?management, "management changed");
        self.enforce(device).await;
        self.host.emit(Event::ManagementChanged {
            device: device.clone(),
            management,
        });
        self.summary(device).await
    }

    async fn actions_types(&self) -> ApiResult<Vec<ProviderTypes>> {
        Ok(self.router.types())
    }

    async fn actions_get(&self) -> ApiResult<ActionsDocument> {
        Ok(self.router.document())
    }

    async fn actions_set(&self, document: &ActionsDocument) -> ApiResult<()> {
        if self.is_stopping() {
            return Err(RpcError::new(RpcError::UNSUPPORTED, "OGM is stopping"));
        }
        // As the file holds it, so reading it back changes nothing.
        self.router
            .set(stored_actions(document))
            .map_err(router_error_to_rpc)
    }

    async fn actions_autolink(&self, request: &AutolinkRequest) -> ApiResult<AutolinkProposal> {
        let descriptor = self.describe(&request.device).await?;
        let control = descriptor.control(&request.control).ok_or_else(|| {
            RpcError::invalid_params(format!(
                "device `{}` has no control `{}`",
                request.device, request.control
            ))
        })?;
        self.router
            .autolink(request, control)
            .map_err(router_error_to_rpc)
    }

    async fn actions_page(&self, device: &DeviceId, page: &str) -> ApiResult<()> {
        self.router
            .set_page(device, page)
            .map(|_| ())
            .map_err(router_error_to_rpc)
    }

    async fn subscribe(&self) -> ApiResult<mpsc::UnboundedReceiver<Event>> {
        let mut rx = self.host.subscribe();
        let (tx, out) = mpsc::unbounded_channel();
        let core = self.me.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) => {
                        // A client that hears of a new descriptor and describes the device
                        // at once gets the new one: the event loop's refresh may not have
                        // run yet, so do it here first (it does nothing when it has).
                        if let Event::DescriptorChanged { device } = &e
                            && let Some(core) = core.upgrade()
                            && let Some(d) = core.host.get_open(device).await
                        {
                            let _ = d.refresh_descriptor().await;
                        }
                        if tx.send(e).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Ok(out)
    }
}

/// The API as extensions and action providers get it ([`Extension::start`],
/// `ActionProvider::start`): the owner's, except that changes do
/// not wait for an operation in progress on the device. Such an operation may be waiting
/// for the extension (its `apply` or `opened`), so a change the extension makes from there
/// is applied at once, and counts as made after the parts of the operation that were
/// applied before it.
struct ExtensionApi {
    core: Weak<Core>,
}

impl ExtensionApi {
    fn core(&self) -> ApiResult<Arc<Core>> {
        self.core
            .upgrade()
            .ok_or_else(|| RpcError::new(RpcError::UNSUPPORTED, "the core is not running"))
    }
}

#[async_trait]
impl Api for ExtensionApi {
    async fn status(&self) -> ApiResult<Status> {
        self.core()?.status().await
    }

    async fn plugins(&self) -> ApiResult<Vec<PluginInfo>> {
        self.core()?.plugins().await
    }

    async fn devices(&self) -> ApiResult<Vec<DeviceSummary>> {
        self.core()?.devices().await
    }

    async fn rescan(&self) -> ApiResult<Vec<DeviceSummary>> {
        self.core()?.rescan().await
    }

    async fn describe(&self, device: &DeviceId) -> ApiResult<DeviceDescriptor> {
        self.core()?.describe(device).await
    }

    async fn get(&self, device: &DeviceId, paths: &[String]) -> ApiResult<Values> {
        self.core()?.get(device, paths).await
    }

    async fn set(&self, device: &DeviceId, values: &Values, save: bool) -> ApiResult<ApplyReport> {
        self.core()?
            .set_from(device, values, save, Origin::Extension)
            .await
    }

    async fn action(&self, device: &DeviceId, action: &str, args: Value) -> ApiResult<Value> {
        self.core()?.action(device, action, args).await
    }

    async fn state(&self, device: &DeviceId) -> ApiResult<Values> {
        self.core()?.state(device).await
    }

    async fn reload_config(&self) -> ApiResult<Vec<String>> {
        Ok(self.core()?.reload(Origin::Extension).await)
    }

    async fn set_management(
        &self,
        device: &DeviceId,
        management: Management,
    ) -> ApiResult<DeviceSummary> {
        self.core()?.set_management(device, management).await
    }

    async fn subscribe(&self) -> ApiResult<mpsc::UnboundedReceiver<Event>> {
        self.core()?.subscribe().await
    }

    async fn extension_call(
        &self,
        extension: &str,
        method: &str,
        params: Value,
    ) -> ApiResult<Value> {
        let core = self.core()?;
        if core.service(extension).is_some() {
            return Err(RpcError::new(
                RpcError::PERMISSION_DENIED,
                format!("`{extension}` is not for plugins"),
            ));
        }
        core.extension_call(extension, method, params).await
    }

    async fn actions_types(&self) -> ApiResult<Vec<ProviderTypes>> {
        self.core()?.actions_types().await
    }

    async fn actions_get(&self) -> ApiResult<ActionsDocument> {
        self.core()?.actions_get().await
    }

    async fn actions_set(&self, document: &ActionsDocument) -> ApiResult<()> {
        self.core()?.actions_set(document).await
    }

    async fn actions_autolink(&self, request: &AutolinkRequest) -> ApiResult<AutolinkProposal> {
        self.core()?.actions_autolink(request).await
    }

    async fn actions_page(&self, device: &DeviceId, page: &str) -> ApiResult<()> {
        self.core()?.actions_page(device, page).await
    }
}
