// SPDX-License-Identifier: MIT
//! The built-in actions: an action provider (manifest kind `actions`, docs/ACTIONS.md),
//! a loadable library or linked into the program.
//!
//! Types ([`types`]): desktop actions (keys, text, media, command, URL) performed through
//! the host's desktop (`host.desktop.perform`, on the Windows service the user's
//! `ogm agent`), open / focus / close a program, several actions in a row, a toggle, what a
//! media player plays, a clock, a timer, a counter, device readings, the computer's load,
//! go to page, change a device setting, run a device action, a label/image, and a group of
//! keys with one slot per key. The router (in the core) owns instances,
//! links and pages; this provider only reacts to `attached`, `pulse` and `button`, draws
//! faces on screen attachments (at each attachment's size, nothing without one) and
//! flashes status lights.

mod clock;
mod face;
mod live;
mod state;
pub mod types;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ogm_plugin_api::{
    API_VERSION, DeviceId, Event, PluginError, PluginKind, PluginManifest, Value, Values,
};
use ogm_plugin_sdk::actions::{
    ActionHost, ActionProvider, ActionType, AppInfo, AppRef, AppState, Attached, Attachment,
    AttachmentCaps, Button, DesktopAction, DesktopQuery, ExtensionInit, LightValue, NowPlaying,
    PlayerCommand, PortRef, Pulse,
};
use ogm_plugin_sdk::schema::Rgba;

use face::{Face, Mark};
use live::{Load, Reading, Sampler};
use state::{Memory, Phase, Timers};
use tokio::sync::Notify;
use types::ids;

pub const PLUGIN_ID: &str = "actions";

/// Most repetitions run for one pulse (a dial turned fast).
const MAX_REPEAT: u32 = 10;
/// How long a status light shows the result.
const FLASH: Duration = Duration::from_millis(400);
/// How often shown programs are looked at.
const APP_POLL: Duration = Duration::from_secs(1);
/// How often the list of installed programs is read again; sooner while it is empty (the
/// user's `ogm agent` may not be there yet).
const APP_RESCAN: Duration = Duration::from_secs(60);
const APP_RETRY: Duration = Duration::from_secs(5);
/// How often media players are looked at, and how soon after they were controlled.
const PLAYER_POLL: Duration = Duration::from_secs(1);
const PLAYER_REACTS: Duration = Duration::from_millis(200);
/// How often shown device values and the computer's load are read.
const VALUE_POLL: Duration = Duration::from_secs(2);
/// Longest wait for a device's values.
const VALUE_TIMEOUT: Duration = Duration::from_secs(3);
/// How often the values that devices offer are looked at again.
const READINGS_RESCAN: Duration = Duration::from_secs(30);
/// How often running timers are looked at.
const TIMER_TICK: Duration = Duration::from_millis(200);
/// Counts and toggles are written this long after a change, with those that follow.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// Clocks tick this long after the second changed, never just before.
const CLOCK_MARGIN: Duration = Duration::from_millis(5);

/// The plugin's manifest: an action provider, for any platform.
pub fn manifest() -> PluginManifest {
    PluginManifest {
        id: PLUGIN_ID.into(),
        name: "Built-in actions".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        license: "MIT".into(),
        description:
            "Keys, text, media, commands, URLs, programs, multi actions, toggles, timers, \
                      clocks, device values, pages, device settings and labels"
                .into(),
        platforms: vec![],
        usb_ids: vec![],
        api_version: API_VERSION,
        kinds: vec![PluginKind::Actions],
    }
}

// The plugin library's entry point (docs/PLUGINS.md of ogm-sdk).
ogm_plugin_sdk::export_actions!(manifest(), |init: ExtensionInit| {
    Ok::<_, PluginError>(BuiltinActions::new(&init))
});

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A value typed in a setting: JSON if it parses, else the text.
fn loose_value(s: &str) -> Value {
    serde_json::from_str(s.trim()).unwrap_or_else(|_| Value::String(s.to_owned()))
}

/// An instance as the provider knows it (from its last `attached`).
struct Inst {
    action: String,
    settings: Value,
    attachments: Vec<Attachment>,
    /// What each screen attachment shows now (content hash), to skip identical redraws.
    shown: HashMap<String, u64>,
    /// Counts light flashes, so an older flash does not release a newer one.
    flashes: u64,
    /// `open_app`: the program's state as far as known.
    app: AppState,
    /// `open_app`: the state is on the screens and lights attached now.
    app_shown: bool,
    /// What the lights show by themselves now (not a flash); `None`: not set yet.
    light: Option<Option<LightValue>>,
}

impl Inst {
    /// Whether a screen or light shows the instance's state.
    fn is_shown(&self) -> bool {
        self.has_screen()
            || self
                .attachments
                .iter()
                .any(|a| matches!(a.caps, AttachmentCaps::Light(_)))
    }

    fn attachment(&self, id: &str) -> Option<&Attachment> {
        self.attachments.iter().find(|a| a.id == id)
    }

    fn has_screen(&self) -> bool {
        self.attachments
            .iter()
            .any(|a| matches!(a.caps, AttachmentCaps::Screen(_)))
    }

    /// The light attachments, of one slot (`Some`) or of the top-level ports.
    fn lights(&self, slot: Option<u32>) -> Vec<String> {
        self.attachments
            .iter()
            .filter(|a| matches!(a.caps, AttachmentCaps::Light(_)))
            .filter(|a| a.port.slot.as_ref().map(|s| s.index) == slot)
            .map(|a| a.id.clone())
            .collect()
    }
}

struct Shared {
    host: OnceLock<ActionHost>,
    instances: Mutex<HashMap<String, Inst>>,
    /// One per instance: draws of an instance happen one at a time.
    drawing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The installed programs, as last offered in [`ActionProvider::types`].
    apps: Mutex<Vec<AppInfo>>,
    /// Icons of programs by id (`""`: none).
    icons: Mutex<HashMap<String, String>>,
    /// Look at the shown programs now.
    apps_wake: Arc<Notify>,
    /// There may be a clock now.
    clock_wake: Arc<Notify>,
    /// Counts and toggles.
    memory: Memory,
    memory_wake: Arc<Notify>,
    timers: Timers,
    timer_wake: Arc<Notify>,
    /// The `sequence` instances that run now.
    sequences: Mutex<HashMap<String, tokio::task::AbortHandle>>,
    /// What players play and its cover, by the setting `player`.
    players: Mutex<HashMap<String, (Option<NowPlaying>, String)>>,
    player_wake: Arc<Notify>,
    /// What `device_value` can show, as last offered.
    readings: Mutex<Vec<Reading>>,
    readings_wake: Arc<Notify>,
    /// The values of the devices shown.
    values: Mutex<HashMap<DeviceId, Values>>,
    values_wake: Arc<Notify>,
    load: Mutex<Load>,
    load_wake: Arc<Notify>,
}

/// The built-in action provider.
pub struct BuiltinActions(Arc<Shared>);

impl BuiltinActions {
    /// Counts and toggles are kept in the data directory. The desktop comes again with the
    /// [`ActionHost`].
    pub fn new(init: &ExtensionInit) -> BuiltinActions {
        BuiltinActions(Arc::new(Shared {
            host: OnceLock::new(),
            instances: Mutex::new(HashMap::new()),
            drawing: Mutex::new(HashMap::new()),
            apps: Mutex::new(Vec::new()),
            icons: Mutex::new(HashMap::new()),
            apps_wake: Arc::new(Notify::new()),
            clock_wake: Arc::new(Notify::new()),
            memory: Memory::load(init.init.data_dir.clone()),
            memory_wake: Arc::new(Notify::new()),
            timers: Mutex::new(HashMap::new()),
            timer_wake: Arc::new(Notify::new()),
            sequences: Mutex::new(HashMap::new()),
            players: Mutex::new(HashMap::new()),
            player_wake: Arc::new(Notify::new()),
            readings: Mutex::new(Vec::new()),
            readings_wake: Arc::new(Notify::new()),
            values: Mutex::new(HashMap::new()),
            values_wake: Arc::new(Notify::new()),
            load: Mutex::new(Load::new()),
            load_wake: Arc::new(Notify::new()),
        }))
    }
}

impl Shared {
    fn host(&self) -> Option<&ActionHost> {
        self.host.get()
    }

    /// Redraw the screen attachments of `instance` whose content changed. Nothing is
    /// fetched or drawn when it has no screen attachment.
    async fn refresh(self: &Arc<Self>, instance: &str) {
        let Some(host) = self.host().cloned() else {
            return;
        };
        let gate = lock(&self.drawing)
            .entry(instance.to_owned())
            .or_default()
            .clone();
        let _turn = gate.lock().await;
        let (action, settings, screens, app) = {
            let instances = lock(&self.instances);
            let Some(inst) = instances.get(instance) else {
                return;
            };
            let screens: Vec<Attachment> = inst
                .attachments
                .iter()
                .filter(|a| matches!(a.caps, AttachmentCaps::Screen(_)))
                .cloned()
                .collect();
            (
                inst.action.clone(),
                inst.settings.clone(),
                screens,
                inst.app,
            )
        };
        if screens.is_empty() {
            return;
        }
        for att in screens {
            let AttachmentCaps::Screen(caps) = &att.caps else {
                continue;
            };
            let face = self
                .face(&host, instance, &action, &settings, &att, app)
                .await;
            let hash = face.hash(caps);
            let known = lock(&self.instances)
                .get(instance)
                .and_then(|i| i.shown.get(&att.id).copied());
            if known == Some(hash) {
                continue;
            }
            let caps = caps.clone();
            let image = tokio::task::spawn_blocking(move || face.render(&caps))
                .await
                .unwrap_or_default();
            // Only while the attachment is still there.
            let mut instances = lock(&self.instances);
            let Some(inst) = instances.get_mut(instance) else {
                return;
            };
            if inst.attachment(&att.id).is_none() {
                continue;
            }
            inst.shown.insert(att.id.clone(), hash);
            host.draw(instance, &att.id, Some(image));
        }
    }

    fn spawn_refresh(self: &Arc<Self>, instance: String) {
        let me = self.clone();
        tokio::spawn(async move { me.refresh(&instance).await });
    }

    /// What a screen attachment of an instance shows.
    async fn face(
        &self,
        host: &ActionHost,
        instance: &str,
        action: &str,
        s: &Value,
        att: &Attachment,
        app: AppState,
    ) -> Face {
        let mut face = Face::from_settings(s);
        match action {
            ids::PAGE if face.label.is_empty() => {
                // The page the device shows now.
                let device = target_device(s, &att.device);
                if let Some(api) = host.api()
                    && let Ok(doc) = api.actions_get().await
                {
                    face.label = doc.current_page(&device).unwrap_or_default().to_owned();
                }
            }
            ids::DEVICE_SET => {
                let path = str_of(s, "path");
                let device = DeviceId::from_raw(str_of(s, "device"));
                let current = match host.api() {
                    Some(api) if !path.is_empty() => api
                        .get(&device, &[path.to_owned()])
                        .await
                        .ok()
                        .and_then(|v| v.get(path).cloned()),
                    _ => None,
                };
                let value = current.map(|v| match v {
                    Value::String(s) => s,
                    v => v.to_string(),
                });
                face.label = match (face.label.is_empty(), value) {
                    (_, None) => face.label,
                    (true, Some(v)) => v,
                    (false, Some(v)) => format!("{}\n{v}", face.label),
                };
            }
            ids::MULTI => {
                let index = att.port.slot.as_ref().map_or(0, |s| s.index as usize);
                face = Face::from_settings(&s["keys"][index]);
            }
            ids::DISPLAY => face.animate = true,
            ids::OPEN_APP => self.app_face(host, s, app, &mut face).await,
            ids::CLOCK => {
                (face.headline, face.label) =
                    clock::text(s, jiff::Timestamp::now(), jiff::tz::TimeZone::system());
            }
            ids::TOGGLE => {
                let kept = self.memory.get(instance);
                face = Face::from_settings(&s[state::toggled(kept.as_ref())]);
            }
            ids::COUNTER => {
                face.headline = state::count(self.memory.get(instance).as_ref(), s).to_string();
            }
            ids::TIMER => self.timer_face(instance, s, &mut face),
            ids::NOW_PLAYING => self.player_face(s, &mut face),
            ids::DEVICE_VALUE => self.value_face(s, &mut face),
            ids::SYSTEM_MONITOR => {
                let (name, text, graph) = live::load_text(str_of(s, "show"), &lock(&self.load));
                face.headline = text;
                if s["graph"] != false {
                    face.graph = graph;
                }
                if face.label.is_empty() {
                    face.label = name.into();
                }
            }
            _ => {}
        }
        face
    }

    fn timer_face(&self, instance: &str, s: &Value, face: &mut Face) {
        let now = now_ms();
        let timer = lock(&self.timers)
            .get(instance)
            .copied()
            .unwrap_or_default();
        (face.headline, face.bar) = timer.show(s, now);
        match timer.phase(s, now) {
            Phase::Paused if face.label.is_empty() => face.label = "Paused".into(),
            Phase::Done if blink(now) => face.color = "#c01818".into(),
            _ => {}
        }
    }

    fn player_face(&self, s: &Value, face: &mut Face) {
        let known = lock(&self.players).get(str_of(s, "player").trim()).cloned();
        // Not looked yet: blank for a moment.
        let Some((now, art)) = known else { return };
        let Some(now) = now else {
            face.label = "Nothing playing".into();
            return;
        };
        face.mark = Some(if now.playing {
            Mark::Focused
        } else {
            Mark::Running
        });
        face.image = art;
        // Without a cover the title is all there is to show.
        if s["show_title"] != false || face.image.is_empty() {
            let lines = [now.title.as_str(), now.artist.as_str()];
            let lines: Vec<&str> = lines.into_iter().filter(|l| !l.is_empty()).collect();
            face.label = if lines.is_empty() {
                now.player
            } else {
                lines.join("\n")
            };
        }
    }

    fn value_face(&self, s: &Value, face: &mut Face) {
        let reading = str_of(s, "reading").trim();
        let Some((device, key)) = live::split(reading) else {
            face.label = "No value".into();
            return;
        };
        let field = lock(&self.readings)
            .iter()
            .find(|r| r.device == device && r.field.key == key)
            .map(|r| r.field.clone());
        let value = lock(&self.values)
            .get(&device)
            .and_then(|v| v.get(key).cloned())
            .unwrap_or(Value::Null);
        (face.headline, face.bar) = live::format(field.as_ref().map(|f| &f.kind), &value);
        if face.label.is_empty() {
            face.label = field.map_or_else(|| key.to_owned(), |f| f.label.to_string());
        }
    }

    /// What the lights of an instance show when nothing flashes.
    fn resting_light(&self, id: &str, inst: &Inst) -> Option<LightValue> {
        let on = Rgba::rgb(0, 200, 60);
        let dim = Rgba::rgb(0, 60, 18);
        let color = match inst.action.as_str() {
            ids::OPEN_APP if inst.app.focused => on,
            ids::OPEN_APP if inst.app.running => dim,
            ids::TOGGLE if state::toggled(self.memory.get(id).as_ref()) == "second" => on,
            ids::NOW_PLAYING => {
                let players = lock(&self.players);
                let known = players.get(str_of(&inst.settings, "player").trim());
                match known.and_then(|(now, _)| now.as_ref()) {
                    Some(now) if now.playing => on,
                    _ => return None,
                }
            }
            ids::TIMER => {
                let now = now_ms();
                let timer = lock(&self.timers).get(id).copied().unwrap_or_default();
                match timer.phase(&inst.settings, now) {
                    Phase::Running => dim,
                    Phase::Done if blink(now) => Rgba::rgb(230, 20, 20),
                    _ => return None,
                }
            }
            ids::SEQUENCE if lock(&self.sequences).contains_key(id) => Rgba::rgb(255, 255, 255),
            _ => return None,
        };
        Some(LightValue::Color(color))
    }

    /// Show an instance's state on its lights (if it changed) and screens.
    fn show(self: &Arc<Self>, instance: &str) {
        self.show_light(instance);
        self.spawn_refresh(instance.to_owned());
    }

    fn show_light(&self, instance: &str) {
        let Some(host) = self.host() else { return };
        let (lights, value) = {
            let mut all = lock(&self.instances);
            let Some(inst) = all.get_mut(instance) else {
                return;
            };
            let value = self.resting_light(instance, inst);
            if inst.light == Some(value) {
                return;
            }
            inst.light = Some(value);
            (inst.lights(None), value)
        };
        for l in &lights {
            host.light(instance, l, value);
        }
    }

    /// The instances of `action` that something shows, with their settings.
    fn shown(&self, action: &str) -> Vec<(String, Value)> {
        lock(&self.instances)
            .iter()
            .filter(|(_, i)| i.action == action && i.is_shown())
            .map(|(id, i)| (id.clone(), i.settings.clone()))
            .collect()
    }

    /// The program's icon and name where the settings give none, and whether it runs.
    async fn app_face(&self, host: &ActionHost, s: &Value, app: AppState, face: &mut Face) {
        let program = app_ref(s);
        if face.label.is_empty() && s["show_name"] != false {
            let name = lock(&self.apps)
                .iter()
                .find(|a| a.id == program.id)
                .map(|a| a.name.clone());
            face.label = match name {
                Some(n) => n,
                None if program.is_empty() => "No program".into(),
                None if program.id.is_empty() => program.command.clone(),
                None => program.id.clone(),
            };
        }
        if face.image.is_empty() && !program.id.is_empty() {
            face.image = self.icon(host, &program.id).await;
        }
        face.mark = match app {
            AppState { focused: true, .. } => Some(Mark::Focused),
            AppState { running: true, .. } => Some(Mark::Running),
            _ => None,
        };
    }

    async fn icon(&self, host: &ActionHost, id: &str) -> String {
        if let Some(icon) = lock(&self.icons).get(id) {
            return icon.clone();
        }
        let answer = host.desktop().query(DesktopQuery::AppIcon(id.into())).await;
        match answer {
            Ok(Value::String(icon)) => {
                lock(&self.icons).insert(id.to_owned(), icon.clone());
                icon
            }
            _ => String::new(),
        }
    }

    /// Ask the desktop for the installed programs. `true`: they changed.
    async fn read_apps(&self) -> bool {
        let Some(host) = self.host() else {
            return false;
        };
        let apps: Vec<AppInfo> = match host.desktop().query(DesktopQuery::Apps).await {
            Ok(v) => serde_json::from_value(v).unwrap_or_default(),
            Err(e) => {
                tracing::debug!("installed programs unknown: {e}");
                return false;
            }
        };
        let mut known = lock(&self.apps);
        if *known == apps {
            return false;
        }
        *known = apps;
        drop(known);
        // Newly installed programs bring icons.
        lock(&self.icons).retain(|_, icon| !icon.is_empty());
        true
    }

    /// Look at the programs that are shown and show what changed. `false`: none is shown.
    async fn show_apps(self: &Arc<Self>) -> bool {
        let (instances, apps): (Vec<String>, Vec<AppRef>) = lock(&self.instances)
            .iter()
            .filter(|(_, i)| i.action == ids::OPEN_APP && i.is_shown())
            .map(|(id, i)| (id.clone(), app_ref(&i.settings)))
            .unzip();
        let Some(host) = self.host().filter(|_| !instances.is_empty()) else {
            return false;
        };
        let query = DesktopQuery::AppStates(apps.clone());
        let states: Vec<AppState> = match host.desktop().query(query).await {
            Ok(v) => serde_json::from_value(v).unwrap_or_default(),
            Err(e) => {
                tracing::debug!("running programs unknown: {e}");
                vec![AppState::default(); apps.len()]
            }
        };
        for ((id, app), state) in instances.into_iter().zip(apps).zip(states) {
            {
                let mut all = lock(&self.instances);
                // The settings may have changed meanwhile.
                let Some(inst) = all.get_mut(&id).filter(|i| app_ref(&i.settings) == app) else {
                    continue;
                };
                if inst.app_shown && inst.app == state {
                    continue;
                }
                inst.app = state;
                inst.app_shown = true;
            }
            self.show(&id);
        }
        true
    }

    /// Follow the installed and the running programs, until the provider is dropped.
    async fn follow_apps(me: Weak<Self>, wake: Arc<Notify>) {
        let mut read = Instant::now();
        loop {
            let pause = {
                let Some(me) = me.upgrade() else { return };
                let shown = me.show_apps().await;
                let every = if lock(&me.apps).is_empty() {
                    APP_RETRY
                } else {
                    APP_RESCAN
                };
                if read.elapsed() >= every {
                    read = Instant::now();
                    if me.read_apps().await
                        && let Some(host) = me.host()
                    {
                        host.types_changed();
                    }
                }
                if shown { APP_POLL } else { APP_RETRY }
            };
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = wake.notified() => {}
            }
        }
    }

    /// Redraw clocks when the second changes, until the provider is dropped. (Faces that
    /// stay the same are not drawn again.)
    async fn follow_clock(me: Weak<Self>, wake: Arc<Notify>) {
        loop {
            let clocks: Vec<String> = {
                let Some(me) = me.upgrade() else { return };
                let clocks: Vec<String> = lock(&me.instances)
                    .iter()
                    .filter(|(_, i)| i.action == ids::CLOCK && i.has_screen())
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in &clocks {
                    me.refresh(id).await;
                }
                clocks
            };
            if clocks.is_empty() {
                // Now and then, to notice that the provider was dropped.
                tokio::select! {
                    () = tokio::time::sleep(APP_RESCAN) => {}
                    () = wake.notified() => {}
                }
            } else {
                let past = jiff::Timestamp::now().subsec_nanosecond().unsigned_abs();
                let rest = 1_000_000_000u32.saturating_sub(past);
                tokio::time::sleep(Duration::from_nanos(rest.into()) + CLOCK_MARGIN).await;
            }
        }
    }

    /// Follow the media players that are shown, until the provider is dropped.
    async fn follow_players(me: Weak<Self>, wake: Arc<Notify>) {
        loop {
            let pause = {
                let Some(me) = me.upgrade() else { return };
                let shown = me.shown(ids::NOW_PLAYING);
                let names: HashSet<String> = shown
                    .iter()
                    .map(|(_, s)| str_of(s, "player").trim().to_owned())
                    .collect();
                lock(&me.players).retain(|name, _| names.contains(name));
                for name in names {
                    me.read_player(&name).await;
                }
                for (id, _) in &shown {
                    me.show(id);
                }
                if shown.is_empty() {
                    APP_RESCAN
                } else {
                    PLAYER_POLL
                }
            };
            sleep_or(pause, &wake).await;
        }
    }

    async fn read_player(&self, name: &str) {
        let Some(host) = self.host() else { return };
        let answer = host
            .desktop()
            .query(DesktopQuery::NowPlaying(name.into()))
            .await;
        let now: Option<NowPlaying> = match answer {
            Ok(v) => serde_json::from_value(v).unwrap_or_default(),
            Err(e) => {
                tracing::debug!("what plays is unknown: {e}");
                None
            }
        };
        let key = |n: &Option<NowPlaying>| n.as_ref().map(|n| n.art.clone()).unwrap_or_default();
        let art = key(&now);
        let same = lock(&self.players)
            .get(name)
            .filter(|(old, _)| key(old) == art)
            .map(|(_, cover)| cover.clone());
        let cover = match same {
            Some(cover) => cover,
            None if art.is_empty() => String::new(),
            None => {
                let query = DesktopQuery::PlayerArt(name.into());
                match host.desktop().query(query).await {
                    Ok(Value::String(cover)) => cover,
                    _ => String::new(),
                }
            }
        };
        lock(&self.players).insert(name.to_owned(), (now, cover));
    }

    /// Read the device values that are shown, until the provider is dropped.
    async fn follow_values(me: Weak<Self>, wake: Arc<Notify>) {
        loop {
            let pause = {
                let Some(me) = me.upgrade() else { return };
                let shown = me.shown(ids::DEVICE_VALUE);
                let devices: HashSet<DeviceId> = shown
                    .iter()
                    .filter_map(|(_, s)| Some(live::split(str_of(s, "reading"))?.0))
                    .collect();
                lock(&me.values).retain(|d, _| devices.contains(d));
                if let Some(api) = me.host().and_then(ActionHost::api) {
                    for device in devices {
                        let read = tokio::time::timeout(VALUE_TIMEOUT, api.state(&device)).await;
                        // A device that went away has no values any more.
                        let values = read.ok().and_then(Result::ok).unwrap_or_default();
                        lock(&me.values).insert(device, values);
                    }
                }
                for (id, _) in &shown {
                    me.spawn_refresh(id.clone());
                }
                if shown.is_empty() {
                    APP_RESCAN
                } else {
                    VALUE_POLL
                }
            };
            sleep_or(pause, &wake).await;
        }
    }

    /// Follow which values the connected devices offer, until the provider is dropped.
    async fn follow_readings(me: Weak<Self>, wake: Arc<Notify>) {
        loop {
            {
                let Some(me) = me.upgrade() else { return };
                if let Some(host) = me.host()
                    && let Some(api) = host.api()
                {
                    let now = live::readings(&*api).await;
                    let changed = {
                        let mut known = lock(&me.readings);
                        let changed = *known != now;
                        *known = now;
                        changed
                    };
                    if changed {
                        host.types_changed();
                        for (id, _) in me.shown(ids::DEVICE_VALUE) {
                            me.spawn_refresh(id);
                        }
                    }
                }
            }
            sleep_or(READINGS_RESCAN, &wake).await;
            // Devices come in groups, and are opened a moment after they appear.
            tokio::time::sleep(FLASH).await;
        }
    }

    /// Measure the computer's load while it is shown, until the provider is dropped.
    async fn follow_load(me: Weak<Self>, wake: Arc<Notify>) {
        let mut sampler: Option<Sampler> = None;
        loop {
            let pause = {
                let Some(me) = me.upgrade() else { return };
                let shown = me.shown(ids::SYSTEM_MONITOR);
                match sampler.take() {
                    _ if shown.is_empty() => {
                        lock(&me.load).clear();
                        APP_RESCAN
                    }
                    None => {
                        sampler = tokio::task::spawn_blocking(Sampler::new).await.ok();
                        FLASH
                    }
                    Some(mut s) => {
                        let mut load = lock(&me.load).clone();
                        let done = tokio::task::spawn_blocking(move || {
                            s.sample(&mut load);
                            (s, load)
                        });
                        if let Ok((s, load)) = done.await {
                            *lock(&me.load) = load;
                            sampler = Some(s);
                        }
                        for (id, _) in shown {
                            me.spawn_refresh(id);
                        }
                        VALUE_POLL
                    }
                }
            };
            if sampler.is_some() {
                // Even intervals.
                tokio::time::sleep(pause).await;
            } else {
                sleep_or(pause, &wake).await;
            }
        }
    }

    /// Show running and finished timers, until the provider is dropped.
    async fn follow_timers(me: Weak<Self>, wake: Arc<Notify>) {
        loop {
            let pause = {
                let Some(me) = me.upgrade() else { return };
                let now = now_ms();
                let moving: Vec<String> = me
                    .shown(ids::TIMER)
                    .into_iter()
                    .filter(|(id, s)| {
                        let timer = lock(&me.timers).get(id).copied().unwrap_or_default();
                        matches!(timer.phase(s, now), Phase::Running | Phase::Done)
                    })
                    .map(|(id, _)| id)
                    .collect();
                for id in &moving {
                    me.show(id);
                }
                if moving.is_empty() {
                    APP_RESCAN
                } else {
                    TIMER_TICK
                }
            };
            sleep_or(pause, &wake).await;
        }
    }

    /// Write counts and toggles that changed, until the provider is dropped.
    async fn follow_memory(me: Weak<Self>, wake: Arc<Notify>) {
        loop {
            sleep_or(APP_RESCAN, &wake).await;
            tokio::time::sleep(SAVE_DELAY).await;
            let Some(me) = me.upgrade() else { return };
            let _ = tokio::task::spawn_blocking(move || me.memory.save()).await;
        }
    }

    /// Forget counts, toggles and timers of instances that were deleted (their ids may be
    /// used again).
    async fn forget_deleted(&self) {
        if self.memory.is_empty() && lock(&self.timers).is_empty() {
            return;
        }
        let Some(api) = self.host().and_then(ActionHost::api) else {
            return;
        };
        let Ok(doc) = api.actions_get().await else {
            return;
        };
        let action = |id: &str| {
            let instance = doc.instances.iter().find(|i| i.id == id)?;
            instance.action.strip_prefix(PLUGIN_ID)?.strip_prefix('/')
        };
        self.memory
            .retain(|id| action(id).is_some_and(state::remembers));
        lock(&self.timers).retain(|id, _| action(id) == Some(ids::TIMER));
        self.memory_wake.notify_one();
    }

    /// Count up or down, or start again.
    fn count(self: &Arc<Self>, instance: &str, settings: &Value, port: &str, times: u32) {
        let kept = self.memory.get(instance);
        let step = settings["step"].as_i64().unwrap_or(1) * i64::from(times.max(1));
        let count = state::count(kept.as_ref(), settings);
        let new = match port {
            "reset" => None,
            "subtract" => Some(count.saturating_sub(step)),
            _ => Some(count.saturating_add(step)),
        };
        self.memory
            .set(instance, new.map(|n| serde_json::json!({ "count": n })));
        self.memory_wake.notify_one();
        self.show(instance);
    }

    fn timer(self: &Arc<Self>, instance: &str, settings: &Value, port: &str, times: u32) {
        let now = now_ms();
        {
            let mut timers = lock(&self.timers);
            let timer = timers.entry(instance.to_owned()).or_default();
            match port {
                "reset" => *timer = state::Timer::default(),
                "more" => timer.adjust(settings, times.into(), now),
                "less" => timer.adjust(settings, -i64::from(times), now),
                _ => timer.press(settings, now),
            }
            if *timer == state::Timer::default() {
                timers.remove(instance);
            }
        }
        self.show(instance);
        self.timer_wake.notify_one();
    }

    /// Run the action of the state shown and change to the other; or only change.
    async fn toggle(
        self: &Arc<Self>,
        instance: &str,
        settings: &Value,
        port: &str,
        source: Option<&DeviceId>,
    ) -> Result<(), String> {
        let current = state::toggled(self.memory.get(instance).as_ref());
        if port != "switch" {
            let s = &settings[current];
            self.perform(str_of(s, "type"), s, "", source).await?;
        }
        let second = current == "first";
        self.memory.set(
            instance,
            second.then(|| serde_json::json!({ "second": true })),
        );
        self.memory_wake.notify_one();
        self.show(instance);
        Ok(())
    }

    /// Start a `sequence` (one at a time per instance), or stop it. It goes on when the
    /// instance is hidden: a step may change the page.
    fn sequence(
        self: &Arc<Self>,
        instance: &str,
        settings: &Value,
        port: &str,
        source: Option<DeviceId>,
    ) {
        if port == "stop" {
            if let Some(task) = lock(&self.sequences).remove(instance) {
                task.abort();
            }
            self.show_light(instance);
            return;
        }
        {
            let mut running = lock(&self.sequences);
            if running.contains_key(instance) {
                return;
            }
            let (me, id, settings) = (self.clone(), instance.to_owned(), settings.clone());
            let task = tokio::spawn(async move {
                let result = me.run_steps(&settings, source.as_ref()).await;
                lock(&me.sequences).remove(&id);
                if let Err(e) = &result {
                    tracing::warn!(instance = id, "multi action stopped: {e}");
                }
                // Known as released: the flash ends with it.
                if let Some(inst) = lock(&me.instances).get_mut(&id) {
                    inst.light = Some(None);
                }
                me.flash(&id, None, result.is_ok());
            });
            // The task ends by taking itself out, for which it needs the lock held here.
            running.insert(instance.to_owned(), task.abort_handle());
        }
        self.show_light(instance);
    }

    async fn run_steps(&self, settings: &Value, source: Option<&DeviceId>) -> Result<(), String> {
        for (i, s) in settings["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            self.perform(str_of(s, "type"), s, "", source)
                .await
                .map_err(|e| format!("step {}: {e}", i + 1))?;
            let wait = s["wait_ms"].as_u64().unwrap_or(0);
            if wait > 0 {
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
        }
        Ok(())
    }

    /// Show the result on the instance's status lights (of `slot`), then release them (or
    /// show again what they showed).
    fn flash(self: &Arc<Self>, instance: &str, slot: Option<u32>, ok: bool) {
        let Some(host) = self.host().cloned() else {
            return;
        };
        let (lights, n) = {
            let mut instances = lock(&self.instances);
            let Some(inst) = instances.get_mut(instance) else {
                return;
            };
            inst.flashes += 1;
            (inst.lights(slot), inst.flashes)
        };
        if lights.is_empty() {
            return;
        }
        let color = if ok {
            Rgba::rgb(0, 200, 60)
        } else {
            Rgba::rgb(230, 20, 20)
        };
        for l in &lights {
            host.light(instance, l, Some(LightValue::Color(color)));
        }
        let (me, instance) = (self.clone(), instance.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(FLASH).await;
            let after = lock(&me.instances)
                .get(&instance)
                .filter(|i| i.flashes == n)
                .map(|i| me.resting_light(&instance, i));
            if let Some(value) = after {
                for l in &lights {
                    host.light(&instance, l, value);
                }
            }
        });
    }

    /// Set or release the lights of a slot (held keys of `multi`).
    fn hold_light(&self, instance: &str, slot: Option<u32>, on: Option<Rgba>) {
        let Some(host) = self.host() else { return };
        let lights = {
            let mut instances = lock(&self.instances);
            let Some(inst) = instances.get_mut(instance) else {
                return;
            };
            inst.flashes += 1;
            inst.lights(slot)
        };
        for l in &lights {
            host.light(instance, l, on.map(LightValue::Color));
        }
    }

    /// Run the action of `instance` once, for an input on `port` from `attachment`.
    async fn run(
        self: &Arc<Self>,
        instance: &str,
        port: &PortRef,
        attachment: &str,
    ) -> Result<(), String> {
        let host = self.host().cloned().ok_or("not started")?;
        let (action, settings, source) = {
            let instances = lock(&self.instances);
            let inst = instances.get(instance).ok_or("not attached")?;
            (
                inst.action.clone(),
                inst.settings.clone(),
                inst.attachment(attachment).map(|a| a.device.clone()),
            )
        };
        let result = match action.as_str() {
            ids::MULTI => {
                let slot = port.slot.as_ref().map_or(0, |s| s.index);
                let s = &settings["keys"][slot as usize];
                match desktop_action(str_of(s, "action"), str_of(s, "value")) {
                    Some(a) => host.desktop().perform(a).await,
                    None => Ok(()),
                }
            }
            ids::TOGGLE => {
                self.toggle(instance, &settings, &port.port, source.as_ref())
                    .await
            }
            action => {
                self.perform(action, &settings, &port.port, source.as_ref())
                    .await
            }
        };
        if let Err(e) = &result {
            tracing::warn!(instance, action, "action failed: {e}");
        }
        if matches!(action.as_str(), ids::PAGE | ids::DEVICE_SET) {
            self.spawn_refresh(instance.to_owned());
        }
        result
    }

    /// Do what an action of type `action` with settings `s` does: for an input on `port`,
    /// or as part of another action (`port` empty: its main input). `source`: the device
    /// that was used.
    async fn perform(
        &self,
        action: &str,
        s: &Value,
        port: &str,
        source: Option<&DeviceId>,
    ) -> Result<(), String> {
        let host = self.host().ok_or("not started")?;
        match action {
            ids::PAGE => {
                let step = match port {
                    "next" => "next",
                    "previous" => "previous",
                    _ => str_of(s, "target"),
                };
                let device = match source {
                    Some(d) => target_device(s, d),
                    None => DeviceId::from_raw(str_of(s, "device")),
                };
                // Unset in a step: the default of the type.
                go_to_page(host, &device, if step.is_empty() { "next" } else { step }).await
            }
            ids::DEVICE_SET => device_set(host, s, port == "previous").await,
            ids::DEVICE_ACTION => device_action(host, s).await,
            ids::NOW_PLAYING => {
                let command = if port.is_empty() { "play_pause" } else { port };
                let done = host
                    .desktop()
                    .perform(DesktopAction::Player(PlayerCommand {
                        player: str_of(s, "player").trim().to_owned(),
                        command: command.to_owned(),
                    }))
                    .await;
                let wake = self.player_wake.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(PLAYER_REACTS).await;
                    wake.notify_one();
                });
                done
            }
            ids::OPEN_APP => {
                let app = app_ref(s);
                let done = host
                    .desktop()
                    .perform(if port == "close" {
                        DesktopAction::CloseApp(app)
                    } else {
                        DesktopAction::OpenApp(app)
                    })
                    .await;
                self.apps_wake.notify_one();
                done
            }
            other => {
                let value = types::DESKTOP
                    .iter()
                    .find(|(id, _)| *id == other)
                    .map(|(_, field)| match (other, str_of(s, field)) {
                        // Unset in a step: the default of the type.
                        (ids::MEDIA, "") => "play_pause",
                        (ids::SESSION, "") => "lock",
                        (_, v) => v,
                    });
                match value.and_then(|v| desktop_action(other, v)) {
                    Some(a) => host.desktop().perform(a).await,
                    None => Ok(()),
                }
            }
        }
    }

    /// Follow changes that faces show: device settings (`device_set`) and pages (`page`).
    async fn watch(self: Arc<Self>, mut rx: tokio::sync::mpsc::UnboundedReceiver<Event>) {
        while let Some(ev) = rx.recv().await {
            match &ev {
                Event::DeviceAdded { .. }
                | Event::DeviceRemoved { .. }
                | Event::DescriptorChanged { .. }
                | Event::ManagementChanged { .. } => {
                    self.readings_wake.notify_one();
                    self.values_wake.notify_one();
                }
                Event::ActionsChanged => self.forget_deleted().await,
                Event::StateChanged { device, values } => {
                    // Only devices that are shown are kept.
                    if let Some(known) = lock(&self.values).get_mut(device) {
                        known.extend(values.clone());
                    }
                }
                _ => {}
            }
            let affected: Vec<String> = {
                let instances = lock(&self.instances);
                instances
                    .iter()
                    .filter(|(_, i)| i.has_screen())
                    .filter(|(_, i)| match &ev {
                        Event::SettingsChanged { device, values, .. } => {
                            i.action == ids::DEVICE_SET
                                && str_of(&i.settings, "device") == device.as_str()
                                && values.contains_key(str_of(&i.settings, "path"))
                        }
                        Event::StateChanged { device, .. } => {
                            i.action == ids::DEVICE_VALUE
                                && live::split(str_of(&i.settings, "reading"))
                                    .is_some_and(|(d, _)| d == *device)
                        }
                        Event::ActionsChanged => {
                            i.action == ids::PAGE && str_of(&i.settings, "label").is_empty()
                        }
                        _ => false,
                    })
                    .map(|(id, _)| id.clone())
                    .collect()
            };
            for id in affected {
                self.spawn_refresh(id);
            }
        }
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// On in every other second.
fn blink(now: i64) -> bool {
    now / 1000 % 2 == 0
}

/// Wait for `pause`, or until woken.
async fn sleep_or(pause: Duration, wake: &Notify) {
    tokio::select! {
        () = tokio::time::sleep(pause) => {}
        () = wake.notified() => {}
    }
}

/// The device a `page` instance switches: its setting, else the device used.
fn target_device(settings: &Value, used: &DeviceId) -> DeviceId {
    match str_of(settings, "device").trim() {
        "" => used.clone(),
        d => DeviceId::from_raw(d),
    }
}

/// The program of an `open_app` instance.
fn app_ref(settings: &Value) -> AppRef {
    AppRef {
        id: str_of(settings, "app").trim().to_owned(),
        command: str_of(settings, "command").trim().to_owned(),
        window: str_of(settings, "window").trim().to_owned(),
    }
}

fn desktop_action(kind: &str, value: &str) -> Option<DesktopAction> {
    let trimmed = value.trim().to_owned();
    if kind != ids::TEXT && trimmed.is_empty() || kind == ids::TEXT && value.is_empty() {
        return None;
    }
    Some(match kind {
        ids::KEYS => DesktopAction::Keys(trimmed),
        ids::TEXT => DesktopAction::Text(value.to_owned()),
        ids::MEDIA => DesktopAction::Media(trimmed),
        ids::COMMAND => DesktopAction::Command(trimmed),
        ids::URL => DesktopAction::Url(trimmed),
        ids::SESSION => DesktopAction::Session(trimmed),
        _ => return None,
    })
}

/// Show the page `to` (`next`, `previous`, a name, a number from 1) on `device`.
async fn go_to_page(host: &ActionHost, device: &DeviceId, to: &str) -> Result<(), String> {
    let api = host.api().ok_or("core not running")?;
    let doc = api.actions_get().await.map_err(|e| e.message)?;
    let pages = doc
        .pages
        .get(device)
        .filter(|p| !p.pages.is_empty())
        .ok_or_else(|| format!("{device} has no pages"))?;
    let n = pages.pages.len();
    let current = pages
        .current()
        .and_then(|c| pages.pages.iter().position(|p| p == c))
        .unwrap_or(0);
    let to = to.trim();
    let index = match to {
        "next" => (current + 1) % n,
        "previous" | "prev" => (current + n - 1) % n,
        _ => match to.parse::<usize>() {
            Ok(i) if (1..=n).contains(&i) => i - 1,
            _ => pages
                .pages
                .iter()
                .position(|p| p.eq_ignore_ascii_case(to))
                .ok_or_else(|| format!("{device} has no page `{to}`"))?,
        },
    };
    api.actions_page(device, &pages.pages[index])
        .await
        .map_err(|e| e.message)
}

/// Set the next (or previous) of the configured values; one value is simply set.
async fn device_set(host: &ActionHost, s: &Value, back: bool) -> Result<(), String> {
    let api = host.api().ok_or("core not running")?;
    let device = DeviceId::from_raw(str_of(s, "device").trim());
    let path = str_of(s, "path").trim();
    if device.as_str().is_empty() || path.is_empty() {
        return Err("no device or setting chosen".into());
    }
    let options: Vec<Value> = s["values"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(loose_value)
        .collect();
    if options.is_empty() {
        return Err("no values".into());
    }
    let next = if options.len() > 1 {
        let current = api
            .get(&device, &[path.to_owned()])
            .await
            .map_err(|e| e.message)?
            .get(path)
            .cloned();
        let n = options.len();
        let i = match current.and_then(|c| options.iter().position(|o| *o == c)) {
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
            None => 0,
        };
        options[i].clone()
    } else {
        options[0].clone()
    };
    let mut v = Values::new();
    v.insert(path.to_owned(), next);
    let report = api.set(&device, &v, true).await.map_err(|e| e.message)?;
    match report.failed.first() {
        Some(f) => Err(format!("{}: {}", f.path, f.reason)),
        None => Ok(()),
    }
}

async fn device_action(host: &ActionHost, s: &Value) -> Result<(), String> {
    let api = host.api().ok_or("core not running")?;
    let device = DeviceId::from_raw(str_of(s, "device").trim());
    let action = str_of(s, "action").trim();
    if device.as_str().is_empty() || action.is_empty() {
        return Err("no device or action chosen".into());
    }
    let args = match str_of(s, "args").trim() {
        "" => Value::Null,
        a => serde_json::from_str(a).map_err(|e| format!("arguments are not JSON: {e}"))?,
    };
    api.action(&device, action, args)
        .await
        .map(|_| ())
        .map_err(|e| e.message)
}

#[async_trait]
impl ActionProvider for BuiltinActions {
    fn id(&self) -> &str {
        PLUGIN_ID
    }

    async fn start(&self, host: ActionHost) {
        let api = host.api();
        let _ = self.0.host.set(host);
        tokio::spawn(Shared::follow_apps(
            Arc::downgrade(&self.0),
            self.0.apps_wake.clone(),
        ));
        tokio::spawn(Shared::follow_clock(
            Arc::downgrade(&self.0),
            self.0.clock_wake.clone(),
        ));
        let me = || Arc::downgrade(&self.0);
        tokio::spawn(Shared::follow_players(me(), self.0.player_wake.clone()));
        tokio::spawn(Shared::follow_values(me(), self.0.values_wake.clone()));
        tokio::spawn(Shared::follow_readings(me(), self.0.readings_wake.clone()));
        tokio::spawn(Shared::follow_load(me(), self.0.load_wake.clone()));
        tokio::spawn(Shared::follow_timers(me(), self.0.timer_wake.clone()));
        tokio::spawn(Shared::follow_memory(me(), self.0.memory_wake.clone()));
        let Some(api) = api else { return };
        match api.subscribe().await {
            Ok(rx) => {
                tokio::spawn(self.0.clone().watch(rx));
            }
            Err(e) => tracing::warn!("built-in actions cannot follow changes: {}", e.message),
        }
    }

    async fn types(&self) -> Vec<ActionType> {
        // Bounded: the router waits for the types, and the list is read again later.
        let _ = tokio::time::timeout(APP_RETRY, self.0.read_apps()).await;
        let apps = lock(&self.0.apps).clone();
        let readings: Vec<_> = lock(&self.0.readings).iter().map(Reading::option).collect();
        types::all(&apps, &readings)
    }

    async fn attached(&self, a: Attached) {
        {
            let mut instances = lock(&self.0.instances);
            let ids: HashSet<&str> = a.attachments.iter().map(|x| x.id.as_str()).collect();
            let old = instances.remove(&a.instance);
            // A flash in progress still releases its lights.
            let flashes = old.as_ref().map_or(0, |o| o.flashes);
            // The same program: its state is still right, but not on new attachments.
            let app = old
                .as_ref()
                .filter(|o| o.action == a.action && app_ref(&o.settings) == app_ref(&a.settings))
                .map_or_else(AppState::default, |o| o.app);
            let shown = match old {
                // Attachments that stayed keep what they show; new or returning ones
                // (a page shown again) are drawn again.
                Some(old) if old.action == a.action => old
                    .shown
                    .into_iter()
                    .filter(|(id, _)| ids.contains(id.as_str()))
                    .collect(),
                _ => HashMap::new(),
            };
            instances.insert(
                a.instance.clone(),
                Inst {
                    action: a.action.clone(),
                    settings: a.settings.clone(),
                    attachments: a.attachments.clone(),
                    shown,
                    flashes,
                    app,
                    app_shown: false,
                    light: None,
                },
            );
        }
        match a.action.as_str() {
            ids::OPEN_APP => self.0.apps_wake.notify_one(),
            ids::CLOCK => self.0.clock_wake.notify_one(),
            ids::NOW_PLAYING => self.0.player_wake.notify_one(),
            ids::DEVICE_VALUE => self.0.values_wake.notify_one(),
            ids::SYSTEM_MONITOR => self.0.load_wake.notify_one(),
            ids::TIMER => self.0.timer_wake.notify_one(),
            _ => {}
        }
        if matches!(a.action.as_str(), ids::TOGGLE | ids::TIMER | ids::SEQUENCE) {
            self.0.show_light(&a.instance);
        }
        self.0.spawn_refresh(a.instance);
    }

    async fn detached(&self, instance: &str) {
        lock(&self.0.instances).remove(instance);
        lock(&self.0.drawing).remove(instance);
    }

    async fn pulse(&self, p: Pulse) {
        let Some((action, settings, source)) = lock(&self.0.instances).get(&p.instance).map(|i| {
            let source = i.attachment(&p.attachment).map(|a| a.device.clone());
            (i.action.clone(), i.settings.clone(), source)
        }) else {
            return;
        };
        let port = p.port.port.as_str();
        match action.as_str() {
            ids::COUNTER => return self.0.count(&p.instance, &settings, port, p.count),
            ids::TIMER => return self.0.timer(&p.instance, &settings, port, p.count),
            ids::SEQUENCE => return self.0.sequence(&p.instance, &settings, port, source),
            _ => {}
        }
        // A dial turned fast does these once.
        let times = match action.as_str() {
            ids::OPEN_APP | ids::TOGGLE | ids::NOW_PLAYING | ids::SESSION => 1,
            _ => MAX_REPEAT,
        };
        let mut result = Ok(());
        for _ in 0..p.count.clamp(1, times) {
            result = self.0.run(&p.instance, &p.port, &p.attachment).await;
            if result.is_err() {
                break;
            }
        }
        let slot = p.port.slot.as_ref().map(|s| s.index);
        // These lights show a state; only failures flash.
        let shows = matches!(
            action.as_str(),
            ids::OPEN_APP | ids::TOGGLE | ids::NOW_PLAYING
        );
        if !(shows && result.is_ok()) {
            self.0.flash(&p.instance, slot, result.is_ok());
        }
    }

    async fn button(&self, b: Button) {
        // Only `multi` takes down/up: the action runs on down, the slot's light shows
        // while the key is held.
        let slot = b.port.slot.as_ref().map(|s| s.index);
        if b.down {
            let color = {
                let instances = lock(&self.0.instances);
                instances.get(&b.instance).map(|i| {
                    let c = str_of(&i.settings["keys"][slot.unwrap_or(0) as usize], "color");
                    match face::parse_rgb(c) {
                        Some(c) if c != Rgba::rgb(0, 0, 0) => c,
                        _ => Rgba::rgb(255, 255, 255),
                    }
                })
            };
            self.0.hold_light(&b.instance, slot, color);
            let _ = self.0.run(&b.instance, &b.port, &b.attachment).await;
        } else {
            self.0.hold_light(&b.instance, slot, None);
        }
    }

    async fn stop(&self) {
        lock(&self.0.instances).clear();
        for (_, task) in lock(&self.0.sequences).drain() {
            task.abort();
        }
        let me = self.0.clone();
        let _ = tokio::task::spawn_blocking(move || me.memory.close()).await;
    }
}
