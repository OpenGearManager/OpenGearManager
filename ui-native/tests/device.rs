// SPDX-License-Identifier: MIT
//! The page of a managed device: settings as a draft, what the daemon answers, the countdown,
//! and the status tab.

mod common;

use std::time::Duration;

use common::{TestApp, open};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{App, AppContext as _, Modifiers, ScrollDelta, TestAppContext, Window, point, px};
use ogm_plugin_api::{DeviceId, Event, Values};
use ogm_protocol::rpc::RpcError;
use ogm_ui::backend::Connection;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::route::Route;
use serde_json::{Value, json};

const DUMMY: &str = "dummy:virtual:DUMMY0000";
const GPU: &str = "nvidia:nvidia-geforce-rtx-3080-ti:GPU-DEMO";
const KEYBOARD: &str = "logitech:g910-orion-spectrum:0";
const HEADSET: &str = "steelseries:arctis-nova-pro-wireless:0";

fn route(id: &str, tab: &str) -> Route {
    Route::Device {
        id: DeviceId::from_raw(id),
        tab: Some(tab.into()),
    }
}

fn demo(id: &str, tab: &str, cx: &mut TestAppContext) -> TestApp {
    let app = open(MockBackend::demo(), route(id, tab), cx);
    // Only an active window tells its fields that they lost the keyboard.
    update(&app, cx, |window, _| window.activate_window());
    app
}

fn update<R>(
    app: &TestApp,
    cx: &mut TestAppContext,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let result = cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    });
    cx.run_until_parked();
    result.unwrap()
}

/// Clicks the last element with this accessible name.
fn press(app: &TestApp, name: &str, cx: &mut TestAppContext) {
    update(app, cx, |window, cx| {
        let found = window.find_all_by_label(name);
        let at = found.last().expect(name).bounds().center();
        window.drag(at, at, cx);
    });
}

fn has(app: &TestApp, name: &str, cx: &mut TestAppContext) -> bool {
    update(app, cx, |window, _| {
        !window.find_all_by_label(name).is_empty()
    })
}

fn keys(app: &TestApp, keys: &str, cx: &mut TestAppContext) {
    for key in keys.split(' ') {
        app.press(key, cx);
    }
}

/// Types over what is in a field.
fn type_into(app: &TestApp, name: &str, text: &str, cx: &mut TestAppContext) {
    press(app, name, cx);
    update(app, cx, |window, cx| {
        let all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        window.press(all, cx);
        window.input(text, cx);
    });
    app.press("enter", cx);
}

/// Brings an element of the page to the middle.
fn scroll_to(app: &TestApp, id: &str, cx: &mut TestAppContext) {
    let page = app.find("device-page", cx).expect("the page").bounds();
    let target = app.find(id.to_owned(), cx).expect(id).bounds();
    let by = page.center().y - target.center().y;
    update(app, cx, |window, cx| {
        window.scroll("device-page", ScrollDelta::Pixels(point(px(0.), by)), cx);
    });
}

fn click(app: &TestApp, id: &str, cx: &mut TestAppContext) {
    scroll_to(app, id, cx);
    app.click(id.to_owned(), cx);
}

/// Everything shown as wrong.
fn problems(app: &TestApp, cx: &mut TestAppContext) -> Vec<String> {
    let text = |a: &ElementSnapshot| a.label().unwrap_or("").to_owned();
    update(app, cx, |window, _| {
        let alerts = window.find_all_by_role(gpui_kit::Role::Alert);
        alerts.iter().map(text).collect()
    })
}

fn dialog_open(app: &TestApp, cx: &mut TestAppContext) -> bool {
    update(app, cx, |window, cx| window.has_active_dialog(cx))
}

/// What was sent to be set.
fn sent(app: &TestApp) -> Vec<Value> {
    let calls = app.mock.calls("device.set");
    calls.into_iter().map(|mut c| c["values"].take()).collect()
}

fn changes(app: &TestApp, id: &str, cx: &TestAppContext) -> usize {
    let id = DeviceId::from_raw(id);
    (app.state.drafts).read_with(cx, |d, _| d.count(&id))
}

fn values(value: Value) -> Values {
    serde_json::from_value(value).expect("an object")
}

#[gpui_kit::test]
fn every_tab_of_every_device_renders(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    let store = &app.state.store;
    let ids: Vec<_> = store.read_with(cx, |s, _| {
        s.listed_devices().map(|d| d.info.id.clone()).collect()
    });
    for id in ids {
        let client = cx.update(|cx| app.state.client(cx));
        let managed = client.set_management(id.clone(), ogm_plugin_api::Management::Managed);
        cx.foreground_executor().block_test(managed).unwrap();
        let described = client.describe(id.clone());
        let descriptor = cx.foreground_executor().block_test(described).unwrap();
        let tabs = descriptor.groups.iter().map(|g| g.key.as_str());
        for tab in tabs.chain([Route::STATUS_TAB]) {
            app.navigate(route(id.as_str(), tab), cx);
            assert!(app.find("device-page", cx).is_some(), "{id} {tab}");
            assert!(app.find("device-loading", cx).is_none(), "{id} {tab}");
            for group in descriptor.groups.iter().filter(|g| g.key == tab) {
                for setting in &group.settings {
                    let row = format!("row-{tab}.{}", setting.key);
                    let shown = app.find(row.clone(), cx).is_some();
                    let path = format!("{tab}.{}", setting.key);
                    let advanced =
                        setting.hints.importance == ogm_plugin_api::schema::Importance::Advanced;
                    let defaults = descriptor.defaults();
                    if !advanced && setting.visible_if.is_none() {
                        assert!(shown, "{id} {row}");
                    }
                    if advanced && descriptor.is_visible(&path, &defaults) {
                        assert!(!shown, "{id} {row}");
                    }
                }
            }
        }
    }
}

#[gpui_kit::test]
fn a_device_without_anything_renders(cx: &mut TestAppContext) {
    use ogm_plugin_api::{Management::Managed, schema::DeviceClass};
    use ogm_ui::backend::mock::device;
    let bare = device("mock:mouse:1", "Mouse", DeviceClass::Mouse, Managed);
    let app = open(
        MockBackend::new(vec![bare]),
        route("mock:mouse:1", "gone"),
        cx,
    );
    assert!(app.find("status-tab", cx).is_some());
    assert!(app.find("apply-bar", cx).is_none());
}

#[gpui_kit::test]
fn changes_are_collected_and_applied(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    assert!(app.find("apply-bar", cx).is_none());
    press(&app, "Enabled", cx);
    type_into(&app, "Name", "Desk unit", cx);
    let bar = app.label("apply-bar", cx);
    assert_eq!(bar.as_deref(), Some("2 unapplied changes"));
    assert!(has(&app, "General, not applied", cx));
    assert!(sent(&app).is_empty());
    app.click("apply", cx);
    let all = json!({ "general.enabled": false, "general.name": "Desk unit" });
    assert_eq!(sent(&app), [all]);
    assert!(app.find("apply-bar", cx).is_none());
    assert_eq!(changes(&app, DUMMY, cx), 0);
    assert!(!has(&app, "Name: undo", cx));
}

#[gpui_kit::test]
fn a_change_taken_back_is_none(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    press(&app, "Enabled", cx);
    press(&app, "Enabled", cx);
    assert!(app.find("apply-bar", cx).is_none());
    type_into(&app, "Name", "x", cx);
    press(&app, "Name: undo", cx);
    assert_eq!(changes(&app, DUMMY, cx), 0);
}

#[gpui_kit::test]
fn changes_survive_other_pages(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    type_into(&app, "Name", "Desk unit", cx);
    app.navigate(Route::Status, cx);
    assert_eq!(changes(&app, DUMMY, cx), 1);
    // Meanwhile something else changes both.
    let id = DeviceId::from_raw(DUMMY);
    let other = values(json!({ "general.name": "Other", "general.enabled": false }));
    app.mock.change_settings(&id, other, false);
    app.navigate(route(DUMMY, "general"), cx);
    assert!(app.find("apply-bar", cx).is_some());
    app.click("apply", cx);
    assert_eq!(sent(&app), [json!({ "general.name": "Desk unit" })]);
    // What the device has by now is no change.
    type_into(&app, "Name", "Again", cx);
    app.navigate(Route::Status, cx);
    let same = values(json!({ "general.name": "Again" }));
    app.mock.change_settings(&id, same, false);
    app.navigate(route(DUMMY, "general"), cx);
    assert!(app.find("apply-bar", cx).is_none());
    assert_eq!(changes(&app, DUMMY, cx), 0);
}

#[gpui_kit::test]
fn discarding_asks_first(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    press(&app, "Enabled", cx);
    app.click("discard", cx);
    assert!(dialog_open(&app, cx));
    app.press("escape", cx);
    assert_eq!(changes(&app, DUMMY, cx), 1);
    app.click("discard", cx);
    app.click("ok", cx);
    assert_eq!(changes(&app, DUMMY, cx), 0);
    assert!(app.find("apply-bar", cx).is_none());
    assert!(!has(&app, "Enabled: undo", cx));
    assert!(sent(&app).is_empty());
}

#[gpui_kit::test]
fn an_invalid_value_is_not_sent(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    type_into(&app, "Asset tag", "abc!", cx);
    assert_eq!(problems(&app, cx).len(), 1);
    assert!(has(&app, "General, needs correction", cx));
    app.click("apply", cx);
    assert!(sent(&app).is_empty());
    // Found again from another tab.
    app.navigate(route(DUMMY, "pointer"), cx);
    let text = app.label("apply-problem", cx).unwrap();
    assert_eq!(text, "Asset tag (General) needs to be corrected first.");
    app.click("show-problem", cx);
    assert_eq!(app.route(cx), route(DUMMY, "general"));
    keys(&app, "ctrl-a", cx);
    update(&app, cx, |window, cx| window.input("AB12", cx));
    app.press("enter", cx);
    app.click("apply", cx);
    assert_eq!(sent(&app), [json!({ "general.tag": "AB12" })]);
}

#[gpui_kit::test]
fn shows_what_the_daemon_refused(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    press(&app, "Enabled", cx);
    app.navigate(route(DUMMY, "pointer"), cx);
    press(&app, "500 Hz", cx);
    let e = RpcError::new(RpcError::VALIDATION, "validation failed").with_data(json!([
        { "path": "pointer.dpi_stages[1]", "reason": "the device has no such stage" },
        { "path": "general.enabled", "reason": "not now" },
    ]));
    app.mock.fail_next("device.set", e);
    app.click("apply", cx);
    // The first one, in the order of the page.
    assert_eq!(app.route(cx), route(DUMMY, "general"));
    assert_eq!(problems(&app, cx), ["Not now."]);
    assert!(has(&app, "General, needs correction", cx));
    assert_eq!(changes(&app, DUMMY, cx), 2);
    app.navigate(route(DUMMY, "pointer"), cx);
    assert_eq!(problems(&app, cx), ["The device has no such stage."]);
    // It may work now.
    app.click("apply", cx);
    assert_eq!(sent(&app).len(), 2);
    assert_eq!(changes(&app, DUMMY, cx), 0);

    press(&app, "250 Hz", cx);
    let before = app.messages(cx).len();
    app.mock
        .fail_next("device.set", RpcError::internal("no luck"));
    app.click("apply", cx);
    assert_eq!(app.messages(cx).len(), before + 1);
    assert_eq!(changes(&app, DUMMY, cx), 1);
}

#[gpui_kit::test]
fn follows_changes_made_elsewhere(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    press(&app, "Enabled", cx);
    let id = DeviceId::from_raw(DUMMY);
    let other = values(json!({ "general.enabled": false, "general.name": "Other" }));
    app.mock.change_settings(&id, other, true);
    cx.run_until_parked();
    // Both have it off now, and the name shown is the new one.
    assert_eq!(changes(&app, DUMMY, cx), 0);
    type_into(&app, "Name", "Other", cx);
    assert_eq!(changes(&app, DUMMY, cx), 0);
}

#[gpui_kit::test]
fn settings_appear_as_others_need_them(cx: &mut TestAppContext) {
    let app = demo(GPU, "fan", cx);
    assert!(app.find("row-fan.curve", cx).is_none());
    press(&app, "Curve", cx);
    assert!(app.find("row-fan.curve", cx).is_some());
    press(&app, "Fixed speed", cx);
    assert!(app.find("row-fan.curve", cx).is_none());
    assert!(app.find("row-fan.speed", cx).is_some());
}

#[gpui_kit::test]
fn advanced_settings_are_hidden_at_first(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "advanced", cx);
    assert!(app.find("row-advanced.firmware_mode", cx).is_none());
    app.click("advanced", cx);
    assert!(app.find("row-advanced.firmware_mode", cx).is_some());
}

#[gpui_kit::test]
fn a_curve_is_changed_with_the_mouse_and_the_keyboard(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "cooling", cx);
    let row = "value-cooling.fan_curve";
    assert!(app.find(row, cx).is_some());
    update(&app, cx, |window, cx| {
        let from = window.find(("curve-point", 1usize)).bounds().center();
        window.drag(from, from + point(px(0.), px(-40.)), cx);
    });
    assert_eq!(changes(&app, DUMMY, cx), 1);
    keys(&app, "up up", cx);
    app.click("apply", cx);
    let curves = sent(&app);
    assert_eq!(curves.len(), 1);
    assert!(curves[0]["cooling.fan_curve"][1][1].as_f64().unwrap() > 50.);
    assert!(app.find("apply-bar", cx).is_none());
}

#[gpui_kit::test]
fn keys_are_painted(cx: &mut TestAppContext) {
    let app = demo(KEYBOARD, "lighting", cx);
    click(&app, "key-w", cx);
    update(&app, cx, |window, cx| {
        let ctrl = Modifiers::secondary_key(cx);
        for key in ["key-a", "key-s"] {
            window.click_with_modifiers(key, ctrl, cx);
        }
    });
    let count = app.label("keys-count", cx).unwrap();
    assert_eq!(count, "3 keys selected, none is set");
    scroll_to(&app, "keys-give", cx);
    type_into(&app, "Color", "#ff5500", cx);
    assert_eq!(app.label("key-w", cx).as_deref(), Some("W: #ff5500"));
    // One key more, in the same color.
    click(&app, "key-d", cx);
    assert_eq!(app.label("key-d", cx).as_deref(), Some("D: not set"));
    click(&app, "keys-give", cx);
    click(&app, "key-w", cx);
    click(&app, "keys-clear", cx);
    app.click("apply", cx);
    let color = "#ff5500";
    let sent = sent(&app).remove(0)["lighting.per_key.colors"].take();
    assert_eq!(sent, json!({ "a": color, "s": color, "d": color }));
}

#[gpui_kit::test]
fn the_page_follows_the_focus_to_a_curve(cx: &mut TestAppContext) {
    let app = demo(GPU, "fan", cx);
    press(&app, "Curve", cx);
    // The window is too low for all of it.
    cx.simulate_window_resize(app.window, gpui_kit::size(px(1000.), px(420.)));
    let page = app.find("device-page", cx).unwrap().bounds();
    for _ in 0..60 {
        app.press("tab", cx);
        let point = app.find(("curve-point", 0usize), cx).expect("a point");
        if point.focused() == Some(true) {
            let at = point.bounds();
            assert!(page.top() <= at.top() && at.bottom() <= page.bottom());
            return;
        }
    }
    panic!("Tab does not reach the curve");
}

// ---- the countdown

fn overclock(app: &TestApp, cx: &mut TestAppContext) {
    type_into(app, "Graphics clock offset", "100", cx);
    app.click("apply", cx);
    assert!(dialog_open(app, cx));
}

fn wait(seconds: u64, cx: &mut TestAppContext) {
    for _ in 0..seconds * 4 {
        cx.executor().advance_clock(Duration::from_millis(250));
        cx.run_until_parked();
    }
}

fn invoked(app: &TestApp) -> Vec<Value> {
    let calls = app.mock.calls("device.action");
    calls.into_iter().map(|mut c| c["action"].take()).collect()
}

#[gpui_kit::test]
fn a_risky_change_must_be_confirmed(cx: &mut TestAppContext) {
    let app = demo(GPU, "tuning", cx);
    overclock(&app, cx);
    let left = app.label("countdown", cx).unwrap();
    assert_eq!(left, "Reverting in 20 s.");
    wait(5, cx);
    let left = app.label("countdown", cx).unwrap();
    assert_eq!(left, "Reverting in 15 s.");
    app.click("ok", cx);
    assert!(!dialog_open(&app, cx));
    assert_eq!(invoked(&app), ["confirm_tuning"]);
    assert_eq!(app.messages(cx).len(), 1);
    // The countdown is over.
    wait(20, cx);
    assert_eq!(invoked(&app), ["confirm_tuning"]);
    assert!(app.find("apply-bar", cx).is_none());
}

#[gpui_kit::test]
fn closing_the_countdown_reverts(cx: &mut TestAppContext) {
    let app = demo(GPU, "tuning", cx);
    overclock(&app, cx);
    app.press("escape", cx);
    assert!(!dialog_open(&app, cx));
    assert_eq!(invoked(&app), ["revert_tuning"]);
    // The device said that it has the old value again.
    assert!(app.find("apply-bar", cx).is_none());
    type_into(&app, "Graphics clock offset", "0", cx);
    assert_eq!(changes(&app, GPU, cx), 0);
}

#[gpui_kit::test]
fn the_countdown_ends_by_itself(cx: &mut TestAppContext) {
    let app = demo(GPU, "tuning", cx);
    overclock(&app, cx);
    // It is not the page's.
    app.navigate(Route::Status, cx);
    wait(21, cx);
    assert!(!dialog_open(&app, cx));
    assert!(invoked(&app).is_empty(), "the device does it");
    // It has the old value again.
    app.navigate(route(GPU, "tuning"), cx);
    assert!(app.find("apply-bar", cx).is_none());
    type_into(&app, "Graphics clock offset", "0", cx);
    assert_eq!(changes(&app, GPU, cx), 0);
}

// ---- reading the device

#[gpui_kit::test]
fn says_why_a_device_cannot_be_read(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    let e = RpcError::internal("i/o error: Permission denied (os error 13)");
    app.mock.fail_next("device.describe", e);
    app.navigate(route(DUMMY, "general"), cx);
    assert!(app.find("device-loading", cx).is_none());
    assert!(app.find("row-general.enabled", cx).is_none());
    app.click("try-again", cx);
    assert!(app.find("row-general.enabled", cx).is_some());
    assert!(app.find("try-again", cx).is_none());
}

#[gpui_kit::test]
fn a_new_connection_keeps_the_changes(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    press(&app, "Enabled", cx);
    app.mock.connection(Connection::Disconnected("gone".into()));
    cx.run_until_parked();
    app.mock.connection(Connection::Demo);
    assert!(app.find("apply-bar", cx).is_some());
    assert_eq!(changes(&app, DUMMY, cx), 1);
    let reads = app.mock.calls("device.get").len();
    assert_eq!(reads, 2);
    // A new descriptor too.
    let device = DeviceId::from_raw(DUMMY);
    app.mock.event(Event::DescriptorChanged { device });
    cx.run_until_parked();
    assert_eq!(app.mock.calls("device.get").len(), reads + 1);
    assert_eq!(changes(&app, DUMMY, cx), 1);
}

// ---- status and actions

#[gpui_kit::test]
fn shows_the_state(cx: &mut TestAppContext) {
    let app = demo(DUMMY, Route::STATUS_TAB, cx);
    let battery = app.label("state-battery_level", cx).unwrap();
    assert!(battery.starts_with("Battery: ") && battery.ends_with('%'));
    let label = app.label("control-k4", cx).unwrap();
    assert_eq!(label, "K4: Copy");
    // Again after a while, and at once when the device says so.
    let reads = app.mock.calls("device.state").len();
    wait(2, cx);
    assert_eq!(app.mock.calls("device.state").len(), reads + 1);
    app.mock.event(Event::StateChanged {
        device: DeviceId::from_raw(DUMMY),
        values: values(json!({ "battery_level": 7 })),
    });
    let label = app.label("state-battery_level", cx);
    assert_eq!(label.as_deref(), Some("Battery: 7%"));
    // Not when the tab is not shown.
    app.navigate(route(DUMMY, "general"), cx);
    let reads = app.mock.calls("device.state").len();
    wait(4, cx);
    assert_eq!(app.mock.calls("device.state").len(), reads);
}

#[gpui_kit::test]
fn empty_texts_have_no_tile(cx: &mut TestAppContext) {
    let app = demo(GPU, Route::STATUS_TAB, cx);
    assert!(app.find("state", cx).is_some());
    let name = "Features without support: ";
    assert!(!has(&app, name, cx));
}

#[gpui_kit::test]
fn runs_actions_with_arguments_and_lists_input(cx: &mut TestAppContext) {
    let app = demo(DUMMY, Route::STATUS_TAB, cx);
    click(&app, "action-sim.press", cx);
    click(&app, "run-sim.press", cx);
    let args = app.mock.calls("device.action")[0]["args"].clone();
    assert_eq!(args["control"], "k1");
    assert_eq!(app.messages(cx).len(), 1);
    let newest = app.label(("input", 0usize), cx);
    assert_eq!(newest.as_deref(), Some("K1: released"));
    let older = app.label(("input", 1usize), cx);
    assert_eq!(older.as_deref(), Some("K1: pressed"));
    // More than "done" stays to be read.
    click(&app, "action-echo", cx);
    type_into(&app, "Echo", "hello", cx);
    click(&app, "run-echo", cx);
    assert_eq!(app.label("result-echo", cx).as_deref(), Some("hello"));
}

#[gpui_kit::test]
fn a_dangerous_action_asks_first(cx: &mut TestAppContext) {
    let app = demo(DUMMY, Route::STATUS_TAB, cx);
    click(&app, "action-reset", cx);
    assert!(dialog_open(&app, cx));
    assert!(invoked(&app).is_empty());
    app.press("escape", cx);
    assert!(invoked(&app).is_empty());
    click(&app, "action-reset", cx);
    app.click("ok", cx);
    assert_eq!(invoked(&app), ["reset"]);
}

#[gpui_kit::test]
fn says_that_an_action_failed(cx: &mut TestAppContext) {
    let app = demo(HEADSET, Route::STATUS_TAB, cx);
    let e = RpcError::new(RpcError::DISCONNECTED, "device disconnected");
    app.mock.fail_next("device.action", e);
    click(&app, "action-control.draw", cx);
    assert_eq!(app.messages(cx).len(), 1);
    click(&app, "edit-in-actions", cx);
    let device = Some(DeviceId::from_raw(HEADSET));
    assert_eq!(app.route(cx), Route::Actions { device });
}

#[gpui_kit::test]
fn works_with_the_keyboard_alone(cx: &mut TestAppContext) {
    let app = demo(DUMMY, "general", cx);
    let tab_to = |name: &str, cx: &mut TestAppContext| {
        for _ in 0..60 {
            app.press("tab", cx);
            let focused = update(&app, cx, |window, _| {
                let found = window.find_all_by_label(name);
                found.iter().any(|e| e.focused() == Some(true))
            });
            if focused {
                return;
            }
        }
        panic!("Tab does not reach {name}");
    };
    tab_to("Enabled", cx);
    app.press("space", cx);
    tab_to("Discard…", cx);
    tab_to("Apply", cx);
    app.press("enter", cx);
    assert_eq!(sent(&app), [json!({ "general.enabled": false })]);
}
