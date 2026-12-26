// SPDX-License-Identifier: MIT
//! The tests of the old TypeScript UI (`actions.test.ts`, removed), one for one and in its order.
//! Tests of the entity are in `tests/actions_store.rs`.

use ogm_plugin_api::schema::{Field, Kind};
use ogm_plugin_api::{DeviceDescriptor, DeviceId};
use ogm_protocol::actions::{
    ActionType, ActionsDocument, AutolinkRequest, Control, Delivery, DevicePages, GestureTimings,
    Instance, LightCaps, Link, Part, PartKind, Port, PortRef, ProviderTypes, ScreenCaps,
    SettingsComponent, SlotGroup, SlotRef, attrs, autolink, find_type, propose, split_action_id,
};
use serde_json::json;

use super::edit::*;

fn dev() -> DeviceId {
    DeviceId::new("dummy", "virtual", "D1")
}

fn folder() -> ActionType {
    let title = Field::new("title", "Title", Kind::string()).default_value("");
    let press = Port::input("press", "Press")
        .attr(attrs::DEFAULT)
        .accepts(vec![Delivery::Button, Delivery::Pulse]);
    let keys = SlotGroup::new("keys", "Keys")
        .max(2)
        .port(press)
        .port(Port::screen("screen", "Image").attr(attrs::DEFAULT));
    ActionType::new("folder", "Folder")
        .icon("folder")
        .settings(Kind::Struct {
            fields: vec![title],
        })
        .settings_component(SettingsComponent {
            component: "actions/page".into(),
            height: 300,
        })
        .port(Port::input("open", "Open").attr(attrs::DEFAULT))
        .slot_group(keys)
}

fn emote() -> ActionType {
    let input = |id: &str, label: &str, attr: &str| Port::input(id, label).attr(attr);
    ActionType::new("emote", "Emote")
        .port(input("send", "Send", attrs::DEFAULT).attr(attrs::PRESS))
        .port(input("next", "Next", attrs::DIAL_RIGHT).optional())
        .port(input("prev", "Previous", attrs::DIAL_LEFT).optional())
        .port(Port::screen("emote", "Emote").attr("min_size:48x48"))
        .port(
            Port::light("status", "Status")
                .attr(attrs::RGB)
                .attr(attrs::MONO),
        )
}

fn types() -> Vec<ProviderTypes> {
    let of = |provider: &str, ty| ProviderTypes {
        provider: provider.into(),
        name: "".into(),
        types: vec![ty],
    };
    vec![of("actions", folder()), of("demo", emote())]
}

fn screen(width: u32, height: u32) -> Part {
    Part::Screen(ScreenCaps::new(width, height))
}

fn control(id: &str, parts: Vec<Part>) -> Control {
    let mut control = Control::new(id, id);
    control.parts = parts;
    control
}

fn deck_key() -> Control {
    control("3", vec![Part::Press, screen(72, 72)])
}

fn dial() -> Control {
    let touch = Part::Touch {
        width: 200,
        height: 100,
    };
    let turn = Part::Turn { detents: None };
    control("dial_0", vec![turn, Part::Press, touch, screen(200, 100)])
}

fn g_key(light: LightCaps) -> Control {
    control("g1", vec![Part::Press, Part::Light(light)])
}

fn links(ty: &ActionType, control: &Control) -> Vec<(String, PartKind, Option<String>)> {
    let links = autolink(ty, control, None).into_iter();
    links
        .map(|l| (l.port.to_string(), l.part, l.gesture))
        .collect()
}

fn link(port: &str, part: PartKind, gesture: &str) -> (String, PartKind, Option<String>) {
    let gesture = (!gesture.is_empty()).then(|| gesture.to_owned());
    (port.to_owned(), part, gesture)
}

fn port(id: &str) -> PortRef {
    PortRef::new(id)
}

fn slot(index: u32, port: &str) -> PortRef {
    PortRef::slot("keys", index, port)
}

fn document() -> ActionsDocument {
    let mut folder = Instance::new("folder_1", "actions/folder");
    folder.settings = json!({"title": "Media"});
    folder.slots.insert("keys".into(), 2);
    let l = |instance: &str, port: PortRef, control: &str, part| {
        Link::new(instance, port, dev(), control, part)
    };
    let mut open = l("folder_1", port("open"), "g1", PartKind::Press).gesture("hold");
    open.hold_ms = Some(800);
    ActionsDocument {
        instances: vec![folder, Instance::new("emote_1", "demo/emote")],
        links: vec![
            l("folder_1", slot(1, "press"), "3", PartKind::Press)
                .gesture("press")
                .delivery(Delivery::Button)
                .page("Media"),
            l("folder_1", slot(1, "screen"), "3", PartKind::Screen).page("Media"),
            open,
            l("emote_1", port("next"), "dial_0", PartKind::Turn).gesture("dial:right"),
        ],
        pages: [(
            dev(),
            DevicePages {
                pages: vec!["Main".into(), "Media".into()],
                current: Some("Media".into()),
            },
        )]
        .into(),
        gestures: GestureTimings {
            hold_ms: 600,
            double_ms: 250,
        },
    }
}

// ---- auto-link

#[test]
fn links_a_deck_key() {
    use PartKind::*;
    assert_eq!(
        links(&emote(), &deck_key()),
        [link("send", Press, "press"), link("emote", Screen, "")]
    );
    // Too small for `min_size:48x48`.
    let tiny = control("k", vec![Part::Press, screen(32, 32)]);
    assert_eq!(links(&emote(), &tiny).len(), 1);
    // Deliveries: the port's first choice, a pulse for derived gestures.
    let both = || vec![Delivery::Button, Delivery::Pulse];
    let talk = ActionType::new("ptt", "Push to talk")
        .port(
            Port::input("talk", "Talk")
                .attr(attrs::DEFAULT)
                .accepts(both()),
        )
        .port(Port::input("lock", "Lock").attr("hold").accepts(both()))
        .port(
            Port::input("only", "Button only")
                .attr("double")
                .accepts(vec![Delivery::Button]),
        );
    let deliveries: Vec<_> = autolink(&talk, &deck_key(), None)
        .into_iter()
        .map(|l| (l.gesture.unwrap(), l.delivery.unwrap()))
        .collect();
    assert_eq!(
        deliveries,
        [
            ("press".to_owned(), Delivery::Button),
            ("hold".to_owned(), Delivery::Pulse),
            ("double".to_owned(), Delivery::Button)
        ]
    );
}

#[test]
fn links_a_dial() {
    use PartKind::*;
    let input = |id: &str, attr: &str| Port::input(id, id).attr(attr);
    let volume = ActionType::new("volume", "Volume")
        .port(input("up", "dial:right"))
        .port(input("down", "dial:left"))
        .port(input("toggle", "default"))
        .port(input("mute", "dial:press"))
        .port(input("tap", "touch:tap"))
        .port(Port::screen("level", "Level").attr("prefers:tall"))
        .port(Port::screen("strip", "Strip").attr("prefers:wide"));
    assert_eq!(
        links(&volume, &dial()),
        [
            link("up", Turn, "dial:right"),
            link("down", Turn, "dial:left"),
            link("mute", Press, "press"),
            link("tap", Touch, "touch:tap"),
            link("strip", Screen, "")
        ]
    );
    // On a key the default port takes the press, `dial:press` is not used.
    assert_eq!(
        links(&volume, &deck_key()),
        [link("toggle", Press, "press"), link("level", Screen, "")]
    );
    // Without a `dial:press` port the dial's press goes to the default port.
    assert_eq!(
        links(&emote(), &dial()),
        [
            link("send", Press, "press"),
            link("next", Turn, "dial:right"),
            link("prev", Turn, "dial:left"),
            link("emote", Screen, "")
        ]
    );
}

#[test]
fn links_a_g_key_with_an_rgb_light() {
    use PartKind::*;
    assert_eq!(
        links(&emote(), &g_key(LightCaps::Rgb)),
        [link("send", Press, "press"), link("status", Light, "")]
    );
}

#[test]
fn falls_back_from_rgb_to_mono_to_on_off_lights() {
    let ty = |ports: Vec<Port>| {
        let ty = ActionType::new("t", "T");
        ports.into_iter().fold(ty, ActionType::port)
    };
    let rgb_only = ty(vec![Port::light("color", "Color").attr("rgb")]);
    let degrades = ty(vec![Port::light("color", "Color").attr("rgb").attr("mono")]);
    let any = ty(vec![Port::light("on", "On")]);
    for light in [
        LightCaps::Rgb,
        LightCaps::Mono { levels: 8 },
        LightCaps::OnOff,
    ] {
        let key = g_key(light);
        assert_eq!(links(&degrades, &key).len(), 1);
        assert_eq!(links(&any, &key).len(), 1);
        let rgb = usize::from(light == LightCaps::Rgb);
        assert_eq!(links(&rgb_only, &key).len(), rgb);
    }
    let several = ty(vec![
        Port::light("plain", "Plain").attr("default"),
        Port::light("dim", "Dim").attr("mono"),
        Port::light("color", "Color").attr("rgb"),
    ]);
    let first = |light| links(&several, &g_key(light))[0].0.clone();
    assert_eq!(first(LightCaps::Rgb), "color");
    assert_eq!(first(LightCaps::Mono { levels: 2 }), "dim");
    assert_eq!(first(LightCaps::OnOff), "dim");
}

#[test]
fn proposes_slots_existing_instances_and_displaced_links() {
    let ty = folder();
    let mut doc = ActionsDocument::default();
    let mut req = AutolinkRequest {
        action: "actions/folder".into(),
        device: dev(),
        control: "3".into(),
        instance: None,
        slot: None,
        page: Some("Main".into()),
    };
    // Top-level ports first.
    let p = propose(&doc, &ty, &req, &deck_key()).unwrap();
    assert!(p.new);
    assert_eq!(p.instance.id, "folder_1");
    assert_eq!(p.links.len(), 1);
    assert_eq!(p.links[0].port, port("open"));
    assert_eq!(p.links[0].page.as_deref(), Some("Main"));

    // A slot: the slot count grows to reach it.
    req.slot = Some(SlotRef::new("keys", 0));
    let p = propose(&doc, &ty, &req, &deck_key()).unwrap();
    assert_eq!(p.instance.slots["keys"], 1);
    let of = |l: &Link| (l.port.to_string(), l.part, l.delivery);
    assert_eq!(
        p.links.iter().map(of).collect::<Vec<_>>(),
        [
            (
                "keys[0].press".to_owned(),
                PartKind::Press,
                Some(Delivery::Button)
            ),
            ("keys[0].screen".to_owned(), PartKind::Screen, None)
        ]
    );
    doc.instances = vec![p.instance];
    doc.links = p.links;

    // The existing instance on another key, next slot.
    req.instance = Some("folder_1".into());
    req.slot = Some(SlotRef::new("keys", 1));
    req.control = "4".into();
    let p = propose(&doc, &ty, &req, &deck_key()).unwrap();
    assert!(!p.new);
    assert_eq!(p.instance.slots["keys"], 2);
    assert!(p.displaced.is_empty());
    // At most two slots.
    let mut more = req.clone();
    more.slot = Some(SlotRef::new("keys", 2));
    let e = propose(&doc, &ty, &more, &deck_key()).unwrap_err();
    assert!(e.contains("`keys` has at most 2 slots"), "{e}");
    let mut gone = req.clone();
    gone.instance = Some("nope".into());
    let e = propose(&doc, &ty, &gone, &deck_key()).unwrap_err();
    assert!(e.contains("no instance `nope`"), "{e}");

    // Another action on the same key on the same page takes the screen over.
    let mut other = req.clone();
    other.action = "demo/emote".into();
    other.instance = None;
    other.slot = None;
    other.control = "3".into();
    let p = propose(&doc, &emote(), &other, &deck_key()).unwrap();
    assert_eq!(p.displaced.len(), 1);
    assert_eq!(p.displaced[0].port.to_string(), "keys[0].screen");
    let mut merged = doc.clone();
    apply_proposal(&mut merged, &p);
    let ports: Vec<_> = merged.links.iter().map(|l| l.port.to_string()).collect();
    assert_eq!(ports, ["keys[0].press", "send", "emote"]);
    let ids: Vec<_> = merged.instances.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["folder_1", "emote_1"]);

    // A type with only slot groups: its first group's first unlinked slot.
    let mut only_slots = folder();
    only_slots.ports.clear();
    let mut next = req.clone();
    next.slot = None;
    next.page = None;
    next.control = "5".into();
    let p = propose(&doc, &only_slots, &next, &deck_key()).unwrap();
    assert_eq!(p.links[0].port.to_string(), "keys[1].press");
}

// ---- actions document

#[test]
fn names_action_ids_and_instances_like_the_router() {
    assert_eq!(
        split_action_id("example/com.x/y"),
        Some(("example", "com.x/y"))
    );
    assert_eq!(split_action_id("keys"), None);
    assert_eq!(split_action_id("/keys"), None);
    assert!(find_type(&types(), "actions/folder").is_some());
    assert!(find_type(&types(), "other/folder").is_none());
    let doc = document();
    assert_eq!(doc.new_instance_id("actions/folder"), "folder_2");
    assert_eq!(doc.new_instance_id("example/com.Some.X"), "com_some_x_1");
}

#[test]
fn checks_documents() {
    let doc = document();
    assert!(doc.check(&types()).is_empty());
    assert!(doc.check(&[]).is_empty());

    let mut bad = doc;
    bad.instances.push(Instance::new("emote_1", "nope"));
    bad.instances[0].settings = json!({"title": 5});
    bad.instances[0].slots.insert("keys".into(), 3);
    let l = |instance: &str, port: PortRef, control: &str, part| {
        Link::new(instance, port, dev(), control, part)
    };
    bad.links.extend([
        l("ghost", port("x"), "3", PartKind::Press),
        l("folder_1", slot(1, "screen"), "3", PartKind::Screen).page("Media"),
        l("folder_1", port("open"), "3", PartKind::Screen),
        l("emote_1", port("send"), "3", PartKind::Turn),
        l("folder_1", port("open"), "3", PartKind::Press)
            .gesture("dial:left")
            .delivery(Delivery::Button)
            .page("Gone"),
        l("folder_1", slot(5, "press"), "4", PartKind::Press),
    ]);
    bad.pages.get_mut(&dev()).unwrap().current = Some("Nope".into());
    bad.gestures.hold_ms = 0;
    let errors: Vec<String> = bad.check(&types()).iter().map(|e| e.to_string()).collect();
    for expected in [
        "instances[2]: duplicate id `emote_1`",
        "instances[2]: action `nope` is not `<provider>/<type>`",
        "instances[0].settings",
        "instances[0].slots.keys: 3 slots outside 0..=2",
        "links[4]: unknown instance `ghost`",
        "links[5]: the screen of `dummy:virtual:D1` / `3` has another link on this page",
        "links[6]: a `screen` part cannot link to the Input port `open`",
        "links[7]: a link from a `turn` part needs a gesture",
        "links[8]: device `dummy:virtual:D1` has no page `Gone`",
        "links[8]: `dial:left` is not a gesture of a `press` part",
        "links[8]: port `open` does not take Button delivery",
        "links[9]: instance `folder_1` has no slot for `keys[5].press`",
        "pages.dummy:virtual:D1: current page `Nope` is not a page",
        "gestures: times must be > 0",
    ] {
        assert!(
            errors.iter().any(|e| e.starts_with(expected)),
            "missing {expected} in {errors:#?}"
        );
    }
    assert_eq!(errors.len(), 14);
}

/// The old UI had to normalize documents to compare them; here serde and `==` do it.
#[test]
fn normalizes_like_serde_and_compares_drafts() {
    let read = |v| serde_json::from_value::<ActionsDocument>(v).unwrap();
    let empty =
        json!({"gestures": {"hold_ms": 500, "double_ms": 300}, "instances": [], "pages": {}});
    assert_eq!(read(json!({})), read(empty));
    assert_eq!(
        serde_json::to_value(ActionsDocument::default()).unwrap(),
        json!({})
    );
    let doc = document();
    let mut with_nulls = serde_json::to_value(&doc).unwrap();
    with_nulls["instances"][1] = json!({"id": "emote_1", "action": "demo/emote", "settings": null, "slots": {}, "name": null});
    assert_eq!(doc, read(with_nulls));
    let mut other = doc.clone();
    other.gestures.hold_ms = 601;
    assert_ne!(doc, other);
}

#[test]
fn edits_slots_pages_and_links() {
    let ty = folder();
    let mut doc = document();
    // Removing slot 0 moves slot 1's links down.
    remove_slot(&mut doc, "folder_1", &ty, "keys", 0);
    assert_eq!(doc.instances[0].slots["keys"], 1);
    let in_slots = doc.links.iter().filter(|l| l.port.slot.is_some());
    let ports: Vec<_> = in_slots.map(|l| l.port.to_string()).collect();
    assert_eq!(ports, ["keys[0].press", "keys[0].screen"]);
    add_slot(&mut doc, "folder_1", &ty, "keys");
    add_slot(&mut doc, "folder_1", &ty, "keys"); // max 2
    assert_eq!(doc.instances[0].slots["keys"], 2);

    assert!(rename_page(&mut doc, &dev(), "Media", "Music"));
    assert_eq!(pages_of(&doc, &dev()), ["Main", "Music"]);
    assert_eq!(doc.pages[&dev()].current.as_deref(), Some("Music"));
    assert_eq!(page_links(&doc, &dev(), "Music").count(), 2);
    delete_page(&mut doc, &dev(), "Music");
    assert_eq!(pages_of(&doc, &dev()), ["Main"]);
    assert_eq!(doc.pages[&dev()].current, None);
    assert!(doc.links.iter().all(|l| l.page.is_none()));
    let mut none = doc.clone();
    delete_page(&mut none, &dev(), "Main");
    assert!(none.pages.is_empty());

    // A screen part has one owner per page.
    let a = Link::new("folder_1", slot(0, "screen"), dev(), "7", PartKind::Screen);
    let b = Link::new("emote_1", port("emote"), dev(), "7", PartKind::Screen);
    add_link(&mut doc, a.clone());
    add_link(&mut doc, b.clone());
    assert_eq!(doc.displaced(&[a]).len(), 1);
    let on_7: Vec<_> = doc.links.iter().filter(|l| l.control == "7").collect();
    assert_eq!(on_7, [&b]);
}

// ---- mock fixture

#[test]
fn the_fixture_has_a_valid_document_whose_links_fit_the_controls() {
    #[derive(serde::Deserialize)]
    struct Device {
        info: ogm_plugin_api::DeviceInfo,
        descriptor: DeviceDescriptor,
    }
    #[derive(serde::Deserialize)]
    struct Fixture {
        devices: Vec<Device>,
        action_types: Vec<ProviderTypes>,
        actions: ActionsDocument,
    }
    let text = include_str!("../backend/mock/fixture.json");
    let fixture: Fixture = serde_json::from_str(text).unwrap();
    let errors = fixture.actions.check(&fixture.action_types);
    assert!(errors.is_empty(), "{errors:?}");
    for l in &fixture.actions.links {
        // One device is missing on purpose.
        let Some(device) = fixture.devices.iter().find(|d| d.info.id == l.device) else {
            continue;
        };
        let control = device.descriptor.control(&l.control);
        let control = control.unwrap_or_else(|| panic!("no {} / {}", l.device, l.control));
        assert!(control.has(l.part), "{}.{}", l.control, l.part);
    }
}

// ---- unlinked instances

fn with_unlinked() -> ActionsDocument {
    let ids = [
        ("a", "actions/keys"),
        ("b", "actions/text"),
        ("c", "gone/type"),
    ];
    ActionsDocument {
        instances: ids.map(|(id, action)| Instance::new(id, action)).into(),
        links: vec![Link::new("a", port("run"), dev(), "k1", PartKind::Press)],
        ..Default::default()
    }
}

#[test]
fn unlinked_instances_are_the_ones_no_link_points_at() {
    let doc = with_unlinked();
    let ids: Vec<_> = unlinked(&doc).iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["b", "c"]);
}

#[test]
fn unlinked_instances_are_removed_links_and_the_rest_untouched() {
    let mut doc = with_unlinked();
    remove_unlinked(&mut doc);
    let ids: Vec<_> = doc.instances.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["a"]);
    assert_eq!(doc.links, with_unlinked().links);
    let once = doc.clone();
    remove_unlinked(&mut doc);
    assert_eq!(doc, once);
}

// ---- new here

#[test]
fn a_changed_link_keeps_its_place_and_takes_over_a_screen() {
    let mut doc = document();
    let old = doc.links[2].clone();
    let new = old.clone().gesture("double");
    replace_link(&mut doc, &old, new.clone());
    assert_eq!(doc.links[2], new);
    assert_eq!(doc.links.len(), 4);
    // Onto the screen that `folder_1` has on this page.
    let other = Link::new("emote_1", port("emote"), dev(), "9", PartKind::Screen);
    add_link(&mut doc, other.clone());
    let mut moved = other.clone().page("Media");
    moved.control = "3".into();
    replace_link(&mut doc, &other, moved.clone());
    let screens = doc.links.iter().filter(|l| l.part == PartKind::Screen);
    assert_eq!(screens.collect::<Vec<_>>(), [&moved]);
    // The same as another one: one of them stays.
    let first = doc.links[0].clone();
    replace_link(&mut doc, &new, first.clone());
    assert_eq!(doc.links.iter().filter(|l| **l == first).count(), 1);
}

#[test]
fn controls_swap_what_the_page_shows_or_nothing() {
    let mut doc = document();
    let empty = control("4", vec![Part::Press, screen(72, 72)]);
    swap_controls(
        &mut doc,
        &types(),
        &dev(),
        Some("Media"),
        &deck_key(),
        &empty,
    )
    .unwrap();
    let controls: Vec<_> = doc.links.iter().map(|l| l.control.as_str()).collect();
    assert_eq!(controls, ["4", "4", "g1", "dial_0"]);
    // Another page shows only the links of every page.
    swap_controls(
        &mut doc,
        &types(),
        &dev(),
        Some("Main"),
        &empty,
        &deck_key(),
    )
    .unwrap();
    assert_eq!(doc.links[0].control, "4");
    // A turn does not fit on a key: nothing is moved.
    let before = doc.clone();
    let stuck = swap_controls(&mut doc, &types(), &dev(), Some("Media"), &empty, &dial());
    assert_eq!(stuck.unwrap_err().part, PartKind::Turn);
    assert_eq!(doc, before);
}

#[test]
fn pages_need_names_of_their_own_and_move() {
    let mut doc = document();
    assert!(!add_page(&mut doc, &dev(), "Main"));
    assert!(!add_page(&mut doc, &dev(), ""));
    assert!(add_page(&mut doc, &dev(), "Games"));
    assert!(!rename_page(&mut doc, &dev(), "Games", "Main"));
    move_page(&mut doc, &dev(), "Games", -1);
    move_page(&mut doc, &dev(), "Main", -1); // already first
    assert_eq!(pages_of(&doc, &dev()), ["Main", "Games", "Media"]);
}
