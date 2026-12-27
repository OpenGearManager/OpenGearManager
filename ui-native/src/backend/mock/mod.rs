// SPDX-License-Identifier: MIT
//! A daemon that exists only here, for tests and for trying the UI (`--mock`, `?mock`): no
//! process, no runtime, no delay. [`MockBackend::demo`] has recorded devices, plugins and
//! actions (`fixture.json`) and a working mixer ([`mixer`]); [`MockBackend::new`] has just
//! the devices it is given.
//!
//! The fixture is real output of the core. Make it again after a change of the schema:
//!
//! ```sh
//! cargo run --manifest-path tools/ui-fixture/Cargo.toml > ui-native/src/backend/mock/fixture.json
//! ```

pub mod mixer;
pub mod plugins;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::{Either, LocalBoxFuture, select};
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::App;
use ogm_mixer_model as mixer_model;
use ogm_plugin_api::schema::{DeviceClass, Field, Kind, ValidationError};
use ogm_plugin_api::{
    ApplyReport, ConfirmRequest, DeviceDescriptor, DeviceId, DeviceInfo, Event, Management,
    Platform, Values,
};
use ogm_protocol::actions::{
    ActionsDocument, AutolinkRequest, Instance, Link, ProviderTypes, find_type, propose,
};
use ogm_protocol::api::{
    ActionParams, ActionsPageParams, ActionsSetParams, DeviceParams, DeviceSummary,
    ExtensionCallParams, GetParams, ManageParams, PluginInfo, SetParams, Status,
};
use ogm_protocol::rpc::{RpcError, params, to_value};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Backend, Connection, Update};
use mixer::MockMixer;
use plugins::MockPlugins;

const FIXTURE: &str = include_str!("fixture.json");
const EXAMPLE: &str = include_str!("example.json");

/// How long a risky change waits for the user, in seconds.
const PROBATION: u32 = 20;

#[derive(Deserialize)]
struct Fixture {
    devices: Vec<MockDevice>,
    plugins: Vec<PluginInfo>,
    action_types: Vec<ProviderTypes>,
    actions: ActionsDocument,
}

/// A plugin whose actions have settings pages (`settings_component`): written by hand, as none
/// of the recorded ones does.
#[derive(Deserialize)]
struct Example {
    provider: ProviderTypes,
    instances: Vec<Instance>,
    links: Vec<Link>,
}

/// A device with everything the API tells about it.
#[derive(Debug, Clone, Deserialize)]
pub struct MockDevice {
    pub info: DeviceInfo,
    #[serde(default)]
    pub management: Management,
    pub descriptor: DeviceDescriptor,
    #[serde(default)]
    pub values: Values,
    #[serde(default)]
    pub state: Values,
    /// Why it could not be opened.
    #[serde(default)]
    pub error: Option<String>,
}

impl From<DeviceSummary> for MockDevice {
    fn from(d: DeviceSummary) -> Self {
        Self {
            info: d.info,
            management: d.management,
            descriptor: DeviceDescriptor::default(),
            values: Values::new(),
            state: Values::new(),
            error: d.error,
        }
    }
}

impl MockDevice {
    fn summary(&self) -> DeviceSummary {
        DeviceSummary {
            info: self.info.clone(),
            open: self.management == Management::Managed && self.error.is_none(),
            management: self.management,
            error: self.error.clone(),
        }
    }
}

/// A device as the daemon lists it.
pub fn device(id: &str, name: &str, class: DeviceClass, management: Management) -> DeviceSummary {
    DeviceSummary {
        info: DeviceInfo {
            id: DeviceId::from_raw(id),
            plugin: "mock".into(),
            model: "mock".into(),
            name: name.into(),
            vendor: "Mock".into(),
            class,
            serial: None,
            connection: ogm_plugin_api::Connection::Virtual,
        },
        open: management == Management::Managed,
        management,
        error: None,
    }
}

pub struct MockBackend {
    devices: RefCell<Vec<MockDevice>>,
    plugins: Vec<PluginInfo>,
    types: Vec<ProviderTypes>,
    actions: RefCell<ActionsDocument>,
    mixer: Option<RefCell<MockMixer>>,
    store: RefCell<MockPlugins>,
    /// Refuse calls that need privilege, as `ogm-web` does by default.
    pub read_only: bool,
    /// What `config.reload` finds wrong in the files.
    pub config_warnings: Vec<String>,
    /// Every call so far: method and parameters.
    calls: RefCell<Vec<(String, Value)>>,
    /// The next call of a method fails.
    failures: RefCell<HashMap<String, RpcError>>,
    /// Settings a change on probation replaced.
    probation: RefCell<Option<(DeviceId, Values)>>,
    /// Starts the time for it, if there is a clock.
    clock: RefCell<Option<UnboundedSender<()>>>,
    /// Moves the readings a little with every look at them.
    reads: Cell<u32>,
    tx: UnboundedSender<Update>,
    updates: RefCell<Option<UnboundedReceiver<Update>>>,
}

impl MockBackend {
    /// Only these devices, without settings, plugins or a mixer.
    pub fn new(devices: Vec<DeviceSummary>) -> Self {
        Self::build(Fixture {
            devices: devices.into_iter().map(MockDevice::from).collect(),
            plugins: Vec::new(),
            action_types: Vec::new(),
            actions: ActionsDocument::default(),
        })
    }

    /// The recorded devices, and a mixer that is on.
    pub fn demo() -> Self {
        let mut fixture: Fixture = serde_json::from_str(FIXTURE).expect("the fixture fits");
        let example: Example = serde_json::from_str(EXAMPLE).expect("the example fits");
        fixture.action_types.push(example.provider);
        fixture.actions.instances.extend(example.instances);
        fixture.actions.links.extend(example.links);
        let mixer = MockMixer::running();
        fixture.devices.push(mixer.device());
        fixture.devices.push(mixer::station());
        fixture.plugins.push(mixer::plugin());
        Self {
            mixer: Some(RefCell::new(mixer)),
            ..Self::build(fixture)
        }
    }

    fn build(fixture: Fixture) -> Self {
        let (tx, rx) = unbounded();
        let mock = Self {
            store: RefCell::new(MockPlugins::new(&fixture.plugins)),
            devices: RefCell::new(fixture.devices),
            plugins: fixture.plugins,
            types: fixture.action_types,
            actions: RefCell::new(fixture.actions),
            mixer: None,
            read_only: false,
            config_warnings: Vec::new(),
            calls: RefCell::default(),
            failures: RefCell::default(),
            probation: RefCell::default(),
            clock: RefCell::default(),
            reads: Cell::default(),
            tx,
            updates: RefCell::new(Some(rx)),
        };
        mock.connection(Connection::Demo);
        mock
    }

    /// Puts back what the change on probation replaced.
    fn take_back(&self) {
        if let Some((device, values)) = self.probation.take() {
            self.change_settings(&device, values, true);
        }
    }

    // ---- what tests do to it

    /// Change the connection's state.
    pub fn connection(&self, connection: Connection) {
        let _ = self.tx.unbounded_send(Update::Connection(connection));
    }

    /// As when a session ends, or the user logged in again.
    pub fn lock(&self, locked: bool) {
        let _ = self.tx.unbounded_send(Update::Locked(locked));
    }

    /// Plug a device in.
    pub fn add(&self, device: impl Into<MockDevice>) {
        let device = device.into();
        let info = device.info.clone();
        self.devices.borrow_mut().push(device);
        self.event(Event::DeviceAdded { info });
    }

    /// Unplug a device.
    pub fn remove(&self, id: &DeviceId) {
        self.devices.borrow_mut().retain(|d| d.info.id != *id);
        self.event(Event::DeviceRemoved { device: id.clone() });
    }

    /// Something happened on the daemon's side.
    pub fn event(&self, event: Event) {
        let _ = self.tx.unbounded_send(Update::Event(event));
    }

    /// Change settings as another client or the device itself would.
    pub fn change_settings(&self, device: &DeviceId, values: Values, by_device: bool) {
        if let Some(d) = (self.devices.borrow_mut().iter_mut()).find(|d| d.info.id == *device) {
            d.values.extend(values.clone());
        }
        self.event(Event::SettingsChanged {
            device: device.clone(),
            values,
            by_device,
        });
    }

    /// Change the actions as another client would.
    pub fn change_actions(&self, change: impl FnOnce(&mut ActionsDocument)) {
        change(&mut self.actions.borrow_mut());
        self.event(Event::ActionsChanged);
    }

    /// Do something to the mixer behind the UI's back. Panics without a mixer.
    pub fn with_mixer<R>(&self, f: impl FnOnce(&mut MockMixer) -> R) -> R {
        let mixer = self.mixer.as_ref().expect("the demo has a mixer");
        let result = f(&mut mixer.borrow_mut());
        self.mixer_changed();
        result
    }

    /// Change what there is to install.
    pub fn with_store<R>(&self, f: impl FnOnce(&mut MockPlugins) -> R) -> R {
        f(&mut self.store.borrow_mut())
    }

    /// Let the next call of `method` fail. A call of an extension is named
    /// `<extension>/<method>`.
    pub fn fail_next(&self, method: &str, error: RpcError) {
        self.failures.borrow_mut().insert(method.into(), error);
    }

    /// The parameters of every call of `method` so far, named as in
    /// [`MockBackend::fail_next`].
    pub fn calls(&self, method: &str) -> Vec<Value> {
        let calls = self.calls.borrow();
        let of_method = calls.iter().filter(|(m, _)| m == method);
        of_method.map(|(_, params)| params.clone()).collect()
    }

    // ---- the daemon's side

    /// Runs `f` on a device that may be used: managed and not paused.
    fn with_device<R>(
        &self,
        id: &DeviceId,
        f: impl FnOnce(&mut MockDevice) -> Result<R, RpcError>,
    ) -> Result<R, RpcError> {
        let mut devices = self.devices.borrow_mut();
        let d = (devices.iter_mut())
            .find(|d| d.info.id == *id)
            .ok_or_else(|| unknown_device(id))?;
        let refused = |text: String| Err(RpcError::new(RpcError::NOT_MANAGED, text));
        match d.management {
            Management::Managed => f(d),
            Management::Paused => refused(format!("`{id}` is paused; resume it to use it")),
            Management::Unmanaged => {
                refused(format!("`{id}` is not managed by OGM; manage it first"))
            }
        }
    }

    /// Takes over what the mixer's device shows, and sends its events.
    fn mixer_changed(&self) {
        let Some(mixer) = &self.mixer else { return };
        let mut mixer = mixer.borrow_mut();
        let now = mixer.device();
        for d in self.devices.borrow_mut().iter_mut() {
            if d.info.id == now.info.id {
                d.descriptor = now.descriptor.clone();
                d.state = now.state.clone();
            }
        }
        for event in mixer.take_events() {
            self.event(event);
        }
    }

    fn answer(&self, method: &str, p: Value) -> Result<Value, RpcError> {
        let privileged = matches!(method, "device.manage" | "actions.set" | "extension.call");
        if self.read_only && privileged {
            return Err(denied());
        }
        match method {
            "status" => to_value(Status {
                version: concat!(env!("CARGO_PKG_VERSION"), "-mock").into(),
                pid: 0,
                uptime_s: 4980,
                platform: Platform::from_os("linux"),
                config_dir: "/home/user/.config/opengearmanager".into(),
                mode: "mock".into(),
            }),
            "plugins.list" => to_value(&self.plugins),
            "devices.list" | "devices.rescan" => {
                let devices = self.devices.borrow();
                to_value(devices.iter().map(MockDevice::summary).collect::<Vec<_>>())
            }
            "device.manage" => self.manage(params(p)?),
            "device.describe" => {
                let DeviceParams { device } = params(p)?;
                self.with_device(&device, |d| to_value(&d.descriptor))
            }
            "device.get" => {
                let GetParams { device, paths } = params(p)?;
                self.with_device(&device, |d| {
                    if paths.is_empty() {
                        return to_value(&d.values);
                    }
                    let value = |path: String| {
                        let value = d.values.get(&path).cloned().unwrap_or_default();
                        (path, value)
                    };
                    to_value(paths.into_iter().map(value).collect::<Values>())
                })
            }
            "device.set" => self.set(params(p)?),
            "device.action" => self.action(params(p)?),
            "device.state" => {
                let DeviceParams { device } = params(p)?;
                let read = self.reads.get();
                self.reads.set(read.wrapping_add(1));
                self.with_device(&device, |d| to_value(drifted(d, read)))
            }
            "config.reload" => to_value(&self.config_warnings),
            "extension.call" => {
                let p: ExtensionCallParams = params(p)?;
                self.extension(&p.extension, &p.method, p.params)
            }
            "actions.types" => to_value(&self.types),
            "actions.get" => to_value(&*self.actions.borrow()),
            "actions.set" => {
                let ActionsSetParams { document } = params(p)?;
                let errors = document.check(&self.types);
                if !errors.is_empty() {
                    return Err(rejected("invalid actions document", &errors));
                }
                *self.actions.borrow_mut() = document;
                self.event(Event::ActionsChanged);
                Ok(Value::Null)
            }
            "actions.autolink" => {
                let req: AutolinkRequest = params(p)?;
                let ty = find_type(&self.types, &req.action)
                    .ok_or_else(|| invalid(format!("unknown action `{}`", req.action)))?;
                let control = self.with_device(&req.device, |d| {
                    let control = d.descriptor.control(&req.control).cloned();
                    let (device, control_id) = (&req.device, &req.control);
                    control
                        .ok_or_else(|| invalid(format!("`{device}` has no control `{control_id}`")))
                })?;
                let proposal = propose(&self.actions.borrow(), ty, &req, &control);
                to_value(proposal.map_err(invalid)?)
            }
            "actions.page" => self.show_page(params(p)?),
            other => Err(RpcError::method_not_found(other)),
        }
    }

    fn manage(&self, p: ManageParams) -> Result<Value, RpcError> {
        let ManageParams { device, management } = p;
        let summary = {
            let mut devices = self.devices.borrow_mut();
            let d = (devices.iter_mut())
                .find(|d| d.info.id == device)
                .ok_or_else(|| unknown_device(&device))?;
            if management == Management::Paused && d.management == Management::Unmanaged {
                let text = "only managed devices can be paused";
                return Err(RpcError::new(RpcError::NOT_MANAGED, text));
            }
            d.management = management;
            d.summary()
        };
        if let Some(mixer) = &self.mixer
            && device.as_str() == mixer_model::DEVICE_ID
        {
            mixer.borrow_mut().power(management == Management::Managed);
            self.mixer_changed();
        }
        self.event(Event::ManagementChanged { device, management });
        to_value(summary)
    }

    fn set(&self, p: SetParams) -> Result<Value, RpcError> {
        let SetParams { device, values, .. } = p;
        let tuning = values.keys().any(|k| k.starts_with("tuning."));
        let before = self.with_device(&device, |d| {
            let needs_privilege =
                |k: &String| (d.descriptor.setting(k)).is_some_and(|s| s.requires_privilege);
            if self.read_only && values.keys().any(needs_privilege) {
                return Err(denied());
            }
            if let Err(errors) = d.descriptor.validate_values(&values) {
                return Err(rejected("validation failed", &errors));
            }
            let before = (values.keys())
                .filter_map(|k| Some((k.clone(), d.values.get(k)?.clone())))
                .collect::<Values>();
            d.values.extend(values.clone());
            Ok(before)
        })?;
        if tuning {
            let mut probation = self.probation.borrow_mut();
            match &mut *probation {
                // What was not confirmed yet is no value to go back to.
                Some((of, confirmed)) if *of == device => {
                    for (key, value) in before {
                        confirmed.entry(key).or_insert(value);
                    }
                }
                _ => *probation = Some((device.clone(), before)),
            }
            if let Some(clock) = &*self.clock.borrow() {
                let _ = clock.unbounded_send(());
            }
        }
        let applied = values.keys().cloned().collect();
        self.event(Event::SettingsChanged {
            device,
            values,
            by_device: false,
        });
        to_value(ApplyReport {
            applied,
            // As the graphics card's driver does.
            confirm: tuning.then(|| ConfirmRequest {
                seconds: PROBATION,
                message: "Keep the new GPU tuning? It is reverted in 20 seconds unless you \
                          confirm."
                    .into(),
                confirm_action: "confirm_tuning".into(),
                revert_action: "revert_tuning".into(),
            }),
            ..ApplyReport::default()
        })
    }

    fn action(&self, p: ActionParams) -> Result<Value, RpcError> {
        let ActionParams {
            device,
            action,
            args,
        } = p;
        let name = self.with_device(&device, |d| {
            let described = d.descriptor.action(&action);
            if self.read_only && described.is_some_and(|a| a.requires_privilege) {
                return Err(denied());
            }
            Ok(d.info.name.clone())
        })?;
        let arg = |key: &str| args.get(key).cloned().unwrap_or_default();
        // Test inputs of the dummy driver: they come back as `control` input events.
        let control = |fields: Value| {
            let mut payload = json!({ "control": arg("control") });
            if let (Some(all), Value::Object(fields)) = (payload.as_object_mut(), fields) {
                all.extend(fields);
            }
            self.event(Event::Input {
                device: device.clone(),
                event: "control".into(),
                payload,
            });
        };
        match action.as_str() {
            "sim.press" => {
                let phase = arg("phase");
                for one in ["down", "up"] {
                    if phase
                        .as_str()
                        .is_none_or(|p| p.is_empty() || p == "click" || p == one)
                    {
                        control(json!({ "part": "press", "gesture": "press", "phase": one }));
                    }
                }
            }
            "sim.turn" => {
                let steps = arg("steps").as_i64().unwrap_or(1);
                let gesture = if steps < 0 { "dial:left" } else { "dial:right" };
                let count = steps.unsigned_abs();
                control(json!({ "part": "turn", "gesture": gesture, "count": count }));
            }
            "sim.touch" => {
                let gesture = arg("gesture");
                let gesture = gesture.as_str().unwrap_or("touch:tap");
                let at = |key| arg(key).as_i64().unwrap_or(0);
                let (x, y) = (at("x"), at("y"));
                control(json!({ "part": "touch", "gesture": gesture, "x": x, "y": y }));
            }
            "echo" => return Ok(args),
            "revert_tuning" => self.take_back(),
            "confirm_tuning" => drop(self.probation.take()),
            "control.draw" | "control.light" | "control.show" | "reset" | "reset_tuning" => {}
            _ => {
                let text = format!("unknown action `{action}` on {name}");
                return Err(RpcError::new(RpcError::UNKNOWN_ACTION, text));
            }
        }
        Ok(Value::Null)
    }

    /// As the router: a page's name, `next` or `previous` (going round), or a number from 1.
    fn show_page(&self, p: ActionsPageParams) -> Result<Value, RpcError> {
        let ActionsPageParams { device, page } = p;
        let mut actions = self.actions.borrow_mut();
        let current = actions.current_page(&device).map(str::to_owned);
        let pages = (actions.pages.get_mut(&device))
            .filter(|p| !p.pages.is_empty())
            .ok_or_else(|| invalid(format!("device `{device}` has no pages")))?;
        let n = pages.pages.len();
        let at = |name: &str| pages.pages.iter().position(|p| p == name);
        let now = current.as_deref().and_then(at).unwrap_or(0);
        let index = at(&page).or(match page.as_str() {
            "next" => Some((now + 1) % n),
            "previous" | "prev" => Some((now + n - 1) % n),
            number => (number.parse::<usize>().ok()).and_then(|i| i.checked_sub(1)),
        });
        let next = (index.and_then(|i| pages.pages.get(i)).cloned())
            .ok_or_else(|| invalid(format!("device `{device}` has no page `{page}`")))?;
        if current.as_ref() != Some(&next) {
            pages.current = Some(next);
            self.event(Event::ActionsChanged);
        }
        Ok(Value::Null)
    }

    /// The daemon is gone for a moment after a restart.
    fn restart_after(
        &self,
        method: &str,
        answer: Result<Value, RpcError>,
    ) -> Result<Value, RpcError> {
        if method == ogm_store_api::RESTART && answer.is_ok() {
            self.connection(Connection::Disconnected("The daemon restarts.".into()));
            self.connection(Connection::Demo);
        }
        answer
    }

    fn extension(&self, extension: &str, method: &str, p: Value) -> Result<Value, RpcError> {
        if let (Some(mixer), mixer_model::PLUGIN_ID) = (&self.mixer, extension) {
            let answer = mixer.borrow_mut().call(method, p);
            self.mixer_changed();
            return answer;
        }
        if extension == ogm_store_api::SERVICE {
            return self.restart_after(method, self.store.borrow_mut().call(method, p));
        }
        if (extension, method) == ("example", "page") && !self.plugins.is_empty() {
            return Ok(json!({ "message": "The mock has no plugin settings pages." }));
        }
        let text = format!("no extension `{extension}`");
        Err(RpcError::new(RpcError::NOT_FOUND, text))
    }
}

/// The readings of a device, each a little beside the recorded one, so that a page looks
/// alive. The same for the same `read`, as screenshots must be.
fn drifted(d: &MockDevice, read: u32) -> Values {
    let fixed = |key: &str| {
        let fixed = ["total", "profile", "count", "uptime", "revision", "world"];
        fixed.iter().any(|word| key.contains(word))
    };
    let mut state = d.state.clone();
    let drifts = |f: &&Field| d.info.plugin != mixer_model::PLUGIN_ID && !fixed(&f.key);
    for (n, f) in d.descriptor.state.iter().filter(drifts).enumerate() {
        let Some(now) = state.get(&f.key).and_then(Value::as_f64) else {
            continue;
        };
        let wave = (f64::from(read) * 0.7 + n as f64).sin() * 0.02;
        let value = match &f.kind {
            Kind::Int { min, max, .. } => {
                let (min, max) = (*min as f64, *max as f64);
                let moved = now + wave * (max - min).min(100.0);
                json!(moved.clamp(min, max).round() as i64)
            }
            Kind::Float { min, max, .. } => {
                let moved = now + wave * (max - min).min(100.0);
                json!((moved.clamp(*min, *max) * 10.0).round() / 10.0)
            }
            _ => continue,
        };
        state.insert(f.key.clone(), value);
    }
    state
}

fn unknown_device(id: &DeviceId) -> RpcError {
    RpcError::new(RpcError::UNKNOWN_DEVICE, format!("unknown device `{id}`"))
}

fn invalid(text: impl Into<String>) -> RpcError {
    RpcError::new(RpcError::VALIDATION, text)
}

/// As the core reports what is wrong with which value.
fn rejected(text: &str, errors: &[ValidationError]) -> RpcError {
    let list = errors
        .iter()
        .map(|e| json!({ "path": e.path, "reason": e.reason }));
    invalid(text).with_data(list.collect())
}

fn denied() -> RpcError {
    let text = "this needs an administrator or the user at the console";
    RpcError::new(RpcError::PERMISSION_DENIED, text)
}

impl Backend for MockBackend {
    /// Takes back what the user does not confirm in time, as a device does.
    fn start_clock(self: Rc<Self>, cx: &App) {
        let (tx, mut started) = unbounded();
        self.clock.replace(Some(tx));
        let mock = Rc::downgrade(&self);
        let timers = cx.background_executor().clone();
        cx.spawn(async move |_| {
            let mut started_now = started.next().await;
            while started_now.is_some() {
                let time = timers.timer(Duration::from_secs(PROBATION.into()));
                match select(time, started.next()).await {
                    Either::Left(_) => {
                        let Some(mock) = mock.upgrade() else { return };
                        mock.take_back();
                        started_now = started.next().await;
                    }
                    // Another change: its own time counts.
                    Either::Right((next, _)) => started_now = next,
                }
            }
        })
        .detach();
    }

    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> LocalBoxFuture<'static, Result<Value, RpcError>> {
        let name = match (method, params.get("extension"), params.get("method")) {
            ("extension.call", Some(Value::String(e)), Some(Value::String(m))) => {
                format!("{e}/{m}")
            }
            _ => method.to_owned(),
        };
        let failure = self.failures.borrow_mut().remove(&name);
        self.calls.borrow_mut().push((name, params.clone()));
        let answer = failure.map_or_else(|| self.answer(method, params), Err);
        futures::future::ready(answer).boxed_local()
    }

    fn updates(&self) -> UnboundedReceiver<Update> {
        self.updates
            .borrow_mut()
            .take()
            .unwrap_or_else(|| unbounded().1)
    }
}
