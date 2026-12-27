// SPDX-License-Identifier: MIT
//! Writes real descriptors, values and state for the mock of the app (`--mock`): two dummy
//! devices and simulated G502, G910, Stream Deck + XL and an RTX GPU, run by the core with the
//! built-in actions. Also the action types and a demo actions document, set through the core (so
//! the router validated it). From the root of the repository:
//!
//! ```sh
//! cargo run --manifest-path tools/ui-fixture/Cargo.toml > ui-native/src/backend/mock/fixture.json
//! ```
//!
//! A workspace of its own: the drivers are in other repositories, and nothing else here needs
//! them.

use std::io;
use std::sync::Arc;

use ogm_core::{Core, CoreOptions, CoreParts};
use ogm_hid::{HidInfo, HidIo};
use ogm_hidpp::sim::SimDevice;
use ogm_platform::Paths;
use ogm_plugin_api::{DeviceId, PluginKind, PluginSource, PluginTransport};
use ogm_plugin_dummy::DummyPlugin;
use ogm_plugin_host::PluginHost;
use ogm_plugin_logitech::{Backend, HIDPP_USAGE_PAGE, LogitechPlugin};
use ogm_protocol::actions::ActionsDocument;
use ogm_protocol::api::Api;
use ogm_protocol::desktop::{Desktop, DesktopAction, DesktopQuery};
use serde_json::{Value, json};

struct Sim(Arc<SimDevice>, Arc<SimDevice>);

impl Backend for Sim {
    fn enumerate(&self) -> io::Result<Vec<HidInfo>> {
        let i = |path: &str, pid| HidInfo {
            path: path.into(),
            vendor_id: 0x046d,
            product_id: pid,
            serial: None,
            product: None,
            usage_page: HIDPP_USAGE_PAGE,
            usage: 1,
            interface: 1,
        };
        Ok(vec![i("g502", 0xc332), i("g910", 0xc335)])
    }

    fn open(&self, ifaces: &[HidInfo]) -> io::Result<Box<dyn ogm_hidpp::Transport>> {
        Ok(if ifaces[0].path == "g502" {
            self.0.transport()
        } else {
            self.1.transport()
        })
    }
}

/// A desktop with a few programs, the same wherever the fixture is made.
struct DemoDesktop;

#[ogm_plugin_api::async_trait]
impl Desktop for DemoDesktop {
    async fn perform(&self, _: DesktopAction) -> Result<(), String> {
        Ok(())
    }

    async fn query(&self, query: DesktopQuery) -> Result<Value, String> {
        Ok(match query {
            DesktopQuery::Apps => json!([
                {"id": "org.kde.dolphin", "name": "Dolphin"},
                {"id": "firefox", "name": "Firefox"},
                {"id": "org.kde.konsole", "name": "Konsole"},
                {"id": "steam", "name": "Steam"},
            ]),
            DesktopQuery::AppStates(apps) => {
                json!(vec![json!({"running": false}); apps.len()])
            }
            DesktopQuery::AppIcon(_) | DesktopQuery::PlayerArt(_) => json!(""),
            DesktopQuery::NowPlaying(_) => Value::Null,
        })
    }
}

/// A Stream Deck + XL that accepts everything and never reports input.
struct Deck;

struct DeckIo;

impl HidIo for DeckIo {
    fn write(&self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn read(&self, _: &mut [u8], t: std::time::Duration) -> io::Result<usize> {
        std::thread::sleep(t);
        Ok(0)
    }
    fn send_feature(&self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

impl ogm_plugin_streamdeck::Backend for Deck {
    fn enumerate(&self) -> io::Result<Vec<HidInfo>> {
        Ok(vec![HidInfo {
            path: "deck".into(),
            vendor_id: 0x0fd9,
            product_id: 0x00c6,
            serial: Some("DEMO".into()),
            product: None,
            usage_page: 0x000c,
            usage: 1,
            interface: 0,
        }])
    }
    fn open(&self, _: &str) -> io::Result<Box<dyn HidIo>> {
        Ok(Box::new(DeckIo))
    }
}

/// One simulated NVIDIA GPU.
struct SimNvidia;

#[ogm_plugin_api::async_trait]
impl ogm_plugin_api::Plugin for SimNvidia {
    fn manifest(&self) -> ogm_plugin_api::PluginManifest {
        ogm_plugin_nvidia::NvidiaPlugin::new().manifest()
    }
    async fn discover(
        &self,
        _: &ogm_plugin_api::PluginContext,
    ) -> ogm_plugin_api::Result<Vec<ogm_plugin_api::DeviceInfo>> {
        Ok(vec![ogm_plugin_api::DeviceInfo {
            id: ogm_plugin_api::DeviceId::new("nvidia", "nvidia-geforce-rtx-3080-ti", "GPU-DEMO"),
            plugin: "nvidia".into(),
            model: "nvidia-geforce-rtx-3080-ti".into(),
            name: "NVIDIA GeForce RTX 3080 Ti".into(),
            vendor: "NVIDIA".into(),
            class: ogm_plugin_api::schema::DeviceClass::Gpu,
            serial: Some("GPU-DEMO".into()),
            connection: ogm_plugin_api::Connection::Pci {
                address: "00000000:01:00.0".into(),
            },
        }])
    }
    async fn open(
        &self,
        info: &ogm_plugin_api::DeviceInfo,
        ctx: ogm_plugin_api::DeviceContext,
    ) -> ogm_plugin_api::Result<Box<dyn ogm_plugin_api::Device>> {
        let gpu = Arc::new(ogm_plugin_nvidia::sim::SimGpu::new());
        Ok(Box::new(
            ogm_plugin_nvidia::GpuDevice::open(info.clone(), gpu, ctx).await,
        ))
    }
}

/// Where a packaged plugin library lives (Linux), for the Plugins page.
fn library(id: &str) -> PluginSource {
    PluginSource::new(
        PluginTransport::Library,
        format!(
            "/usr/lib/opengearmanager/plugins/libogm_plugin_{}.so",
            id.replace('-', "_")
        ),
    )
}

const DECK: &str = "streamdeck:plus-xl:DEMO";
const G910: &str = "logitech:g910-orion-spectrum:0";
const DUMMY: &str = "dummy:virtual:DUMMY0000";
const UNMANAGED: &str = "dummy:virtual:DUMMY0001";

/// A few instances across devices: pages on the deck, a key group whose slots sit on two
/// devices, a dial of one device changing a setting shown on another, a G-key with a status
/// light, and unlinked instances.
fn demo_document() -> ActionsDocument {
    let link = |instance: &str, port: &str, device: &str, control: &str, part: &str| json!({"instance": instance, "port": port, "device": device, "control": control, "part": part});
    let on_page = |mut l: Value, page: &str| {
        l["page"] = json!(page);
        l
    };
    let slot = |mut l: Value, index: u32| {
        l["slot"] = json!({"group": "keys", "index": index});
        l
    };
    let gesture = |mut l: Value, g: &str| {
        l["gesture"] = json!(g);
        l
    };
    serde_json::from_value(json!({
        "instances": [
            {"id": "media_1", "action": "actions/media", "name": "Play / pause",
             "settings": {"key": "play_pause", "label": "Play"}},
            {"id": "multi_1", "action": "actions/multi", "name": "Streaming", "slots": {"keys": 2},
             "settings": {"keys": [
                 {"action": "keys", "value": "ctrl+shift+m", "label": "Mute", "color": "#7c3aed"},
                 {"action": "url", "value": "https://example.org", "label": "Web", "color": "#0ea5e9"}]}},
            {"id": "page_1", "action": "actions/page", "settings": {"target": "next", "label": "Pages"}},
            {"id": "keys_1", "action": "actions/keys", "name": "Copy",
             "settings": {"keys": "ctrl+c", "label": "Copy"}},
            {"id": "device_set_1", "action": "actions/device_set", "name": "Dummy DPI",
             "settings": {"device": DUMMY, "path": "pointer.dpi", "values": ["800", "1600", "3200"]}},
            {"id": "display_1", "action": "actions/display",
             "settings": {"label": "REC", "color": "#ef4444"}},
            {"id": "text_1", "action": "actions/text", "name": "Signature",
             "settings": {"text": "Best regards"}},
            {"id": "open_app_1", "action": "actions/open_app", "settings": {"app": "firefox"}},
            {"id": "clock_1", "action": "actions/clock", "name": "Tokyo",
             "settings": {"timezone": "Asia/Tokyo", "label": "Tokyo"}},
            {"id": "sequence_1", "action": "actions/sequence", "name": "Start stream",
             "settings": {"label": "Stream", "steps": [
                 {"type": "open_app", "app": "firefox", "wait_ms": 1500},
                 {"type": "keys", "keys": "ctrl+t"},
                 {"type": "page", "target": "Media"}]}},
            {"id": "toggle_1", "action": "actions/toggle", "name": "Microphone",
             "settings": {
                 "first": {"type": "keys", "keys": "ctrl+shift+m", "label": "Mic on", "color": "#15803d"},
                 "second": {"type": "keys", "keys": "ctrl+shift+m", "label": "Muted", "color": "#b91c1c"}}},
            {"id": "now_playing_1", "action": "actions/now_playing"},
            {"id": "timer_1", "action": "actions/timer", "name": "Tea",
             "settings": {"minutes": 4, "label": "Tea"}},
            {"id": "count_1", "action": "actions/counter", "name": "Deaths",
             "settings": {"label": "Deaths"}},
            {"id": "system_monitor_1", "action": "actions/system_monitor"},
        ],
        "links": [
            on_page(link("media_1", "run", DECK, "1", "press"), "Main"),
            on_page(link("media_1", "face", DECK, "1", "screen"), "Main"),
            link("media_1", "run", G910, "g9", "press"),
            on_page(slot(link("multi_1", "press", DECK, "2", "press"), 0), "Main"),
            on_page(slot(link("multi_1", "screen", DECK, "2", "screen"), 0), "Main"),
            on_page(slot(link("multi_1", "press", DECK, "3", "press"), 1), "Main"),
            on_page(slot(link("multi_1", "screen", DECK, "3", "screen"), 1), "Main"),
            slot(link("multi_1", "light", G910, "g2", "light"), 1),
            link("page_1", "go", DECK, "36", "press"),
            gesture(link("page_1", "next", DECK, "dial_6", "turn"), "dial:right"),
            gesture(link("page_1", "previous", DECK, "dial_6", "turn"), "dial:left"),
            link("page_1", "face", DECK, "dial_6", "screen"),
            link("keys_1", "run", G910, "g1", "press"),
            link("keys_1", "status", G910, "g1", "light"),
            {"instance": "keys_1", "port": "run", "device": DUMMY, "control": "k4", "part": "press",
             "gesture": "hold", "hold_ms": 800},
            gesture(link("device_set_1", "next", DUMMY, "dial", "turn"), "dial:right"),
            gesture(link("device_set_1", "previous", DUMMY, "dial", "turn"), "dial:left"),
            link("device_set_1", "face", DECK, "8", "screen"),
            link("display_1", "screen", DUMMY, "k1", "screen"),
            on_page(link("open_app_1", "open", DECK, "5", "press"), "Main"),
            on_page(gesture(link("open_app_1", "close", DECK, "5", "press"), "hold"), "Main"),
            on_page(link("open_app_1", "face", DECK, "5", "screen"), "Main"),
            on_page(link("clock_1", "face", DECK, "6", "screen"), "Main"),
            on_page(link("sequence_1", "run", DECK, "10", "press"), "Main"),
            on_page(link("sequence_1", "face", DECK, "10", "screen"), "Main"),
            on_page(link("toggle_1", "toggle", DECK, "11", "press"), "Main"),
            on_page(link("toggle_1", "face", DECK, "11", "screen"), "Main"),
            on_page(link("now_playing_1", "play_pause", DECK, "12", "press"), "Main"),
            on_page(link("now_playing_1", "face", DECK, "12", "screen"), "Main"),
            on_page(link("timer_1", "start", DECK, "13", "press"), "Main"),
            on_page(gesture(link("timer_1", "reset", DECK, "13", "press"), "hold"), "Main"),
            on_page(link("timer_1", "face", DECK, "13", "screen"), "Main"),
            on_page(link("count_1", "add", DECK, "14", "press"), "Main"),
            on_page(link("count_1", "face", DECK, "14", "screen"), "Main"),
            on_page(link("system_monitor_1", "face", DECK, "15", "screen"), "Main"),
        ],
        "pages": {DECK: {"pages": ["Main", "Media"], "current": "Main"}},
    }))
    .expect("demo document")
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut host = PluginHost::new();
    host.register_from(
        Arc::new(ogm_plugin_streamdeck::StreamDeckPlugin::with_backend(
            Arc::new(Deck),
        )),
        library("streamdeck"),
    )?;
    host.register_from(
        Arc::new(LogitechPlugin::with_backend(Arc::new(Sim(
            SimDevice::g502(),
            SimDevice::g910(),
        )))),
        library("logitech"),
    )?;
    host.register(Arc::new(DummyPlugin::new(2)))?;
    host.register_from(Arc::new(SimNvidia), library("nvidia"))?;
    let dir = std::env::temp_dir().join(format!("ogm-fixture-{}", std::process::id()));
    let paths = Paths {
        config_dir: dir.join("config"),
        data_dir: dir.join("data"),
        runtime_dir: dir.join("run"),
    };
    let desktop: Arc<dyn Desktop> = Arc::new(DemoDesktop);
    let providers =
        ogm_plugins::builtin_providers(&Default::default(), desktop.clone(), Some(&paths.data_dir));
    // Listed like the packaged libraries they are.
    for m in ogm_plugins::builtin_manifests() {
        if m.kinds.contains(&PluginKind::Actions) {
            let source = library(&m.id);
            host.list(m, source);
        }
    }
    let core = Core::with_parts(
        host,
        CoreOptions {
            paths,
            mode: "fixture".into(),
        },
        CoreParts {
            extensions: Vec::new(),
            providers,
            desktop: Some(desktop),
            services: Vec::new(),
        },
    );
    for w in core.start().await {
        eprintln!("warning: {w}");
    }
    let plugins = core.plugins().await?;
    // Manage everything so it can be described; the fixture marks some unmanaged below.
    for s in core.devices().await? {
        core.set_management(&s.info.id, ogm_plugin_api::Management::Managed)
            .await?;
    }

    core.actions_set(&demo_document()).await?;

    let mut devices = Vec::new();
    for s in core.devices().await? {
        let id = &s.info.id;
        // Show every management state in the browser mock.
        let management = match id.as_str() {
            UNMANAGED => "unmanaged",
            id if id.starts_with("logitech:g502") => "paused",
            _ => "managed",
        };
        devices.push(json!({
            "management": management,
            "info": s.info,
            "descriptor": core.describe(id).await?,
            "values": core.get(id, &[]).await?,
            "state": core.state(id).await?,
        }));
    }
    let action_types = core.actions_types().await?;
    let actions = core.actions_get().await?;
    assert_eq!(
        actions.current_page(&DeviceId::from_raw(DECK)),
        Some("Main")
    );
    core.shutdown(std::time::Duration::from_secs(5)).await;
    let _ = std::fs::remove_dir_all(&dir);
    let text = serde_json::to_string_pretty(&json!({
        "plugins": plugins,
        "devices": devices,
        "action_types": action_types,
        "actions": actions,
    }))?;
    // Paths of this run's temporary folder, as they would be for a user.
    let data = serde_json::to_string(&dir.join("data").display().to_string())?;
    let data = data.trim_matches('"');
    println!("{}", text.replace(data, "/home/user/.local/share/ogm"));
    Ok(())
}
