// SPDX-License-Identifier: MIT
//! Routes, navigation and what the shell does around the pages.

mod common;

use std::sync::Arc;

use common::open;
use gpui_kit::{AssetSource as _, ElementId, TestAppContext};
use ogm_plugin_api::{DeviceId, Management};
use ogm_ui::assets::{Assets, named_icon};
use ogm_ui::backend::Connection;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::pages::PageKey;
use ogm_ui::platform::{self, FileFilter};
use ogm_ui::route::{MixerView, Route};

const MANAGED: &str = "dummy:virtual:DUMMY0000";
const PAUSED: &str = "logitech:g502-proteus-spectrum:0";
const UNMANAGED: &str = "dummy:virtual:DUMMY0001";

fn id(id: &str) -> DeviceId {
    DeviceId::from_raw(id)
}

/// The sidebar names an item's element after its id, and its group's and menu's position.
fn nav(name: &str, group: usize) -> ElementId {
    ElementId::NamedChild(
        Arc::new(name.to_owned().into()),
        format!("{group}-0").into(),
    )
}

#[gpui_kit::test]
fn every_route_has_its_page(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    let mixer = |view| Route::Mixer {
        view,
        channel: None,
    };
    for (route, key, page) in [
        (Route::Devices, PageKey::Devices, "devices-page"),
        (
            Route::device(id(MANAGED)),
            PageKey::Device(id(MANAGED)),
            "device-page",
        ),
        (
            Route::device(id(PAUSED)),
            PageKey::Manage(id(PAUSED)),
            "manage-page",
        ),
        (
            Route::device(id(UNMANAGED)),
            PageKey::Manage(id(UNMANAGED)),
            "manage-page",
        ),
        (
            Route::device(id("no:such:0")),
            PageKey::NoDevice(id("no:such:0")),
            "",
        ),
        (Route::actions(), PageKey::Actions, "actions-page"),
        (mixer(MixerView::Strips), PageKey::Mixer, "mixer-page"),
        (mixer(MixerView::Programs), PageKey::Mixer, "mixer-page"),
        (mixer(MixerView::Settings), PageKey::Mixer, "mixer-page"),
        (Route::Plugins, PageKey::Plugins, "plugins-page"),
        (Route::Status, PageKey::Status, "status-page"),
    ] {
        app.navigate(route.clone(), cx);
        let shown = app.shell.read_with(cx, |shell, _| shell.page().cloned());
        assert_eq!(shown, Some(key), "{route}");
        if !page.is_empty() {
            assert!(app.find(page, cx).is_some(), "{route}");
        }
    }
}

#[gpui_kit::test]
fn the_sidebar_navigates(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    app.click(nav("nav-mixer", 2), cx);
    assert_eq!(app.route(cx), Route::mixer());
    app.click(nav(&format!("nav-{MANAGED}"), 0), cx);
    assert_eq!(app.route(cx), Route::device(id(MANAGED)));
    app.click(nav(&format!("nav-{UNMANAGED}"), 1), cx);
    assert_eq!(app.route(cx), Route::device(id(UNMANAGED)));
}

#[gpui_kit::test]
fn goes_back_and_forward(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    app.navigate(Route::mixer(), cx);
    // Another view of the same page is no page to go back to.
    let programs = Route::Mixer {
        view: MixerView::Programs,
        channel: None,
    };
    app.navigate(programs.clone(), cx);
    app.navigate(Route::Status, cx);
    app.press("alt-left", cx);
    assert_eq!(app.route(cx), programs);
    app.press("alt-left", cx);
    assert_eq!(app.route(cx), Route::Devices);
    app.press("alt-left", cx);
    assert_eq!(app.route(cx), Route::Devices);
    app.press("alt-right", cx);
    assert_eq!(app.route(cx), programs);
}

#[gpui_kit::test]
fn a_page_outlives_a_lost_connection(cx: &mut TestAppContext) {
    let route = Route::device(id(MANAGED));
    let app = open(MockBackend::demo(), route, cx);
    let page = |cx: &mut TestAppContext| {
        let key = app.shell.read_with(cx, |shell, _| shell.page().cloned());
        (key, app.find("device-page", cx).is_some())
    };
    let shown = (Some(PageKey::Device(id(MANAGED))), true);
    assert_eq!(page(cx), shown);
    app.mock.connection(Connection::Disconnected("gone".into()));
    assert_eq!(page(cx), shown);
    assert!(app.find("not-connected", cx).is_some());
    app.mock.connection(Connection::Demo);
    assert_eq!(page(cx), shown);
    assert!(app.find("not-connected", cx).is_none());
}

#[gpui_kit::test]
fn a_paused_device_has_another_page(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::device(id(MANAGED)), cx);
    let client = cx.update(|cx| app.state.client(cx));
    let paused = client.set_management(id(MANAGED), Management::Paused);
    cx.foreground_executor().block_test(paused).unwrap();
    assert!(app.find("manage-page", cx).is_some());
    assert!(app.find("device-page", cx).is_none());
}

/// Names from the plugins' sources and from the icons to choose for a mixer channel. The
/// fixture's are checked in `mock.rs`.
#[test]
fn named_icons_are_built_in() {
    for name in [
        "speaker",
        "gamepad",
        "chat",
        "music",
        "microphone",
        "globe",
        "headset",
        "bell",
        "play",
        "screen",
        "chart",
        "clock",
        "fan",
        "folder",
        "grid",
        "hash",
        "image",
        "keyboard",
        "lightbulb",
        "list",
        "mouse",
        "muted",
        "pages",
        "settings",
        "sliders",
        "status",
        "timer",
        "toggle",
        "window",
    ] {
        let icon = named_icon(name).unwrap_or_else(|| panic!("{name}"));
        assert!(Assets.load(&icon.path()).unwrap().is_some(), "{name}");
    }
}

#[gpui_kit::test]
fn picks_a_file(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = std::env::temp_dir().join(format!("ogm-ui-pick-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("Curve.TXT");
    std::fs::write(&file, "Preamp: -3 dB").unwrap();
    let pick = |extensions, answer: Option<std::path::PathBuf>| {
        let filter = FileFilter::new("Choose", extensions);
        let picked = cx.spawn(async move |cx| platform::pick_file(filter, &cx).await);
        cx.run_until_parked();
        cx.simulate_path_prompt_response(|_| answer.map(|path| vec![path]));
        cx.foreground_executor().block_test(picked)
    };
    let picked = pick(&["txt"], Some(file.clone())).unwrap().unwrap();
    assert_eq!(
        (picked.name.as_str(), picked.bytes.as_slice()),
        ("Curve.TXT", &b"Preamp: -3 dB"[..])
    );
    assert_eq!(pick(&["txt"], None), Ok(None));
    assert!(pick(&["png"], Some(file)).unwrap_err().contains("png"));
    assert!(pick(&[], Some(folder.join("gone"))).is_err());
    std::fs::remove_dir_all(&folder).unwrap();
}

/// `ui::Page` scrolls to what the keyboard moves to.
#[gpui_kit::test]
fn a_page_follows_the_focus(cx: &mut TestAppContext) {
    let route = Route::Gallery {
        section: Some("canvas".into()),
    };
    let app = open(MockBackend::demo(), route, cx);
    let page = app.find("canvas-page", cx).expect("the page").bounds();
    let in_view = |id: &'static str, cx: &mut TestAppContext| {
        let control = app.find(id, cx).expect(id).bounds();
        page.top() <= control.top() && control.bottom() <= page.bottom()
    };
    let tab_to = |id: &'static str, keys: &str, cx: &mut TestAppContext| {
        for _ in 0..80 {
            app.press(keys, cx);
            if app.find(id, cx).is_some_and(|c| c.focused() == Some(true)) {
                return;
            }
        }
        panic!("Tab does not reach {id}");
    };
    assert!(!in_view("play", cx));
    tab_to("play", "tab", cx);
    assert!(in_view("play", cx));
    assert!(!in_view("select-all", cx));
    tab_to("select-all", "shift-tab", cx);
    assert!(in_view("select-all", cx));
}

#[gpui_kit::test]
fn messages_are_in_the_header_and_go_away(cx: &mut TestAppContext) {
    use std::time::Duration;

    use ogm_ui::notice::{Notice, notify};

    let app = open(MockBackend::demo(), Route::Devices, cx);
    let say = |notice, cx: &mut TestAppContext| cx.update(|cx| notify(notice, cx));
    let pass = |ms, cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    let page = app.find("devices-page", cx).unwrap().bounds();
    say(Notice::success("Kept."), cx);
    let message = app.find("message", cx).unwrap().bounds();
    // It covers nothing, and nothing moves for it.
    assert!(message.bottom() <= page.top());
    assert_eq!(app.find("devices-page", cx).unwrap().bounds(), page);
    pass(1000, cx);
    // The next one takes its place.
    say(Notice::success("Reverted."), cx);
    assert_eq!(app.messages(cx), ["Reverted."]);
    pass(7000, cx);
    assert!(app.messages(cx).is_empty());

    // Errors stay, however long the text is, and what comes together is kept.
    let long = "It does not work. ".repeat(20);
    say(Notice::error("First."), cx);
    say(Notice::error(long.clone()), cx);
    say(Notice::error("First."), cx);
    pass(60_000, cx);
    assert_eq!(app.messages(cx), ["First.", &long]);
    app.click("message-close", cx);
    assert_eq!(app.messages(cx), [long]);
    let message = app.find("message", cx).unwrap().bounds();
    assert!(message.bottom() <= page.top());
    assert!(message.right() <= page.right());
    app.click("message-close", cx);
    assert!(app.find("message", cx).is_none());
}

#[gpui_kit::test]
fn the_sidebar_folds(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    let left = |cx: &mut TestAppContext| app.find("devices-page", cx).unwrap().bounds().left();
    assert_eq!(left(cx), gpui_kit::px(240.));
    app.press("ctrl-b", cx);
    for _ in 0..3 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        cx.run_until_parked();
        left(cx);
    }
    assert_eq!(left(cx), gpui_kit::px(48.));
}
