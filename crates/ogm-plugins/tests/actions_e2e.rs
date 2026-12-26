// SPDX-License-Identifier: MIT
//! Actions end to end with real plugins linked in: the dummy driver (two devices), the built-in
//! action provider, the router and the core. Input comes from the driver's simulator, output
//! is read back from it (`sim.outputs`), desktop actions from a recording desktop. Real time
//! throughout: decoding and drawing run on blocking threads.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use ogm_core::{Core, CoreOptions, CoreParts};
use ogm_platform::Paths;
use ogm_plugin_actions::BuiltinActions;
use ogm_plugin_api::{DeviceId, PluginInit, Value, async_trait};
use ogm_plugin_dummy::DummyPlugin;
use ogm_plugin_host::PluginHost;
use ogm_plugin_sdk::screen::image::codecs::gif::{GifEncoder, Repeat};
use ogm_plugin_sdk::screen::image::{self, Delay, Rgba, RgbaImage};
use ogm_protocol::actions::{ActionsDocument, ProviderTypes};
use ogm_protocol::api::Api;
use ogm_protocol::desktop::{Desktop, DesktopAction};
use ogm_protocol::extension::ExtensionInit;
use serde_json::json;

#[derive(Default)]
struct Recorder(Mutex<Vec<DesktopAction>>);

impl Recorder {
    fn done(&self) -> Vec<DesktopAction> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl Desktop for Recorder {
    async fn perform(&self, action: DesktopAction) -> Result<(), String> {
        self.0.lock().unwrap().push(action);
        Ok(())
    }
}

fn dev(i: u32) -> DeviceId {
    DeviceId::from_raw(format!("dummy:virtual:DUMMY{i:04}"))
}

fn paths(name: &str) -> Paths {
    let base = std::env::temp_dir().join(format!("ogm-actions-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        format!("[devices]\nmanaged = [\"{}\", \"{}\"]\n", dev(0), dev(1)),
    )
    .unwrap();
    paths
}

struct World {
    core: Arc<Core>,
    desktop: Arc<Recorder>,
    paths: Paths,
}

impl World {
    async fn start(name: &str) -> World {
        let paths = paths(name);
        let mut host = PluginHost::new();
        host.register(Arc::new(DummyPlugin::new(2))).unwrap();
        let recorder = Arc::new(Recorder::default());
        let desktop: Arc<dyn Desktop> = recorder.clone();
        let provider = BuiltinActions::new(&ExtensionInit {
            init: PluginInit::default(),
            desktop: desktop.clone(),
        });
        let core = Core::with_parts(
            host,
            CoreOptions {
                paths: paths.clone(),
                mode: "test".into(),
            },
            CoreParts {
                providers: vec![Arc::new(provider)],
                desktop: Some(desktop),
                ..CoreParts::default()
            },
        );
        let warnings = core.start().await;
        assert!(warnings.is_empty(), "{warnings:?}");
        World {
            core,
            desktop: recorder,
            paths,
        }
    }

    async fn set(&self, doc: Value) {
        let doc: ActionsDocument = serde_json::from_value(doc).unwrap();
        self.core.actions_set(&doc).await.unwrap();
    }

    async fn press(&self, device: &DeviceId, control: &str, phase: &str) {
        self.core
            .action(
                device,
                "sim.press",
                json!({"control": control, "phase": phase}),
            )
            .await
            .unwrap();
    }

    async fn turn(&self, device: &DeviceId, control: &str, steps: i32) {
        self.core
            .action(
                device,
                "sim.turn",
                json!({"control": control, "steps": steps}),
            )
            .await
            .unwrap();
    }

    /// `sim.outputs` of a dummy device.
    async fn outputs(&self, device: &DeviceId) -> Value {
        self.core
            .action(device, "sim.outputs", Value::Null)
            .await
            .unwrap()
    }

    async fn stop(self) {
        let warnings = self.core.shutdown(Duration::from_secs(8)).await;
        assert!(warnings.is_empty(), "{warnings:?}");
        let _ = std::fs::remove_dir_all(self.paths.data_dir.parent().unwrap());
    }
}

async fn eventually<F: Future<Output = bool>>(what: &str, mut ok: impl FnMut() -> F) {
    // Generous: the first label drawn in a process scans the system's fonts (slow on a cold
    // Windows machine).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !ok().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A looping GIF of solid 8×8 frames, `ms` each.
fn gif(colors: &[[u8; 3]], ms: u32) -> String {
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        enc.set_repeat(Repeat::Infinite).unwrap();
        for c in colors {
            let buf = RgbaImage::from_pixel(8, 8, Rgba([c[0], c[1], c[2], 255]));
            enc.encode_frame(image::Frame::from_parts(
                buf,
                0,
                0,
                Delay::from_numer_denom_ms(ms, 1),
            ))
            .unwrap();
        }
    }
    format!(
        "data:image/gif;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(out)
    )
}

fn frames(outputs: &Value, control: &str) -> u64 {
    outputs[control]["frames"].as_u64().unwrap_or(0)
}

/// (a) A key with press and an rgb light runs a desktop action; the light flashes and is
/// released. (b) A label/image on a 32×32 key screen; an animated GIF drawn once is played
/// frame by frame by the driver and stops when the link goes.
#[tokio::test(flavor = "multi_thread")]
async fn key_light_and_animated_screen() {
    let w = World::start("key").await;
    let types = w.core.actions_types().await.unwrap();
    let builtin: &ProviderTypes = types.iter().find(|p| p.provider == "actions").unwrap();
    assert!(builtin.types.iter().any(|t| t.id == "display"));

    let animation = gif(&[[255, 0, 0], [0, 255, 0], [0, 0, 255]], 60);
    w.set(json!({
        "instances": [
            {"id": "copy", "action": "actions/keys", "settings": {"keys": "ctrl+c"}},
            {"id": "anim", "action": "actions/display", "settings": {"image": animation}},
        ],
        "links": [
            {"instance": "copy", "port": "run", "device": dev(0), "control": "k4", "part": "press"},
            {"instance": "copy", "port": "status", "device": dev(0), "control": "k4", "part": "light"},
            {"instance": "anim", "port": "screen", "device": dev(0), "control": "k1", "part": "screen"},
        ],
    }))
    .await;

    // (a) Press: the desktop action runs, the light flashes green and is released.
    w.press(&dev(0), "k4", "click").await;
    eventually("ctrl+c", || async {
        w.desktop.done() == [DesktopAction::Keys("ctrl+c".into())]
    })
    .await;
    eventually("the light on", || async {
        w.outputs(&dev(0)).await["k4"]["color"] == "#00c83c"
    })
    .await;
    eventually("the light released", || async {
        w.outputs(&dev(0)).await.get("k4").is_none()
    })
    .await;

    // (b) The GIF reaches the driver at the key's size and plays there.
    eventually("the animation playing", || async {
        let o = w.outputs(&dev(0)).await;
        o["k1"]["playing"] == true && frames(&o, "k1") >= 4
    })
    .await;
    let o = w.outputs(&dev(0)).await;
    assert_eq!(
        (o["k1"]["width"].as_u64(), o["k1"]["height"].as_u64()),
        (Some(32), Some(32))
    );
    let before = frames(&o, "k1");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(frames(&w.outputs(&dev(0)).await, "k1") > before + 2);

    // Unlinked: the router clears the screen and the animation stops.
    w.set(json!({
        "instances": [{"id": "anim", "action": "actions/display", "settings": {"image": animation}}],
    }))
    .await;
    eventually("the animation stopped", || async {
        w.outputs(&dev(0)).await["k1"]["playing"] == false
    })
    .await;
    let stopped = frames(&w.outputs(&dev(0)).await, "k1");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let o = w.outputs(&dev(0)).await;
    assert_eq!(frames(&o, "k1"), stopped);
    assert_eq!(o["k1"]["pixel"], "#000000", "cleared");

    // Linked again, then the device's links go away by a page switch: stops as well.
    w.set(json!({
        "instances": [{"id": "anim", "action": "actions/display", "settings": {"image": animation}}],
        "links": [{"instance": "anim", "port": "screen", "device": dev(0), "control": "k1", "part": "screen", "page": "one"}],
        "pages": {dev(0).as_str(): {"pages": ["one", "two"], "current": "one"}},
    }))
    .await;
    eventually("playing again", || async {
        w.outputs(&dev(0)).await["k1"]["playing"] == true
    })
    .await;
    w.core.actions_page(&dev(0), "two").await.unwrap();
    eventually("stopped by the page switch", || async {
        w.outputs(&dev(0)).await["k1"]["playing"] == false
    })
    .await;
    w.stop().await;
}

/// (c) Next / previous of a device setting on the dial of device 0, the value shown on a
/// key of device 1, no press link. (f) A key group with two slots on two devices.
#[tokio::test(flavor = "multi_thread")]
async fn cross_device_setting_and_slots() {
    let w = World::start("cross").await;
    w.set(json!({
        "instances": [
            {"id": "dpi", "action": "actions/device_set", "settings": {
                "device": dev(0), "path": "pointer.dpi", "values": ["800", "1600", "3200"]}},
            {"id": "group", "action": "actions/multi", "slots": {"keys": 2}, "settings": {"keys": [
                {"action": "keys", "value": "ctrl+v"},
                {"action": "text", "value": "hello"},
            ]}},
        ],
        "links": [
            {"instance": "dpi", "port": "next", "device": dev(0), "control": "dial", "part": "turn", "gesture": "dial:right"},
            {"instance": "dpi", "port": "previous", "device": dev(0), "control": "dial", "part": "turn", "gesture": "dial:left"},
            {"instance": "dpi", "port": "face", "device": dev(1), "control": "k2", "part": "screen"},
            {"instance": "group", "port": "press", "slot": {"group": "keys", "index": 0}, "device": dev(0), "control": "button", "part": "press"},
            {"instance": "group", "port": "press", "slot": {"group": "keys", "index": 1}, "device": dev(1), "control": "button", "part": "press"},
        ],
    }))
    .await;
    let dpi = || async {
        w.core.get(&dev(0), &["pointer.dpi".into()]).await.unwrap()["pointer.dpi"].clone()
    };
    assert_eq!(dpi().await, json!(1600));
    // The face shows the value: drawn on device 1 once.
    eventually("the face drawn", || async {
        frames(&w.outputs(&dev(1)).await, "k2") >= 1
    })
    .await;
    let shown = w.outputs(&dev(1)).await["k2"]["hash"].clone();

    w.turn(&dev(0), "dial", 1).await;
    eventually("3200", || async { dpi().await == json!(3200) }).await;
    eventually("the face redrawn", || async {
        w.outputs(&dev(1)).await["k2"]["hash"] != shown
    })
    .await;
    w.turn(&dev(0), "dial", -2).await;
    eventually("800", || async { dpi().await == json!(800) }).await;
    assert!(w.desktop.done().is_empty());

    // (f) Each slot runs its own action, from its own device.
    w.press(&dev(0), "button", "click").await;
    w.press(&dev(1), "button", "click").await;
    eventually("both slots", || async { w.desktop.done().len() == 2 }).await;
    let mut done = w.desktop.done();
    done.sort_by_key(|a| format!("{a:?}"));
    assert_eq!(
        done,
        [
            DesktopAction::Keys("ctrl+v".into()),
            DesktopAction::Text("hello".into())
        ]
    );
    w.stop().await;
}

/// (d) Hold and double press from down/up timing; the plain press is deferred.
#[tokio::test(flavor = "multi_thread")]
async fn hold_and_double() {
    let w = World::start("gestures").await;
    let k = |id: &str, gesture: &str| json!({"instance": id, "port": "run", "device": dev(0), "control": "button", "part": "press", "gesture": gesture});
    w.set(json!({
        "instances": [
            {"id": "p", "action": "actions/url", "settings": {"url": "https://press"}},
            {"id": "h", "action": "actions/url", "settings": {"url": "https://hold"}},
            {"id": "d", "action": "actions/url", "settings": {"url": "https://double"}},
        ],
        "links": [k("p", "press"), k("h", "hold"), k("d", "double")],
        "gestures": {"hold_ms": 200, "double_ms": 250},
    }))
    .await;
    let urls = || {
        w.desktop
            .done()
            .into_iter()
            .map(|a| match a {
                DesktopAction::Url(u) => u.trim_start_matches("https://").to_owned(),
                other => format!("{other:?}"),
            })
            .collect::<Vec<_>>()
    };

    // Held: hold fires while still down; no press.
    w.press(&dev(0), "button", "down").await;
    eventually("hold", || async { urls() == ["hold"] }).await;
    w.press(&dev(0), "button", "up").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(urls(), ["hold"]);

    // Two quick clicks: a double, no press.
    w.press(&dev(0), "button", "click").await;
    w.press(&dev(0), "button", "click").await;
    eventually("double", || async { urls().len() == 2 }).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(urls(), ["hold", "double"]);

    // One click: the press, once the double time ran out.
    w.press(&dev(0), "button", "click").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(urls().len(), 2, "not before the double time");
    eventually("press", || async { urls().len() == 3 }).await;
    assert_eq!(urls(), ["hold", "double", "press"]);
    w.stop().await;
}

/// (e) A link on a page takes a screen over from an unpaged link while the page shows, and
/// gives it back (the router replays what the unpaged owner drew).
#[tokio::test(flavor = "multi_thread")]
async fn pages_take_a_screen_over() {
    let w = World::start("pages").await;
    w.set(json!({
        "instances": [
            {"id": "base", "action": "actions/display", "settings": {"label": "BASE", "color": "#ff0000"}},
            {"id": "paged", "action": "actions/display", "settings": {"label": "PAGED", "color": "#0000ff"}},
        ],
        "links": [
            {"instance": "base", "port": "screen", "device": dev(0), "control": "k3", "part": "screen"},
            {"instance": "paged", "port": "screen", "device": dev(0), "control": "k3", "part": "screen", "page": "B"},
        ],
        "pages": {dev(0).as_str(): {"pages": ["A", "B"], "current": "A"}},
    }))
    .await;
    let k3 = || async { w.outputs(&dev(0)).await["k3"].clone() };
    // The router clears a screen that gets an owner with nothing drawn yet; then the
    // provider draws.
    let drawn = |s: &Value| s["pixel"].as_str().is_some_and(|p| p != "#000000");
    eventually("base shown", || async { drawn(&k3().await) }).await;
    let base = k3().await["hash"].clone();
    assert!(w.core.router().attached().contains_key("base"));
    assert!(!w.core.router().attached().contains_key("paged"));

    w.core.actions_page(&dev(0), "B").await.unwrap();
    eventually("paged shown", || async {
        let s = k3().await;
        s["hash"] != base && drawn(&s)
    })
    .await;
    let attached = w.core.router().attached();
    assert!(attached.contains_key("paged"));
    // The unpaged instance lost its only link's part: detached, not attached with nothing.
    assert!(!attached.contains_key("base"));

    w.core.actions_page(&dev(0), "next").await.unwrap();
    assert_eq!(
        w.core.actions_get().await.unwrap().current_page(&dev(0)),
        Some("A")
    );
    eventually("base shown again", || async { k3().await["hash"] == base }).await;
    w.stop().await;
}

/// Colours on a key on two pages, and a page action on a dial: a turn switches the page, and its
/// face is drawn at the size of the dial's own screen.
#[tokio::test(flavor = "multi_thread")]
async fn keys_a_dial_and_its_screen() {
    let w = World::start("dial").await;
    w.set(json!({
        "instances": [
            {"id": "one", "action": "actions/display", "settings": {"color": "#00ff00"}},
            {"id": "two", "action": "actions/display", "settings": {"color": "#0000ff"}},
            {"id": "pages", "action": "actions/page", "settings": {"label": "Pages"}},
        ],
        "links": [
            {"instance": "one", "port": "screen", "device": dev(0), "control": "k1", "part": "screen", "page": "A"},
            {"instance": "two", "port": "screen", "device": dev(0), "control": "k1", "part": "screen", "page": "B"},
            {"instance": "pages", "port": "next", "device": dev(0), "control": "dial", "part": "turn", "gesture": "dial:right"},
            {"instance": "pages", "port": "previous", "device": dev(0), "control": "dial", "part": "turn", "gesture": "dial:left"},
            {"instance": "pages", "port": "face", "device": dev(0), "control": "dial", "part": "screen"},
        ],
        "pages": {dev(0).as_str(): {"pages": ["A", "B"], "current": "A"}},
    }))
    .await;
    // Which of red, green and blue is strongest: JPEG changes the colour a little.
    let shown = || async {
        let outputs = w.outputs(&dev(0)).await;
        let pixel = outputs["k1"]["pixel"].as_str().unwrap_or("#000000");
        let part = |i: usize| u8::from_str_radix(&pixel[i..i + 2], 16).unwrap();
        let (red, green, blue) = (part(1), part(3), part(5));
        match () {
            () if green > 200 && red < 60 && blue < 60 => "green",
            () if blue > 200 && red < 60 && green < 60 => "blue",
            () => "something else",
        }
    };
    eventually("k1 shows page A", || async { shown().await == "green" }).await;
    eventually("the dial's screen drawn", || async {
        let dial = w.outputs(&dev(0)).await["dial"].clone();
        dial["width"] == 64 && dial["height"] == 32 && dial["frames"].as_u64() >= Some(1)
    })
    .await;

    let page = || async {
        let document = w.core.actions_get().await.unwrap();
        document.current_page(&dev(0)).map(str::to_owned)
    };
    w.turn(&dev(0), "dial", 1).await;
    eventually("page B", || async { page().await.as_deref() == Some("B") }).await;
    eventually("k1 shows page B", || async { shown().await == "blue" }).await;
    w.turn(&dev(0), "dial", -1).await;
    eventually("page A", || async { page().await.as_deref() == Some("A") }).await;
    w.stop().await;
}
