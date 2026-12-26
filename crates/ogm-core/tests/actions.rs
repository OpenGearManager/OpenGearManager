// SPDX-License-Identifier: MIT
//! The core with an actions router: `actions.toml`, the client API, providers linked in and
//! over the plugin protocol, and the cases of docs/ACTIONS.md "Done means" with fake devices:
//! a G-key's press and light; a deck key's screen; next / previous on mouse buttons with the
//! screen on a deck key and no press link.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use ogm_capabilities::controls::{ControlEvent, DRAW, DrawArgs, LIGHT, LightArgs};
use ogm_core::{Core, CoreOptions, CoreParts};
use ogm_platform::Paths;
use ogm_plugin_api::schema::{DeviceClass, Rgba};
use ogm_plugin_api::{
    API_VERSION, ApplyReport, Connection, Device, DeviceContext, DeviceDescriptor, DeviceId,
    DeviceInfo, Event, Plugin, PluginContext, PluginError, PluginKind, PluginManifest, Value,
    Values,
};
use ogm_plugin_host::PluginHost;
use ogm_protocol::actions::{
    ActionHost, ActionProvider, ActionType, ActionsDocument, Attached, AttachmentCaps,
    AutolinkRequest, Button, Control, DevicePages, Instance, LightCaps, LightValue, Link, PartKind,
    Port, PortRef, Pulse, RemoteActionProvider, ScreenCaps, attrs,
};
use ogm_protocol::api::{Api, ApiClient, ApiServer, Caller};
use ogm_protocol::desktop::{Desktop, DesktopAction};
use ogm_protocol::extension::{ExtensionInit, PluginParts};
use ogm_protocol::plugin::{PluginService, RemotePlugin};
use ogm_protocol::rpc::{Incoming, RpcError};
use serde_json::json;

// ---------------------------------------------------------------------------------------
// Fake devices: a deck (two keys with screens), a keyboard (a G-key with an rgb light) and a
// mouse (two buttons). Device actions are logged as `<model> draw <control> <image|->` and
// `<model> light <control> <color|level|->`.

#[derive(Default)]
struct Rig {
    log: Mutex<Vec<String>>,
    contexts: Mutex<HashMap<DeviceId, DeviceContext>>,
    /// Discover the `slow` device too; opening it takes 3 s.
    slow: AtomicBool,
    slow_opened: AtomicBool,
}

impl Rig {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }

    fn emit(&self, device: &DeviceId, ev: ControlEvent) {
        let ctx = self.contexts.lock().unwrap().get(device).cloned().unwrap();
        ctx.emit_input(ogm_actions_event(), ev.to_value());
    }

    fn press(&self, device: &DeviceId, control: &str) {
        self.emit(device, ControlEvent::press(control, true));
        self.emit(device, ControlEvent::press(control, false));
    }
}

fn ogm_actions_event() -> &'static str {
    ogm_capabilities::controls::EVENT
}

fn deck() -> DeviceId {
    DeviceId::new("fake", "deck", "1")
}

fn kb() -> DeviceId {
    DeviceId::new("fake", "kb", "1")
}

fn mouse() -> DeviceId {
    DeviceId::new("fake", "mouse", "1")
}

fn slow() -> DeviceId {
    DeviceId::new("fake", "slow", "1")
}

fn controls(id: &DeviceId) -> Vec<Control> {
    match id.as_str() {
        "fake:deck:1" => vec![
            Control::new("0", "Key 1")
                .press()
                .screen(ScreenCaps::new(72, 72)),
            Control::new("1", "Key 2")
                .press()
                .screen(ScreenCaps::new(72, 72)),
        ],
        "fake:kb:1" => vec![Control::new("g1", "G1").press().light(LightCaps::Rgb)],
        _ => vec![
            Control::new("b4", "Back").press(),
            Control::new("b5", "Forward").press(),
        ],
    }
}

fn info(id: &DeviceId) -> DeviceInfo {
    DeviceInfo {
        id: id.clone(),
        plugin: "fake".into(),
        model: id.as_str().split(':').nth(1).unwrap().into(),
        name: id.as_str().into(),
        vendor: "V".into(),
        class: DeviceClass::Other,
        serial: None,
        connection: Connection::Virtual,
    }
}

struct Fake(Arc<Rig>);

#[async_trait]
impl Plugin for Fake {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "fake".into(),
            name: "Fake".into(),
            version: "1".into(),
            license: "MIT".into(),
            description: String::new(),
            platforms: vec![],
            usb_ids: vec![],
            api_version: API_VERSION,
            kinds: vec![],
        }
    }

    async fn discover(&self, _: &PluginContext) -> ogm_plugin_api::Result<Vec<DeviceInfo>> {
        let mut ids = vec![deck(), kb(), mouse()];
        if self.0.slow.load(Ordering::SeqCst) {
            ids.push(slow());
        }
        Ok(ids.iter().map(info).collect())
    }

    async fn open(
        &self,
        info: &DeviceInfo,
        ctx: DeviceContext,
    ) -> ogm_plugin_api::Result<Box<dyn Device>> {
        if info.id == slow() {
            tokio::time::sleep(Duration::from_secs(3)).await;
            self.0.slow_opened.store(true, Ordering::SeqCst);
        }
        self.0.contexts.lock().unwrap().insert(info.id.clone(), ctx);
        Ok(Box::new(FakeDevice {
            info: info.clone(),
            rig: self.0.clone(),
        }))
    }
}

struct FakeDevice {
    info: DeviceInfo,
    rig: Arc<Rig>,
}

#[async_trait]
impl Device for FakeDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn descriptor(&self) -> DeviceDescriptor {
        let controls = controls(&self.info.id);
        let (capability, events, actions) = ogm_capabilities::parts::controls(&controls);
        DeviceDescriptor {
            controls,
            capabilities: vec![capability],
            events,
            actions,
            ..Default::default()
        }
    }

    async fn get(&self, _: &[String]) -> ogm_plugin_api::Result<Values> {
        Ok(Values::new())
    }

    async fn apply(&self, changes: &Values) -> ogm_plugin_api::Result<ApplyReport> {
        Ok(ApplyReport {
            applied: changes.keys().cloned().collect(),
            ..Default::default()
        })
    }

    async fn invoke(&self, action: &str, args: Value) -> ogm_plugin_api::Result<Value> {
        let line = match action {
            DRAW => {
                let a: DrawArgs = serde_json::from_value(args).unwrap();
                format!("draw {} {}", a.control, a.image().unwrap_or("-"))
            }
            LIGHT => {
                let a: LightArgs = serde_json::from_value(args).unwrap();
                let v = match a.value().unwrap() {
                    Some(LightValue::Color(c)) => c.to_string(),
                    Some(LightValue::Level(l)) => format!("level {l}"),
                    None => "-".into(),
                };
                format!("light {} {v}", a.control)
            }
            other => return Err(PluginError::UnknownAction(other.into())),
        };
        self.rig
            .log
            .lock()
            .unwrap()
            .push(format!("{} {line}", self.info.model));
        Ok(Value::Null)
    }

    async fn read_state(&self) -> ogm_plugin_api::Result<Values> {
        Ok(Values::new())
    }
}

// ---------------------------------------------------------------------------------------
// A provider: `emote` draws `<instance>-<n>` on its screens (n moves with next / prev) and
// lights its status red on `send`.

fn emote() -> ActionType {
    ActionType::new("emote", "Emote")
        .port(
            Port::input("send", "Send")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(Port::input("next", "Next").attr(attrs::DIAL_RIGHT))
        .port(Port::input("prev", "Previous").attr(attrs::DIAL_LEFT))
        .port(Port::screen("emote", "Emote").attr(attrs::DEFAULT))
        .port(Port::light("status", "Status").attr(attrs::RGB).optional())
}

#[derive(Default)]
struct Demo {
    host: OnceLock<ActionHost>,
    log: Mutex<Vec<String>>,
    attached: Mutex<HashMap<String, Attached>>,
    counts: Mutex<HashMap<String, i64>>,
}

impl Demo {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn redraw(&self, instance: &str) {
        let n = *self.counts.lock().unwrap().get(instance).unwrap_or(&0);
        let Some(a) = self.attached.lock().unwrap().get(instance).cloned() else {
            return;
        };
        for att in &a.attachments {
            if matches!(att.caps, AttachmentCaps::Screen(_)) {
                self.host
                    .get()
                    .unwrap()
                    .draw(instance, &att.id, Some(format!("{instance}-{n}")));
            }
        }
    }
}

#[async_trait]
impl ActionProvider for Demo {
    fn id(&self) -> &str {
        "demo"
    }

    async fn start(&self, host: ActionHost) {
        let _ = self.host.set(host);
    }

    async fn types(&self) -> Vec<ActionType> {
        vec![emote()]
    }

    async fn attached(&self, a: Attached) {
        let ports: Vec<String> = a.attachments.iter().map(|x| x.port.to_string()).collect();
        self.log
            .lock()
            .unwrap()
            .push(format!("attached {} {}", a.instance, ports.join(",")));
        let instance = a.instance.clone();
        self.attached.lock().unwrap().insert(instance.clone(), a);
        self.redraw(&instance);
    }

    async fn detached(&self, instance: &str) {
        self.log
            .lock()
            .unwrap()
            .push(format!("detached {instance}"));
        self.attached.lock().unwrap().remove(instance);
    }

    async fn pulse(&self, p: Pulse) {
        self.log.lock().unwrap().push(format!(
            "pulse {} {} {} {}",
            p.instance, p.port, p.gesture, p.count
        ));
        let step = match p.port.port.as_str() {
            "next" => 1,
            "prev" => -1,
            _ => {
                let a = self.attached.lock().unwrap().get(&p.instance).cloned();
                for att in a.iter().flat_map(|a| &a.attachments) {
                    if matches!(att.caps, AttachmentCaps::Light(_)) {
                        let red = LightValue::Color(Rgba::rgb(255, 0, 0));
                        self.host
                            .get()
                            .unwrap()
                            .light(&p.instance, &att.id, Some(red));
                    }
                }
                return;
            }
        };
        *self
            .counts
            .lock()
            .unwrap()
            .entry(p.instance.clone())
            .or_default() += step * i64::from(p.count);
        self.redraw(&p.instance);
    }

    async fn button(&self, b: Button) {
        self.log
            .lock()
            .unwrap()
            .push(format!("button {} {} {}", b.instance, b.port, b.down));
    }

    async fn stop(&self) {
        self.log.lock().unwrap().push("stop".into());
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "echo" => Ok(params),
            other => Err(format!("unknown method `{other}`")),
        }
    }
}

struct NoDesktop;

#[async_trait]
impl Desktop for NoDesktop {
    async fn perform(&self, _: DesktopAction) -> Result<(), String> {
        Ok(())
    }
}

/// `provider` served over separate messages, as a plugin library's is, and the core's side.
async fn remote(provider: Arc<Demo>) -> Arc<dyn ActionProvider> {
    remote_with_link(provider).await.0
}

/// [`remote`], and the core side's end of the connection (closing it is what a proxy
/// library does when its process dies).
async fn remote_with_link(provider: Arc<Demo>) -> (Arc<dyn ActionProvider>, Arc<Incoming>) {
    let manifest = PluginManifest {
        id: "demo".into(),
        name: "Demo actions".into(),
        version: "1".into(),
        license: "MIT".into(),
        description: String::new(),
        platforms: vec![],
        usb_ids: vec![],
        api_version: API_VERSION,
        kinds: vec![PluginKind::Actions],
    };
    let service = PluginService::with_parts(manifest.clone(), move |_: ExtensionInit| {
        Ok(PluginParts {
            actions: Some(provider.clone()),
            ..PluginParts::default()
        })
    });
    let to_host: Arc<OnceLock<ForwardTo>> = Arc::default();
    let host = to_host.clone();
    let (_peer, to_plugin, serving) =
        service.start_messages(move |m| host.get().map(|i| i.push(m)).is_some());
    tokio::spawn(serving);
    let (mut plugin, incoming) = RemotePlugin::over_messages(manifest, move |m| {
        to_plugin.push(m);
        true
    });
    let incoming = Arc::new(incoming);
    let _ = to_host.set(ForwardTo(incoming.clone()));
    plugin.init(Default::default()).await.unwrap();
    let provider = Arc::new(RemoteActionProvider::new(
        Arc::new(plugin),
        Arc::new(NoDesktop),
    ));
    (provider, incoming)
}

struct ForwardTo(Arc<Incoming>);

impl ForwardTo {
    fn push(&self, m: Vec<u8>) {
        self.0.push(m);
    }
}

// ---------------------------------------------------------------------------------------

fn paths(name: &str) -> Paths {
    let base = std::env::temp_dir().join(format!("ogm-actions-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        "[devices]\nmanaged = [\"fake:deck:1\", \"fake:kb:1\", \"fake:mouse:1\", \"fake:slow:1\"]\n",
    )
    .unwrap();
    paths
}

fn core(paths: &Paths, rig: &Arc<Rig>, provider: Arc<dyn ActionProvider>) -> Arc<Core> {
    let mut host = PluginHost::new();
    host.register(Arc::new(Fake(rig.clone()))).unwrap();
    Core::with_parts(
        host,
        CoreOptions {
            paths: paths.clone(),
            mode: "test".into(),
        },
        CoreParts {
            providers: vec![provider],
            desktop: Some(Arc::new(NoDesktop)),
            ..CoreParts::default()
        },
    )
}

async fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

fn link(instance: &str, port: &str, device: DeviceId, control: &str, part: PartKind) -> Link {
    Link::new(instance, PortRef::new(port), device, control, part)
}

/// The three cases, with the provider behind the plugin protocol.
#[tokio::test(flavor = "multi_thread")]
async fn press_light_screen_and_cross_device_links() {
    let paths = paths("cases");
    let rig = Arc::new(Rig::default());
    let demo = Arc::new(Demo::default());
    let core = core(&paths, &rig, remote(demo.clone()).await);
    let warnings = core.start().await;
    assert!(warnings.is_empty(), "{warnings:?}");
    let types = core.actions_types().await.unwrap();
    assert_eq!(types[0].provider, "demo");
    assert_eq!(types[0].types, vec![emote()]);

    let doc = ActionsDocument {
        instances: vec![
            Instance::new("g", "demo/emote"),
            Instance::new("d", "demo/emote"),
            Instance::new("n", "demo/emote"),
        ],
        links: vec![
            // 1. A G-key: press and light.
            link("g", "send", kb(), "g1", PartKind::Press),
            link("g", "status", kb(), "g1", PartKind::Light),
            // 2. A deck key with a screen.
            link("d", "send", deck(), "0", PartKind::Press),
            link("d", "emote", deck(), "0", PartKind::Screen),
            // 3. Next / previous on the mouse, the screen on the deck, no press link.
            link("n", "next", mouse(), "b5", PartKind::Press),
            link("n", "prev", mouse(), "b4", PartKind::Press),
            link("n", "emote", deck(), "1", PartKind::Screen),
        ],
        ..Default::default()
    };
    core.actions_set(&doc).await.unwrap();
    eventually("the screens drawn", || {
        let log = rig.log();
        log.contains(&"deck draw 0 d-0".to_string()) && log.contains(&"deck draw 1 n-0".to_string())
    })
    .await;
    let mut attached: Vec<String> = demo
        .log()
        .into_iter()
        .filter(|l| l.starts_with("attached"))
        .collect();
    attached.sort();
    assert_eq!(
        attached,
        vec![
            "attached d send,emote",
            "attached g send,status",
            "attached n next,prev,emote",
        ]
    );
    rig.take();

    // 1. The G-key's press lights it.
    rig.press(&kb(), "g1");
    eventually("the G-key lit", || {
        rig.log().contains(&"kb light g1 #ff0000".to_string())
    })
    .await;

    // 3. The mouse turns the picture on the deck's other key.
    rig.press(&mouse(), "b5");
    rig.press(&mouse(), "b5");
    eventually("next drawn", || {
        rig.log().contains(&"deck draw 1 n-2".to_string())
    })
    .await;
    rig.press(&mouse(), "b4");
    eventually("prev drawn", || {
        rig.log().contains(&"deck draw 1 n-1".to_string())
    })
    .await;
    assert!(
        demo.log().contains(&"pulse n next press 1".to_string()),
        "{:?}",
        demo.log()
    );
    // The deck key's press reaches `d`.
    rig.press(&deck(), "0");
    eventually("the deck key's press", || {
        demo.log().contains(&"pulse d send press 1".to_string())
    })
    .await;

    // Settings components reach the provider through `extension.call`.
    assert_eq!(
        core.extension_call("demo", "echo", json!([1]))
            .await
            .unwrap(),
        json!([1])
    );

    // Shutdown: detached, screens cleared, light released, provider stopped.
    rig.take();
    assert!(core.shutdown(Duration::from_secs(4)).await.is_empty());
    let mut out = rig.take();
    out.sort();
    assert_eq!(out, vec!["deck draw 0 -", "deck draw 1 -", "kb light g1 -"]);
    eventually("the provider stopped", || {
        demo.log().last().map(String::as_str) == Some("stop")
    })
    .await;
    let detached = demo
        .log()
        .iter()
        .filter(|l| l.starts_with("detached"))
        .count();
    assert_eq!(detached, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn actions_toml_and_api() {
    let paths = paths("toml");
    let rig = Arc::new(Rig::default());
    let demo = Arc::new(Demo::default());
    // An old device file with pages: ignored, one warning.
    let devices = paths.config_dir.join("devices");
    std::fs::create_dir_all(&devices).unwrap();
    std::fs::write(
        devices.join("fake_deck_1.toml"),
        "[pages]\nlist = []\n[bindings]\nkeys = {}\n",
    )
    .unwrap();
    let core = core(&paths, &rig, demo.clone());
    let warnings = core.start().await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("no longer used"), "{warnings:?}");
    assert!(
        core.reload_config().await.unwrap().is_empty(),
        "warned once"
    );

    let mut events = core.subscribe().await.unwrap();
    let mut pages = std::collections::BTreeMap::new();
    pages.insert(
        deck(),
        DevicePages {
            pages: vec!["Main".into(), "Media".into()],
            current: None,
        },
    );
    let mut inst = Instance::new("d", "demo/emote");
    inst.name = Some("Party".into());
    inst.settings = json!({"emote": "wave", "nested": {"a": [1, 2], "b": null}});
    let doc = ActionsDocument {
        instances: vec![inst],
        links: vec![
            link("d", "emote", deck(), "0", PartKind::Screen).page("Media"),
            Link {
                hold_ms: Some(900),
                ..link("d", "send", deck(), "0", PartKind::Press).gesture("hold")
            },
        ],
        pages,
        ..Default::default()
    };
    core.actions_set(&doc).await.unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Event::ActionsChanged) = events.recv().await {
                return;
            }
        }
    })
    .await;
    assert!(ev.is_ok(), "ActionsChanged");

    // Saved; `null` has no TOML form and reads back as missing.
    let text = std::fs::read_to_string(paths.config_dir.join("actions.toml")).unwrap();
    assert!(text.contains("[[instances]]"), "{text}");
    let mut stored = doc.clone();
    stored.instances[0].settings = json!({"emote": "wave", "nested": {"a": [1, 2]}});
    let read: ActionsDocument = toml::from_str(&text).unwrap();
    assert_eq!(read, stored);

    // Pages: next, by number, by name; saved.
    core.actions_page(&deck(), "next").await.unwrap();
    assert_eq!(
        core.actions_get().await.unwrap().current_page(&deck()),
        Some("Media")
    );
    eventually("the page's screen", || {
        rig.log().contains(&"deck draw 0 d-0".to_string())
    })
    .await;
    assert!(core.actions_page(&deck(), "3").await.is_err());
    assert!(core.actions_page(&mouse(), "next").await.is_err());

    // Invalid documents: refused with every problem, nothing changes.
    let mut bad = doc.clone();
    bad.links
        .push(link("zz", "emote", deck(), "1", PartKind::Screen));
    bad.links
        .push(link("d", "nope", deck(), "1", PartKind::Press));
    let err = core.actions_set(&bad).await.unwrap_err();
    assert_eq!(err.code, RpcError::VALIDATION);
    assert_eq!(err.data.as_ref().unwrap().as_array().unwrap().len(), 2);

    // Auto-link through the core (the device's descriptor).
    let req = AutolinkRequest {
        action: "demo/emote".into(),
        device: kb(),
        control: "g1".into(),
        instance: None,
        slot: None,
        page: None,
    };
    let p = core.actions_autolink(&req).await.unwrap();
    assert_eq!(p.instance.id, "emote_1");
    let ports: Vec<String> = p.links.iter().map(|l| l.port.to_string()).collect();
    assert_eq!(ports, vec!["send", "status"]);
    let req = AutolinkRequest {
        control: "nope".into(),
        ..req
    };
    assert!(core.actions_autolink(&req).await.is_err());

    // What the core holds is what the file holds.
    assert_eq!(
        core.actions_get().await.unwrap().instances,
        stored.instances
    );

    // A hand edit is applied on reload; a broken file is reported and changes nothing.
    let mut edited = core.actions_get().await.unwrap();
    edited.instances[0].name = Some("Edited".into());
    ogm_core::config::save_actions(&paths.config_dir.join("actions.toml"), &edited).unwrap();
    assert!(core.reload_config().await.unwrap().is_empty());
    assert_eq!(core.actions_get().await.unwrap(), edited);
    std::fs::write(paths.config_dir.join("actions.toml"), "[[instances]\n").unwrap();
    let w = core.reload_config().await.unwrap();
    assert!(w.iter().any(|w| w.contains("actions unchanged")), "{w:?}");
    assert_eq!(core.actions_get().await.unwrap(), edited);
    // Not overwritten while it is broken.
    assert_eq!(
        core.actions_set(&edited).await.unwrap_err().code,
        RpcError::CONFIG
    );
    ogm_core::config::save_actions(&paths.config_dir.join("actions.toml"), &edited).unwrap();
    assert!(core.reload_config().await.unwrap().is_empty());
    core.actions_set(&edited).await.unwrap();
    core.shutdown(Duration::from_secs(4)).await;

    // A new core reads it back.
    let core = self::core(&paths, &rig, Arc::new(Demo::default()));
    core.start().await;
    assert_eq!(core.actions_get().await.unwrap(), edited);
    core.shutdown(Duration::from_secs(4)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_actions_needs_privilege() {
    let paths = paths("privilege");
    let rig = Arc::new(Rig::default());
    let core = core(&paths, &rig, Arc::new(Demo::default()));
    core.start().await;
    let connect = |privileged| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let caller = Caller {
            privileged,
            session: None,
        };
        let server = ApiServer::for_caller(core.clone(), caller, None);
        let _ = ogm_protocol::Peer::start(br, bw, server);
        ApiClient::connect(ar, aw)
    };
    let user = connect(false);
    let doc = ActionsDocument {
        instances: vec![Instance::new("d", "demo/emote")],
        ..Default::default()
    };
    let err = user.actions_set(&doc).await.unwrap_err();
    assert_eq!(err.code, RpcError::PERMISSION_DENIED);
    assert!(user.actions_get().await.unwrap().instances.is_empty());
    assert_eq!(user.actions_types().await.unwrap().len(), 1);
    let err = user
        .extension_call("demo", "echo", json!(1))
        .await
        .unwrap_err();
    assert_eq!(err.code, RpcError::PERMISSION_DENIED);

    let owner = connect(true);
    owner.actions_set(&doc).await.unwrap();
    assert_eq!(user.actions_get().await.unwrap(), doc);
    assert_eq!(
        owner
            .extension_call("demo", "echo", json!(1))
            .await
            .unwrap(),
        json!(1)
    );
    core.shutdown(Duration::from_secs(4)).await;
}

/// Input floods in while a hot-plugged device takes 3 s to open: no event is lost (more
/// than the 256 a lagging broadcast receiver keeps) and holds are told from presses by the
/// time the events arrived, not by when they are handled.
#[tokio::test(start_paused = true)]
async fn input_is_neither_lost_nor_held_up_by_a_slow_open() {
    let paths = paths("flood");
    let rig = Arc::new(Rig::default());
    let demo = Arc::new(Demo::default());
    let core = core(&paths, &rig, demo.clone());
    assert!(core.start().await.is_empty());
    let doc = ActionsDocument {
        instances: vec![Instance::new("n", "demo/emote")],
        links: vec![
            link("n", "send", mouse(), "b5", PartKind::Press),
            link("n", "send", mouse(), "b5", PartKind::Press)
                .gesture(ogm_protocol::actions::gestures::HOLD),
        ],
        ..Default::default()
    };
    core.actions_set(&doc).await.unwrap();
    eventually("attached", || demo.log() == vec!["attached n send,send"]).await;

    rig.slow.store(true, Ordering::SeqCst);
    core.host().emit(Event::DeviceAdded {
        info: info(&slow()),
    });
    tokio::task::yield_now().await;
    // 1000 short presses at once.
    for _ in 0..1000 {
        rig.press(&mouse(), "b5");
    }
    // A long one and a short one while the device is still opening.
    rig.emit(&mouse(), ControlEvent::press("b5", true));
    tokio::time::advance(Duration::from_millis(600)).await;
    rig.emit(&mouse(), ControlEvent::press("b5", false));
    rig.emit(&mouse(), ControlEvent::press("b5", true));
    tokio::time::advance(Duration::from_millis(100)).await;
    rig.emit(&mouse(), ControlEvent::press("b5", false));
    let count = |what: &str| demo.log().iter().filter(|l| *l == what).count();
    eventually("every press", || count("pulse n send press 1") == 1001).await;
    assert!(
        !rig.slow_opened.load(Ordering::SeqCst),
        "input waited for the device to open"
    );
    eventually("the slow device open", || {
        rig.slow_opened.load(Ordering::SeqCst)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(count("pulse n send press 1"), 1001);
    assert_eq!(count("pulse n send hold 1"), 1);
    let _ = core.shutdown(Duration::from_secs(4)).await;
}

/// A provider behind the plugin protocol whose connection closes (a proxy library's
/// process died) is down: what its instances showed is cleared, its types are listed
/// empty, clients hear `ActionsChanged`, its instances stay in the document.
#[tokio::test(flavor = "multi_thread")]
async fn a_provider_whose_connection_closes_is_down() {
    let paths = paths("down");
    let rig = Arc::new(Rig::default());
    let demo = Arc::new(Demo::default());
    let (provider, link_end) = remote_with_link(demo.clone()).await;
    let core = core(&paths, &rig, provider);
    assert!(core.start().await.is_empty());
    let doc = ActionsDocument {
        instances: vec![
            Instance::new("g", "demo/emote"),
            Instance::new("d", "demo/emote"),
        ],
        links: vec![
            link("g", "send", kb(), "g1", PartKind::Press),
            link("g", "status", kb(), "g1", PartKind::Light),
            link("d", "emote", deck(), "0", PartKind::Screen),
        ],
        ..Default::default()
    };
    core.actions_set(&doc).await.unwrap();
    eventually("the screen drawn", || {
        rig.log().contains(&"deck draw 0 d-0".to_string())
    })
    .await;
    rig.press(&kb(), "g1");
    eventually("the G-key lit", || {
        rig.log().contains(&"kb light g1 #ff0000".to_string())
    })
    .await;
    rig.take();
    let mut events = core.subscribe().await.unwrap();

    link_end.close();
    eventually("cleared", || {
        let mut log = rig.log();
        log.sort();
        log == vec!["deck draw 0 -", "kb light g1 -"]
    })
    .await;
    assert!(core.router().is_provider_down("demo"));
    let types = core.actions_types().await.unwrap();
    assert_eq!(types[0].provider, "demo");
    assert!(types[0].types.is_empty());
    assert_eq!(core.actions_get().await.unwrap().instances.len(), 2);
    let changed = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(e) = events.recv().await {
            if matches!(e, Event::ActionsChanged) {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(changed, Ok(true));
    // Input for its instances goes nowhere.
    let before = demo.log().len();
    rig.press(&kb(), "g1");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(demo.log().len(), before);
    let _ = core.shutdown(Duration::from_secs(4)).await;
}
