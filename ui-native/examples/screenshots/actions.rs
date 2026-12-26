// SPDX-License-Identifier: MIT
//! The Actions page, in the order of the pictures of the web UI
//! (`target/gui-shots/before/index.md`, 44 to 74).

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Window, point,
    px,
};
use ogm_plugin_api::DeviceId;
use ogm_protocol::actions::{Instance, Link, PartKind, PortRef};
use ogm_ui::backend::mock::MockBackend;

use super::Step;

const DUMMY: &str = "#page=actions&target=dummy:virtual:DUMMY0000";
const DECK: &str = "#page=actions&target=streamdeck:plus-xl:DEMO";
const KEYBOARD: &str = "#page=actions&target=logitech:g910-orion-spectrum:0";
const HEADSET: &str = "#page=actions&target=steelseries:arctis-nova-pro-wireless:0";
const PAGE: &str = "actions-page";
const EDITOR: &str = "editor-scroll";

type State = (
    &'static str,
    &'static str,
    fn() -> MockBackend,
    &'static [Step],
);

macro_rules! editor {
    ($name:literal, $instance:literal $(, $step:expr)*) => {
        (
            $name,
            DECK,
            MockBackend::demo,
            &[Show(PAGE, $instance), Click($instance) $(, $step)*],
        )
    };
}

pub const STATES: &[State] = {
    use Step::{Click, Daemon, Do, Press, Scroll, Show, Type};
    &[
        ("actions-dummy", DUMMY, MockBackend::demo, &[]),
        (
            "actions-dial",
            DECK,
            MockBackend::demo,
            &[Show(PAGE, "key-dial_6"), Click("key-dial_6")],
        ),
        ("actions-keyboard", KEYBOARD, MockBackend::demo, &[]),
        ("actions-headset", HEADSET, MockBackend::demo, &[]),
        (
            "actions-devices",
            DECK,
            MockBackend::demo,
            &[Click("actions-device")],
        ),
        ("actions-page-media", DECK, media, &[]),
        (
            "actions-search",
            DECK,
            MockBackend::demo,
            &[Press("Search actions"), Type("time")],
        ),
        (
            "actions-armed",
            DECK,
            MockBackend::demo,
            &[Click("action-actions/text")],
        ),
        ("actions-drag", DECK, MockBackend::demo, &[Do(drag)]),
        (
            "actions-placed",
            DECK,
            MockBackend::demo,
            &[Do(drag), Do(drop)],
        ),
        ("actions-key", DECK, MockBackend::demo, &[Click("key-1")]),
        (
            "actions-changed-elsewhere",
            DECK,
            MockBackend::demo,
            &[
                Scroll(PAGE, 5000.),
                Press("New page"),
                Type("Work"),
                Press("Add page"),
                Daemon(|mock| mock.change_actions(|doc| doc.gestures.hold_ms = 600)),
                Scroll(PAGE, -5000.),
            ],
        ),
        (
            "actions-key-empty",
            DECK,
            MockBackend::demo,
            &[Click("key-9")],
        ),
        editor!("actions-edit-media", "instance-media_1"),
        editor!("actions-edit-group", "instance-multi_1"),
        editor!(
            "actions-edit-group-slots",
            "instance-multi_1",
            Scroll(EDITOR, 5000.)
        ),
        editor!("actions-edit-sequence", "instance-sequence_1"),
        editor!("actions-edit-toggle", "instance-toggle_1"),
        editor!("actions-edit-clock", "instance-clock_1"),
        editor!(
            "actions-edit-timezone",
            "instance-clock_1",
            Press("Time zone"),
            Type("Europe/S")
        ),
        editor!("actions-edit-program", "instance-open_app_1"),
        editor!("actions-edit-page", "instance-page_1"),
        editor!("actions-edit-setting", "instance-device_set_1"),
        editor!("actions-edit-image", "instance-display_1"),
        editor!("actions-edit-plugin", "instance-counter_1"),
        (
            "actions-edit-missing",
            DECK,
            missing,
            &[Show(PAGE, "instance-scene_1"), Click("instance-scene_1")],
        ),
        editor!(
            "actions-link-new",
            "instance-media_1",
            Show(EDITOR, "add-link-run"),
            Click("add-link-run"),
            Show(EDITOR, "link-form")
        ),
        editor!(
            "actions-delete",
            "instance-media_1",
            Click("instance-delete")
        ),
        (
            "actions-overview",
            DECK,
            MockBackend::demo,
            &[Show(PAGE, "instance-keys_1")],
        ),
        (
            "actions-overview-end",
            DECK,
            MockBackend::demo,
            &[Scroll(PAGE, 5000.)],
        ),
        (
            "actions-remove-unused",
            DECK,
            MockBackend::demo,
            &[Show(PAGE, "remove-unlinked"), Click("remove-unlinked")],
        ),
        (
            "actions-delete-page",
            DECK,
            MockBackend::demo,
            &[Scroll(PAGE, 5000.), Press("Delete: Media")],
        ),
        (
            "actions-refused",
            DECK,
            broken,
            &[Click("action-actions/text"), Click("key-9"), Click("apply")],
        ),
    ]
};

fn deck() -> DeviceId {
    DeviceId::new("streamdeck", "plus-xl", "DEMO")
}

/// The deck shows its other page.
fn media() -> MockBackend {
    let mock = MockBackend::demo();
    mock.change_actions(|doc| {
        if let Some(pages) = doc.pages.get_mut(&deck()) {
            pages.current = Some("Media".into());
        }
    });
    mock
}

/// An action of a plugin that is not loaded.
fn missing() -> MockBackend {
    let mock = MockBackend::demo();
    mock.change_actions(|doc| {
        let mut scene = Instance::new("scene_1", "obs/scene");
        scene.name = Some("OBS scene".into());
        scene.settings = serde_json::json!({"scene": "Intro"});
        doc.instances.push(scene);
        let port = PortRef::new("run");
        let link = Link::new("scene_1", port, deck(), "17", PartKind::Press);
        doc.links.push(link);
    });
    mock
}

/// With links the daemon refuses, as from a file edited by hand.
fn broken() -> MockBackend {
    let mock = MockBackend::demo();
    mock.change_actions(|doc| {
        let press = doc.links.iter_mut().find(|l| l.part == PartKind::Press);
        press.expect("a link").gesture = Some("triple".into());
        let media = doc
            .links
            .iter_mut()
            .find(|l| l.page.as_deref() == Some("Media"));
        media.expect("a link").page = Some("Gone".into());
    });
    mock
}

/// Takes an action from the library and holds it over a key.
fn drag(window: &mut Window, cx: &mut App) {
    let middle = |id: &'static str| window.find(id).bounds().center();
    let (from, to) = (middle("action-actions/text"), middle("key-9"));
    let down = MouseDownEvent {
        button: MouseButton::Left,
        position: from,
        click_count: 1,
        ..Default::default()
    };
    window.dispatch_event(down.to_platform_input(), cx);
    for position in [from + point(px(8.), px(8.)), to] {
        let moved = MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        };
        window.dispatch_event(moved.to_platform_input(), cx);
    }
}

fn drop(window: &mut Window, cx: &mut App) {
    let up = MouseUpEvent {
        button: MouseButton::Left,
        position: window.find("key-9").bounds().center(),
        click_count: 1,
        ..Default::default()
    };
    window.dispatch_event(up.to_platform_input(), cx);
}
