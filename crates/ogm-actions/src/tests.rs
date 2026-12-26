// SPDX-License-Identifier: MIT
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ogm_protocol::actions::{
    ActionHost, ActionProvider, ActionType, ActionsDocument, Attached, AttachmentCaps, Button,
    Control, Delivery, DevicePages, Instance, LightCaps, LightValue, Link, PartKind, Port, PortRef,
    Pulse, ScreenCaps, SlotGroup, SlotRef, attrs, gestures,
};
use ogm_protocol::api::Api;
use ogm_protocol::desktop::{Desktop, DesktopAction};
use serde_json::json;

use super::*;

// ---------------------------------------------------------------------------------------
// Fakes

/// Records device actions and saves.
#[derive(Default)]
struct Host {
    out: Mutex<Vec<String>>,
    saved: Mutex<Option<ActionsDocument>>,
    changed: AtomicUsize,
}

impl Host {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.out.lock().unwrap())
    }
}

#[async_trait]
impl RouterHost for Host {
    async fn invoke(&self, device: &DeviceId, action: &str, args: Value) -> Result<(), String> {
        let control = args["control"].as_str().unwrap_or("?");
        let what = match action {
            DRAW => args["image"].as_str().unwrap_or("-").to_owned(),
            LIGHT => match (&args["color"], &args["level"]) {
                (Value::String(c), _) => c.clone(),
                (_, Value::Number(n)) => format!("level {n}"),
                _ => "-".into(),
            },
            other => other.to_owned(),
        };
        self.out
            .lock()
            .unwrap()
            .push(format!("{} {action} {control} {what}", device.as_str()));
        Ok(())
    }

    fn save(&self, document: &ActionsDocument) -> Result<(), String> {
        *self.saved.lock().unwrap() = Some(document.clone());
        Ok(())
    }

    fn changed(&self) {
        self.changed.fetch_add(1, Ordering::SeqCst);
    }
}

/// A provider that records what it is told.
struct Fake {
    id: String,
    types: Mutex<Vec<ActionType>>,
    calls: Mutex<Vec<String>>,
    host: Mutex<Option<ActionHost>>,
    /// `true`: it stopped serving (`stopped` resolves).
    dead: tokio::sync::watch::Sender<bool>,
    starts: AtomicUsize,
}

impl Fake {
    fn new(id: &str, types: Vec<ActionType>) -> Arc<Fake> {
        Arc::new(Fake {
            id: id.into(),
            types: Mutex::new(types),
            calls: Mutex::default(),
            host: Mutex::default(),
            dead: tokio::sync::watch::Sender::new(false),
            starts: AtomicUsize::new(0),
        })
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    fn push(&self, s: String) {
        self.calls.lock().unwrap().push(s);
    }

    fn host(&self) -> ActionHost {
        self.host.lock().unwrap().clone().expect("started")
    }
}

fn summary(a: &ogm_protocol::actions::Attachment) -> String {
    let kind = match &a.caps {
        AttachmentCaps::Input { delivery, .. } => format!("{delivery:?}").to_lowercase(),
        AttachmentCaps::Screen(c) => format!("screen {}x{}", c.width, c.height),
        AttachmentCaps::Light(_) => "light".into(),
    };
    format!("{}={}@{} {kind}", a.id, a.port, a.control)
}

#[async_trait]
impl ActionProvider for Fake {
    fn id(&self) -> &str {
        &self.id
    }

    async fn start(&self, host: ActionHost) {
        *self.host.lock().unwrap() = Some(host);
        self.starts.fetch_add(1, Ordering::SeqCst);
    }

    async fn types(&self) -> Vec<ActionType> {
        self.types.lock().unwrap().clone()
    }

    async fn attached(&self, a: Attached) {
        let list: Vec<String> = a.attachments.iter().map(summary).collect();
        self.push(format!("attached {} [{}]", a.instance, list.join(", ")));
    }

    async fn detached(&self, instance: &str) {
        self.push(format!("detached {instance}"));
    }

    async fn pulse(&self, p: Pulse) {
        self.push(format!(
            "pulse {} {} {} {}",
            p.instance, p.port, p.gesture, p.count
        ));
    }

    async fn button(&self, b: Button) {
        let what = if b.down { "down" } else { "up" };
        self.push(format!("button {} {} {what}", b.instance, b.port));
    }

    async fn stop(&self) {
        self.push("stop".into());
    }

    async fn stopped(&self) {
        let mut rx = self.dead.subscribe();
        let _ = rx.wait_for(|dead| *dead).await;
    }
}

struct NoDesktop;

#[async_trait]
impl Desktop for NoDesktop {
    async fn perform(&self, _: DesktopAction) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// Devices and types

fn deck() -> DeviceId {
    DeviceId::new("t", "deck", "1")
}

fn gkeys() -> DeviceId {
    DeviceId::new("t", "kb", "1")
}

fn mouse() -> DeviceId {
    DeviceId::new("t", "mouse", "1")
}

fn deck_controls() -> Vec<Control> {
    vec![
        Control::new("0", "Key 1")
            .press()
            .screen(ScreenCaps::new(72, 72)),
        Control::new("1", "Key 2")
            .press()
            .screen(ScreenCaps::new(72, 72)),
        Control::new("d0", "Dial 1")
            .turn()
            .press()
            .touch(200, 100)
            .screen(ScreenCaps::new(200, 100)),
    ]
}

fn gkey_controls() -> Vec<Control> {
    vec![
        Control::new("g1", "G1").press().light(LightCaps::Rgb),
        Control::new("m1", "M1")
            .press()
            .light(LightCaps::Mono { levels: 4 }),
    ]
}

fn mouse_controls() -> Vec<Control> {
    vec![
        Control::new("b4", "Back").press(),
        Control::new("b5", "Forward").press(),
    ]
}

/// `send` (pulse), `status` light.
fn keys_type() -> ActionType {
    ActionType::new("keys", "Keys")
        .port(
            Port::input("send", "Send")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(
            Port::light("status", "Status")
                .attr(attrs::RGB)
                .attr(attrs::MONO),
        )
}

/// `send` takes down/up first, `next` / `prev`, a screen and a light.
fn emote_type() -> ActionType {
    ActionType::new("emote", "Emote")
        .port(
            Port::input("send", "Send")
                .attr(attrs::DEFAULT)
                .accepts(vec![Delivery::Button, Delivery::Pulse]),
        )
        .port(Port::input("next", "Next").attr(attrs::DIAL_RIGHT))
        .port(Port::input("prev", "Previous").attr(attrs::DIAL_LEFT))
        .port(Port::screen("emote", "Emote").attr(attrs::DEFAULT))
        .port(Port::light("status", "Status").optional())
}

/// Down/up only.
fn sdk_type() -> ActionType {
    ActionType::new("sdk", "SDK")
        .port(Port::input("key", "Key").accepts(vec![Delivery::Button]))
        .port(Port::screen("key_image", "Key image"))
}

fn folder_type() -> ActionType {
    ActionType::new("folder", "Folder").slot_group(
        SlotGroup::new("keys", "Keys")
            .min(1)
            .max(4)
            .port(Port::input("press", "Press").attr(attrs::PRESS))
            .port(Port::screen("screen", "Screen")),
    )
}

fn types() -> Vec<ActionType> {
    vec![keys_type(), emote_type(), sdk_type(), folder_type()]
}

fn link(instance: &str, port: &str, device: DeviceId, control: &str, part: PartKind) -> Link {
    Link::new(instance, PortRef::new(port), device, control, part)
}

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

struct Setup {
    router: Router,
    host: Arc<Host>,
    p: Arc<Fake>,
    /// Of `start`.
    warnings: Vec<String>,
    _api: Arc<dyn Api>,
}

async fn setup(doc: ActionsDocument) -> Setup {
    let host = Arc::new(Host::default());
    let p = Fake::new("p", types());
    let router = Router::new(host.clone(), doc, vec![(p.clone(), "P".into())]);
    let api: Arc<dyn Api> = Arc::new(NoApi);
    // Devices first: one `attached` per instance with everything.
    router.device_opened(deck(), deck_controls());
    router.device_opened(gkeys(), gkey_controls());
    router.device_opened(mouse(), mouse_controls());
    let warnings = router
        .start(Arc::downgrade(&api), Arc::new(NoDesktop))
        .await;
    settle().await;
    Setup {
        router,
        host,
        p,
        warnings,
        _api: api,
    }
}

struct NoApi;

#[async_trait]
impl Api for NoApi {
    async fn status(&self) -> ogm_protocol::api::ApiResult<ogm_protocol::api::Status> {
        unimplemented!()
    }
    async fn plugins(&self) -> ogm_protocol::api::ApiResult<Vec<ogm_protocol::api::PluginInfo>> {
        unimplemented!()
    }
    async fn devices(&self) -> ogm_protocol::api::ApiResult<Vec<ogm_protocol::api::DeviceSummary>> {
        unimplemented!()
    }
    async fn rescan(&self) -> ogm_protocol::api::ApiResult<Vec<ogm_protocol::api::DeviceSummary>> {
        unimplemented!()
    }
    async fn describe(
        &self,
        _: &DeviceId,
    ) -> ogm_protocol::api::ApiResult<ogm_plugin_api::DeviceDescriptor> {
        unimplemented!()
    }
    async fn get(
        &self,
        _: &DeviceId,
        _: &[String],
    ) -> ogm_protocol::api::ApiResult<ogm_plugin_api::Values> {
        unimplemented!()
    }
    async fn set(
        &self,
        _: &DeviceId,
        _: &ogm_plugin_api::Values,
        _: bool,
    ) -> ogm_protocol::api::ApiResult<ogm_plugin_api::ApplyReport> {
        unimplemented!()
    }
    async fn action(&self, _: &DeviceId, _: &str, _: Value) -> ogm_protocol::api::ApiResult<Value> {
        unimplemented!()
    }
    async fn state(&self, _: &DeviceId) -> ogm_protocol::api::ApiResult<ogm_plugin_api::Values> {
        unimplemented!()
    }
    async fn reload_config(&self) -> ogm_protocol::api::ApiResult<Vec<String>> {
        unimplemented!()
    }
    async fn set_management(
        &self,
        _: &DeviceId,
        _: ogm_plugin_api::Management,
    ) -> ogm_protocol::api::ApiResult<ogm_protocol::api::DeviceSummary> {
        unimplemented!()
    }
    async fn subscribe(
        &self,
    ) -> ogm_protocol::api::ApiResult<tokio::sync::mpsc::UnboundedReceiver<ogm_plugin_api::Event>>
    {
        unimplemented!()
    }
    async fn extension_call(
        &self,
        _: &str,
        _: &str,
        _: Value,
    ) -> ogm_protocol::api::ApiResult<Value> {
        unimplemented!()
    }
}

fn press(control: &str, down: bool) -> ControlEvent {
    ControlEvent::press(control, down)
}

// ---------------------------------------------------------------------------------------
// Tests

#[tokio::test(start_paused = true)]
async fn links_follow_devices() {
    let doc = ActionsDocument {
        instances: vec![
            Instance::new("k", "p/keys"),
            Instance::new("idle", "p/keys"),
        ],
        links: vec![
            link("k", "send", gkeys(), "g1", PartKind::Press),
            link("k", "status", gkeys(), "g1", PartKind::Light),
            // A control the device does not have.
            link("k", "send", gkeys(), "nope", PartKind::Press),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    // `idle` has no links: never attached.
    assert_eq!(
        s.p.take(),
        vec!["attached k [a1=send@g1 pulse, a2=status@g1 light]"]
    );
    // Nothing drew on the light yet: it is released when it gets its owner.
    assert_eq!(s.host.take(), vec!["t:kb:1 control.light g1 -"]);

    s.router.device_closed(&gkeys());
    settle().await;
    assert_eq!(s.p.take(), vec!["detached k"]);
    assert!(s.host.take().is_empty(), "a closed device is not cleared");

    // Back: the same ids.
    s.router.device_opened(gkeys(), gkey_controls());
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["attached k [a1=send@g1 pulse, a2=status@g1 light]"]
    );

    // Removing the instance detaches it and releases its light.
    s.host.take();
    let mut doc = s.router.document();
    doc.instances.retain(|i| i.id != "k");
    doc.links.clear();
    s.router.set(doc).unwrap();
    settle().await;
    assert_eq!(s.p.take(), vec!["detached k"]);
    assert_eq!(s.host.take(), vec!["t:kb:1 control.light g1 -"]);
    assert!(s.host.saved.lock().unwrap().is_some());

    s.router.stop().await;
    assert_eq!(s.p.take(), vec!["stop"]);
}

#[tokio::test(start_paused = true)]
async fn one_owner_per_screen_and_pages() {
    let mut pages = std::collections::BTreeMap::new();
    pages.insert(
        deck(),
        DevicePages {
            pages: vec!["Main".into(), "Media".into()],
            current: None,
        },
    );
    let doc = ActionsDocument {
        instances: vec![
            Instance::new("always", "p/emote"),
            Instance::new("media", "p/emote"),
            Instance::new("second", "p/emote"),
        ],
        links: vec![
            link("always", "emote", deck(), "0", PartKind::Screen),
            link("media", "emote", deck(), "0", PartKind::Screen).page("Media"),
            // Loses to `always` (first in the document), on every page.
            link("second", "emote", deck(), "0", PartKind::Screen),
        ],
        pages,
        ..Default::default()
    };
    // A hand-edited file may have two owners on one page: reported, the first wins.
    let s = setup(doc).await;
    assert_eq!(
        s.warnings,
        vec![
            "actions.toml: links[2]: the screen of `t:deck:1` / `0` has another link on this page"
        ]
    );
    assert_eq!(
        s.p.take(),
        vec!["attached always [a1=emote@0 screen 72x72]"]
    );
    assert_eq!(s.host.take(), vec!["t:deck:1 control.draw 0 -"]);
    s.p.host().draw("always", "a1", Some("data:A".into()));
    assert!(s.host.take().is_empty(), "queued to the device");
    settle().await;
    assert_eq!(s.host.take(), vec!["t:deck:1 control.draw 0 data:A"]);
    // An image larger than any driver takes is dropped, not passed on or kept for replay.
    s.p.host()
        .draw("always", "a1", Some("x".repeat(crate::MAX_IMAGE + 1)));
    settle().await;
    assert!(s.host.take().is_empty());

    // The page's link wins over the one without a page.
    assert_eq!(s.router.set_page(&deck(), "next").unwrap(), "Media");
    settle().await;
    let mut calls = s.p.take();
    calls.sort();
    assert_eq!(
        calls,
        vec![
            "attached media [a1=emote@0 screen 72x72]",
            "detached always",
        ]
    );
    assert_eq!(s.host.take(), vec!["t:deck:1 control.draw 0 -"]);
    // A draw of a detached instance is dropped.
    s.p.host().draw("always", "a1", Some("data:A2".into()));
    s.p.host().draw("media", "a1", Some("data:M".into()));
    settle().await;
    assert_eq!(s.host.take(), vec!["t:deck:1 control.draw 0 data:M"]);
    assert_eq!(
        s.router.document().pages[&deck()].current.as_deref(),
        Some("Media")
    );

    // Back: the last image of `always` is shown again at once.
    assert_eq!(s.router.set_page(&deck(), "1").unwrap(), "Main");
    settle().await;
    assert_eq!(s.host.take(), vec!["t:deck:1 control.draw 0 data:A"]);
    let mut calls = s.p.take();
    calls.sort();
    assert_eq!(
        calls,
        vec![
            "attached always [a1=emote@0 screen 72x72]",
            "detached media",
        ]
    );
    assert!(matches!(
        s.router.set_page(&deck(), "Nope"),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        s.router.set_page(&mouse(), "next"),
        Err(Error::NotFound(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn press_hold_and_double() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("k", "p/keys")],
        links: vec![
            // b4: press only.
            link("k", "send", mouse(), "b4", PartKind::Press),
            // b5: press, hold (own threshold) and release.
            link("k", "send", mouse(), "b5", PartKind::Press),
            Link {
                hold_ms: Some(800),
                ..link("k", "send", mouse(), "b5", PartKind::Press).gesture(gestures::HOLD)
            },
            link("k", "send", mouse(), "b5", PartKind::Press).gesture(gestures::RELEASE),
            // g1: press and double.
            link("k", "send", gkeys(), "g1", PartKind::Press),
            link("k", "send", gkeys(), "g1", PartKind::Press).gesture(gestures::DOUBLE),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    s.p.take();
    let advance = |ms| tokio::time::advance(Duration::from_millis(ms));

    // Without hold / double links, press fires on down.
    s.router.input(&mouse(), press("b4", true));
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse k send press 1"]);
    s.router.input(&mouse(), press("b4", false));
    settle().await;
    assert!(s.p.take().is_empty());

    // Held: hold at its threshold, no press.
    s.router.input(&mouse(), press("b5", true));
    advance(799).await;
    settle().await;
    assert!(s.p.take().is_empty());
    advance(1).await;
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse k send hold 1"]);
    advance(2000).await;
    s.router.input(&mouse(), press("b5", false));
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse k send release 1"]);

    // Short: press on release (after `release`), no hold later.
    s.router.input(&mouse(), press("b5", true));
    advance(100).await;
    s.router.input(&mouse(), press("b5", false));
    advance(2000).await;
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["pulse k send release 1", "pulse k send press 1"]
    );

    // Double: two presses within 300 ms are one double, no press.
    s.router.input(&gkeys(), press("g1", true));
    s.router.input(&gkeys(), press("g1", false));
    advance(200).await;
    s.router.input(&gkeys(), press("g1", true));
    s.router.input(&gkeys(), press("g1", false));
    advance(1000).await;
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse k send double 1"]);

    // One press: a press once the double time ran out.
    s.router.input(&gkeys(), press("g1", true));
    s.router.input(&gkeys(), press("g1", false));
    advance(299).await;
    settle().await;
    assert!(s.p.take().is_empty());
    advance(1).await;
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse k send press 1"]);

    // Links of the control that change drop what is pending.
    s.router.input(&gkeys(), press("g1", true));
    s.router.input(&gkeys(), press("g1", false));
    let mut doc = s.router.document();
    doc.links.retain(|l| l.control != "b4");
    doc.links.last_mut().unwrap().double_ms = Some(400);
    s.router.set(doc).unwrap();
    advance(1000).await;
    settle().await;
    assert_eq!(
        s.p.take(),
        vec![
            "attached k [a2=send@b5 pulse, a3=send@b5 pulse, a4=send@b5 pulse, a5=send@g1 pulse, a7=send@g1 pulse]"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn button_or_pulse() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("e", "p/emote"), Instance::new("s", "p/sdk")],
        links: vec![
            // `send` takes buttons first: down/up from a press.
            link("e", "send", deck(), "0", PartKind::Press),
            // A pulse when the link asks for one.
            link("e", "send", deck(), "1", PartKind::Press).delivery(Delivery::Pulse),
            // A hold: a pulse (down/up would lose it).
            link("e", "send", mouse(), "b4", PartKind::Press).gesture(gestures::HOLD),
            link("e", "next", deck(), "d0", PartKind::Turn).gesture(gestures::DIAL_RIGHT),
            // Button-only ports get down+up per step and per tap.
            link("s", "key", deck(), "d0", PartKind::Turn).gesture(gestures::DIAL_LEFT),
            link("s", "key", deck(), "d0", PartKind::Touch),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    let mut calls = s.p.take();
    calls.sort();
    assert_eq!(
        calls,
        vec![
            "attached e [a1=send@0 button, a2=send@1 pulse, a3=send@b4 pulse, a4=next@d0 pulse]",
            "attached s [a1=key@d0 button, a2=key@d0 button]",
        ]
    );

    s.router.input(&deck(), press("0", true));
    s.router.input(&deck(), press("0", false));
    s.router.input(&deck(), press("1", true));
    s.router.input(&deck(), press("1", false));
    s.router
        .input(&deck(), ControlEvent::turn("d0", 3).unwrap());
    s.router
        .input(&deck(), ControlEvent::turn("d0", -2).unwrap());
    s.router.input(
        &deck(),
        ControlEvent::touch("d0", gestures::TOUCH_TAP, 10, 10),
    );
    // A swipe has no link.
    s.router.input(
        &deck(),
        ControlEvent::touch("d0", gestures::TOUCH_SWIPE_LEFT, 10, 10),
    );
    settle().await;
    assert_eq!(
        s.p.take(),
        vec![
            "button e send down",
            "button e send up",
            "pulse e send press 1",
            "pulse e next dial:right 3",
            "button s key down",
            "button s key up",
            "button s key down",
            "button s key up",
            "button s key down",
            "button s key up",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn lights_adapt_and_replay() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("k", "p/keys"), Instance::new("e", "p/emote")],
        links: vec![
            link("k", "status", gkeys(), "m1", PartKind::Light),
            link("e", "status", gkeys(), "g1", PartKind::Light),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    s.host.take();
    let red = LightValue::Color(ogm_plugin_api::schema::Rgba::rgb(255, 0, 0));
    s.p.host().light("k", "a1", Some(red));
    s.p.host().light("e", "a1", Some(red));
    // Not this instance's attachment.
    s.p.host().light("k", "a9", Some(red));
    settle().await;
    assert_eq!(
        s.host.take(),
        vec![
            "t:kb:1 control.light m1 level 1",
            "t:kb:1 control.light g1 #ff0000",
        ]
    );
    // Reconnect: shown again; then released.
    s.router.device_closed(&gkeys());
    s.router.device_opened(gkeys(), gkey_controls());
    settle().await;
    let mut out = s.host.take();
    out.sort();
    assert_eq!(
        out,
        vec![
            "t:kb:1 control.light g1 #ff0000",
            "t:kb:1 control.light m1 level 1",
        ]
    );
    s.p.host().light("k", "a1", None);
    settle().await;
    assert_eq!(s.host.take(), vec!["t:kb:1 control.light m1 -"]);
}

#[tokio::test(start_paused = true)]
async fn slots_link_on_their_own() {
    let mut inst = Instance::new("f", "p/folder");
    inst.slots.insert("keys".into(), 2);
    let slot = |i: u32, port: &str, control: &str, part| {
        Link::new("f", PortRef::slot("keys", i, port), deck(), control, part)
    };
    let doc = ActionsDocument {
        instances: vec![inst],
        links: vec![
            slot(0, "press", "0", PartKind::Press),
            slot(0, "screen", "0", PartKind::Screen),
            slot(1, "screen", "1", PartKind::Screen),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    assert_eq!(
        s.p.take(),
        vec![
            "attached f [a1=keys[0].press@0 pulse, a2=keys[0].screen@0 screen 72x72, a3=keys[1].screen@1 screen 72x72]"
        ]
    );
    assert_eq!(s.router.attached()["f"].slots["keys"], 2);
    s.router.input(&deck(), press("0", true));
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse f keys[0].press press 1"]);

    // A link to a slot the instance does not have is refused.
    let mut doc = s.router.document();
    doc.links.push(slot(2, "press", "1", PartKind::Press));
    let Err(Error::Validation(errors)) = s.router.set(doc.clone()) else {
        panic!("accepted a link to a missing slot");
    };
    assert!(errors[0].reason.contains("no slot"), "{errors:?}");
    // One slot fewer: its link stays in the document but is not attached.
    doc.links.pop();
    doc.instances[0].slots.insert("keys".into(), 1);
    let Err(Error::Validation(_)) = s.router.set(doc.clone()) else {
        panic!("accepted a link to a removed slot");
    };
    doc.links
        .retain(|l| l.port.slot != Some(SlotRef::new("keys", 1)));
    s.router.set(doc).unwrap();
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["attached f [a1=keys[0].press@0 pulse, a2=keys[0].screen@0 screen 72x72]"]
    );
}

#[tokio::test(start_paused = true)]
async fn documents_are_checked() {
    let s = setup(ActionsDocument::default()).await;
    let bad = ActionsDocument {
        instances: vec![
            Instance::new("a", "p/keys"),
            Instance::new("a", "p/keys"),
            Instance::new("b", "p/nope"),
            // Not loaded: kept as it is.
            Instance::new("c", "elsewhere/thing"),
        ],
        links: vec![
            link("zz", "send", deck(), "0", PartKind::Press),
            link("a", "nope", deck(), "0", PartKind::Press),
            link("a", "send", deck(), "0", PartKind::Screen),
        ],
        ..Default::default()
    };
    let Err(Error::Validation(errors)) = s.router.set(bad) else {
        panic!("accepted");
    };
    let text: Vec<String> = errors.iter().map(ToString::to_string).collect();
    for expected in [
        "duplicate id `a`",
        "no action type `nope`",
        "unknown instance `zz`",
        "has no port `nope`",
        "cannot link",
    ] {
        assert!(
            text.iter().any(|t| t.contains(expected)),
            "missing `{expected}` in {text:#?}"
        );
    }
    assert_eq!(text.len(), 5, "{text:#?}");
    assert!(s.host.saved.lock().unwrap().is_none(), "nothing saved");

    let ok = ActionsDocument {
        instances: vec![Instance::new("c", "elsewhere/thing")],
        links: vec![link("c", "anything", deck(), "0", PartKind::Screen)],
        ..Default::default()
    };
    s.router.set(ok.clone()).unwrap();
    assert_eq!(s.router.document(), ok);
    settle().await;
    assert!(s.p.take().is_empty());
}

#[tokio::test(start_paused = true)]
async fn provider_settings_are_saved_without_echo() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("k", "p/keys")],
        links: vec![link("k", "send", mouse(), "b4", PartKind::Press)],
        ..Default::default()
    };
    let s = setup(doc).await;
    s.p.take();
    let before = s.host.changed.load(Ordering::SeqCst);
    s.p.host().settings("k", json!({"keys": "ctrl+c"}));
    settle().await;
    assert!(
        s.p.take().is_empty(),
        "no attached for the provider's own change"
    );
    assert_eq!(
        s.host.saved.lock().unwrap().as_ref().unwrap().instances[0].settings,
        json!({"keys": "ctrl+c"})
    );
    assert_eq!(s.host.changed.load(Ordering::SeqCst), before + 1);
    // A client's change is told.
    let mut doc = s.router.document();
    doc.instances[0].settings = json!({"keys": "ctrl+v"});
    s.router.set(doc).unwrap();
    settle().await;
    assert_eq!(s.p.take(), vec!["attached k [a1=send@b4 pulse]"]);
}

#[tokio::test(start_paused = true)]
async fn autolink_uses_the_controls() {
    let s = setup(ActionsDocument::default()).await;
    let req = AutolinkRequest {
        action: "p/emote".into(),
        device: deck(),
        control: "d0".into(),
        instance: None,
        slot: None,
        page: None,
    };
    let control = deck_controls().pop().unwrap();
    let proposal = s.router.autolink(&req, &control).unwrap();
    assert!(proposal.new);
    assert_eq!(proposal.instance.id, "emote_1");
    let ports: Vec<String> = proposal.links.iter().map(|l| l.port.to_string()).collect();
    assert_eq!(ports, vec!["send", "next", "prev", "emote"]);
    let mut doc = s.router.document();
    doc.instances.push(proposal.instance);
    doc.links.extend(proposal.links);
    s.router.set(doc).unwrap();
    settle().await;
    assert_eq!(
        s.p.take(),
        vec![
            "attached emote_1 [a1=send@d0 button, a2=next@d0 pulse, a3=prev@d0 pulse, a4=emote@d0 screen 200x100]"
        ]
    );
    let req = AutolinkRequest {
        action: "p/missing".into(),
        ..req
    };
    assert!(matches!(
        s.router.autolink(&req, &control),
        Err(Error::NotFound(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn gestures_use_the_time_events_arrived() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("k", "p/keys")],
        links: vec![
            // b5: press, hold at 800 ms, release.
            link("k", "send", mouse(), "b5", PartKind::Press),
            Link {
                hold_ms: Some(800),
                ..link("k", "send", mouse(), "b5", PartKind::Press).gesture(gestures::HOLD)
            },
            link("k", "send", mouse(), "b5", PartKind::Press).gesture(gestures::RELEASE),
            // g1: press and double (300 ms).
            link("k", "send", gkeys(), "g1", PartKind::Press),
            link("k", "send", gkeys(), "g1", PartKind::Press).gesture(gestures::DOUBLE),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    s.p.take();
    let ms = Duration::from_millis;

    // A short press handled 2 s late: a press, and its hold timer (already due) never
    // fires.
    let t = Instant::now();
    tokio::time::advance(ms(2000)).await;
    s.router.input_at(&mouse(), press("b5", true), t);
    s.router.input_at(&mouse(), press("b5", false), t + ms(100));
    tokio::time::advance(ms(2000)).await;
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["pulse k send release 1", "pulse k send press 1"]
    );

    // A long press handled late, its up before the hold timer is handled: the hold fires
    // (before the release), once, and no press.
    let t = Instant::now();
    tokio::time::advance(ms(2000)).await;
    s.router.input_at(&mouse(), press("b5", true), t);
    s.router.input_at(&mouse(), press("b5", false), t + ms(900));
    tokio::time::advance(ms(2000)).await;
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["pulse k send hold 1", "pulse k send release 1"]
    );

    // Two presses 250 ms apart, all handled 2 s later: a double, no press.
    let t = Instant::now();
    tokio::time::advance(ms(2000)).await;
    s.router.input_at(&gkeys(), press("g1", true), t);
    s.router.input_at(&gkeys(), press("g1", false), t + ms(10));
    s.router.input_at(&gkeys(), press("g1", true), t + ms(250));
    s.router.input_at(&gkeys(), press("g1", false), t + ms(260));
    tokio::time::advance(ms(2000)).await;
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse k send double 1"]);

    // 400 ms apart: two presses.
    let t = Instant::now();
    tokio::time::advance(ms(2000)).await;
    s.router.input_at(&gkeys(), press("g1", true), t);
    s.router.input_at(&gkeys(), press("g1", false), t + ms(10));
    s.router.input_at(&gkeys(), press("g1", true), t + ms(410));
    s.router.input_at(&gkeys(), press("g1", false), t + ms(420));
    tokio::time::advance(ms(2000)).await;
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["pulse k send press 1", "pulse k send press 1"]
    );

    // Through the queue: stamped when sent, handled later in order. Down, 900 ms, up, with
    // the queue not run in between: a hold, as it happened.
    let input = s.router.input_sender();
    input.send(mouse(), press("b5", true));
    tokio::time::advance(ms(900)).await;
    input.send(mouse(), press("b5", false));
    settle().await;
    tokio::time::advance(ms(2000)).await;
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["pulse k send hold 1", "pulse k send release 1"]
    );
}

#[tokio::test(start_paused = true)]
async fn queued_turns_coalesce_and_presses_keep_their_order() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("e", "p/emote")],
        links: vec![
            link("e", "send", deck(), "0", PartKind::Press),
            link("e", "next", deck(), "d0", PartKind::Turn).gesture(gestures::DIAL_RIGHT),
            link("e", "prev", deck(), "d0", PartKind::Turn).gesture(gestures::DIAL_LEFT),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    s.p.take();
    let input = s.router.input_sender();
    let turn = |steps| ControlEvent::turn("d0", steps).unwrap();

    // A backlog of 1000 steps is one pulse.
    for _ in 0..1000 {
        input.send(deck(), turn(1));
    }
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse e next dial:right 1000"]);

    // Only runs of one direction merge; down and up stay where they were.
    for ev in [
        turn(1),
        turn(2),
        turn(-1),
        turn(-1),
        press("0", true),
        turn(1),
        turn(1),
        press("0", false),
        turn(1),
    ] {
        input.send(deck(), ev);
    }
    settle().await;
    assert_eq!(
        s.p.take(),
        vec![
            "pulse e next dial:right 3",
            "pulse e prev dial:left 2",
            "button e send down",
            "pulse e next dial:right 2",
            "button e send up",
            "pulse e next dial:right 1",
        ]
    );

    // Thousands of down/up pairs: none lost, none out of order.
    for _ in 0..3000 {
        input.send(deck(), press("0", true));
        input.send(deck(), press("0", false));
    }
    settle().await;
    let calls = s.p.take();
    assert_eq!(calls.len(), 6000);
    for pair in calls.chunks(2) {
        assert_eq!(pair, ["button e send down", "button e send up"]);
    }
}

#[tokio::test(start_paused = true)]
async fn held_controls_are_released() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("e", "p/emote")],
        links: vec![
            // Down/up.
            link("e", "send", deck(), "0", PartKind::Press),
            // A hold pulse.
            link("e", "send", mouse(), "b4", PartKind::Press).gesture(gestures::HOLD),
        ],
        ..Default::default()
    };
    let s = setup(doc).await;
    s.p.take();
    let advance = |ms| tokio::time::advance(Duration::from_millis(ms));

    // The device closes while the key is down: up first, then the new attachments.
    s.router.input(&deck(), press("0", true));
    s.router.device_closed(&deck());
    settle().await;
    assert_eq!(
        s.p.take(),
        vec![
            "button e send down",
            "button e send up",
            "attached e [a2=send@b4 pulse]"
        ]
    );
    // Back; the real up of the old press is ignored.
    s.router.device_opened(deck(), deck_controls());
    s.router.input(&deck(), press("0", false));
    settle().await;
    assert_eq!(
        s.p.take(),
        vec!["attached e [a1=send@0 button, a2=send@b4 pulse]"]
    );

    // Released on request (a consumer that lost events): the held key gets its up, the
    // pending hold never fires.
    s.router.input(&deck(), press("0", true));
    s.router.input(&mouse(), press("b4", true));
    s.router.release_input(None);
    advance(2000).await;
    settle().await;
    assert_eq!(s.p.take(), vec!["button e send down", "button e send up"]);
    // Released for one device only.
    s.router.input(&deck(), press("0", true));
    s.router.input(&mouse(), press("b4", true));
    s.router.release_input(Some(&deck()));
    advance(2000).await;
    settle().await;
    assert_eq!(
        s.p.take(),
        vec![
            "button e send down",
            "button e send up",
            "pulse e send hold 1"
        ]
    );
    s.router.input(&mouse(), press("b4", false));

    // A page switch while the key is down releases it on the page it was pressed on.
    let mut doc = s.router.document();
    doc.links[0].page = Some("Main".into());
    doc.pages.insert(
        deck(),
        DevicePages {
            pages: vec!["Main".into(), "Other".into()],
            current: None,
        },
    );
    s.router.set(doc).unwrap();
    settle().await;
    s.p.take();
    s.router.input(&deck(), press("0", true));
    s.router.set_page(&deck(), "Other").unwrap();
    settle().await;
    assert_eq!(
        s.p.take(),
        vec![
            "button e send down",
            "button e send up",
            "attached e [a2=send@b4 pulse]"
        ]
    );

    // Stopping releases too.
    s.router.set_page(&deck(), "Main").unwrap();
    s.router.input(&deck(), press("0", true));
    settle().await;
    s.p.take();
    s.router.stop().await;
    assert_eq!(s.p.take(), vec!["button e send up", "detached e", "stop"]);
}

#[tokio::test(start_paused = true)]
async fn a_provider_that_stops_is_down_until_restarted() {
    let doc = ActionsDocument {
        instances: vec![
            Instance::new("e", "p/emote"),
            Instance::new("k", "p/keys"),
            Instance::new("idle", "p/keys"),
        ],
        links: vec![
            link("e", "send", deck(), "0", PartKind::Press),
            link("e", "emote", deck(), "0", PartKind::Screen),
            link("k", "send", gkeys(), "g1", PartKind::Press),
            link("k", "status", gkeys(), "g1", PartKind::Light),
        ],
        ..Default::default()
    };
    let s = setup(doc.clone()).await;
    s.p.take();
    s.p.host().draw("e", "a2", Some("data:E".into()));
    let red = LightValue::Color(ogm_plugin_api::schema::Rgba::rgb(255, 0, 0));
    s.p.host().light("k", "a2", Some(red));
    s.router.input(&deck(), press("0", true));
    settle().await;
    assert_eq!(s.p.take(), vec!["button e send down"]);
    s.host.take();
    let changed = s.host.changed.load(Ordering::SeqCst);

    // It stops serving (a proxy library's process died).
    s.p.dead.send_replace(true);
    settle().await;
    assert!(s.router.is_provider_down("p"));
    // Nothing more is sent to it (no `detached`, no `up`); what it showed is cleared.
    assert!(s.p.take().is_empty());
    let mut out = s.host.take();
    out.sort();
    assert_eq!(
        out,
        vec!["t:deck:1 control.draw 0 -", "t:kb:1 control.light g1 -"]
    );
    // Listed like a provider that did not start; the document keeps its instances.
    assert!(s.router.types()[0].types.is_empty());
    assert!(s.router.attached().is_empty());
    assert_eq!(s.router.document(), doc);
    assert_eq!(s.host.changed.load(Ordering::SeqCst), changed + 1);
    // Its input and output go nowhere.
    s.router.input(&deck(), press("0", false));
    s.router.input(&gkeys(), press("g1", true));
    s.p.host().draw("e", "a2", Some("data:late".into()));
    settle().await;
    assert!(s.p.take().is_empty());
    assert!(s.host.take().is_empty());
    assert!(!s.router.provider_stopped("p"), "already down");

    // Back, with other types: `start`, `types`, then a full `attached` for each instance
    // with active links of a type it still has. Nothing old is replayed.
    s.p.dead.send_replace(false);
    *s.p.types.lock().unwrap() = vec![keys_type()];
    let warnings = s.router.provider_restarted("p").await.unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    settle().await;
    assert_eq!(s.p.starts.load(Ordering::SeqCst), 2);
    assert!(!s.router.is_provider_down("p"));
    assert_eq!(
        s.p.take(),
        vec!["attached k [a1=send@g1 pulse, a2=status@g1 light]"]
    );
    assert_eq!(s.host.take(), vec!["t:kb:1 control.light g1 -"]);
    assert_eq!(s.router.types()[0].types, vec![keys_type()]);
    // The old press is forgotten: its up goes nowhere; new input works.
    s.router.input(&gkeys(), press("g1", false));
    s.router.input(&gkeys(), press("g1", true));
    settle().await;
    assert_eq!(s.p.take(), vec!["pulse k send press 1"]);

    // The type comes back.
    *s.p.types.lock().unwrap() = types();
    s.router.provider_restarted("p").await.unwrap();
    settle().await;
    let mut calls = s.p.take();
    calls.sort();
    assert_eq!(
        calls,
        vec![
            "attached e [a1=send@0 button, a2=emote@0 screen 72x72]",
            "attached k [a1=send@g1 pulse, a2=status@g1 light]",
        ]
    );
    assert!(matches!(
        s.router.provider_restarted("nope").await,
        Err(Error::NotFound(_))
    ));

    // Down again, then the router stops: the provider gets no `stop`.
    s.p.dead.send_replace(true);
    settle().await;
    s.p.take();
    s.router.stop().await;
    assert!(s.p.take().is_empty());
}

#[tokio::test(start_paused = true)]
async fn settings_of_unlinked_instances_are_saved() {
    let doc = ActionsDocument {
        instances: vec![Instance::new("idle", "p/keys")],
        ..Default::default()
    };
    let s = setup(doc).await;
    assert!(s.router.attached().is_empty());
    s.p.host().settings("idle", json!({"keys": "ctrl+x"}));
    s.p.host()
        .settings("not-in-the-document", json!({"keys": "ctrl+y"}));
    settle().await;
    let saved = s.host.saved.lock().unwrap().clone().unwrap();
    assert_eq!(saved.instances.len(), 1);
    assert_eq!(saved.instances[0].settings, json!({"keys": "ctrl+x"}));
    assert!(
        s.p.take().is_empty(),
        "no `attached` for an unlinked instance"
    );
}

#[test]
fn coalesce_merges_only_runs() {
    use crate::input::{Msg, coalesce};
    let at = Instant::now();
    let msg = |device: DeviceId, event| Msg::Input { device, event, at };
    let turn = |c: &str, steps| ControlEvent::turn(c, steps).unwrap();
    let out = coalesce(vec![
        msg(deck(), turn("d0", 1)),
        msg(deck(), turn("d0", 1)),
        msg(mouse(), turn("d0", 1)),
        msg(deck(), turn("d1", 1)),
        msg(deck(), turn("d1", -1)),
        msg(deck(), press("d1", true)),
        msg(deck(), turn("d1", -4)),
        msg(deck(), turn("d1", -1)),
    ]);
    let summary: Vec<String> = out
        .iter()
        .map(|m| match m {
            Msg::Input { device, event, .. } => format!(
                "{} {} {} {}",
                device.as_str(),
                event.control,
                event.gesture,
                event.count.unwrap_or(0)
            ),
            Msg::Timer { .. } => "timer".into(),
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            "t:deck:1 d0 dial:right 2",
            "t:mouse:1 d0 dial:right 1",
            "t:deck:1 d1 dial:right 1",
            "t:deck:1 d1 dial:left 1",
            "t:deck:1 d1 press 0",
            "t:deck:1 d1 dial:left 5",
        ]
    );
}
