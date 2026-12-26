// SPDX-License-Identifier: MIT
//! The device list with made-up devices.

mod common;

use common::{TestApp, open};
use gpui_kit::{AssetSource as _, TestAppContext};
use ogm_plugin_api::schema::DeviceClass;
use ogm_plugin_api::{DeviceId, Management};
use ogm_protocol::rpc::RpcError;
use ogm_ui::assets::Assets;
use ogm_ui::backend::Connection;
use ogm_ui::backend::mock::{MockBackend, device};
use ogm_ui::pages::devices::class_icon;
use ogm_ui::route::Route;
use serde_json::json;

const MOUSE: &str = "mock:mouse:1";

fn mouse() -> ogm_protocol::api::DeviceSummary {
    device(MOUSE, "Mouse", DeviceClass::Mouse, Management::Managed)
}

fn with_mouse(cx: &mut TestAppContext) -> TestApp {
    open(MockBackend::new(vec![mouse()]), Route::Devices, cx)
}

#[gpui_kit::test]
fn follows_devices_that_come_and_go(cx: &mut TestAppContext) {
    let app = with_mouse(cx);
    assert_eq!(app.label(MOUSE, cx).as_deref(), Some("Mouse, Connected"));
    assert!(app.find("mock:headset:1", cx).is_none());

    app.mock.add(device(
        "mock:headset:1",
        "Headset",
        DeviceClass::Headset,
        Management::Unmanaged,
    ));
    let label = app.label("mock:headset:1", cx);
    assert_eq!(label.as_deref(), Some("Headset, Not managed"));

    app.mock.remove(&DeviceId::from_raw(MOUSE));
    assert!(app.find(MOUSE, cx).is_none());
}

#[gpui_kit::test]
fn pauses_and_resumes(cx: &mut TestAppContext) {
    let app = with_mouse(cx);
    app.click("manage-mock:mouse:1", cx);
    assert_eq!(app.label(MOUSE, cx).as_deref(), Some("Mouse, Paused"));
    app.click("manage-mock:mouse:1", cx);
    assert_eq!(app.label(MOUSE, cx).as_deref(), Some("Mouse, Connected"));
    let sent = app.mock.calls("device.manage");
    let one = |management| json!({ "device": MOUSE, "management": management });
    assert_eq!(sent, [one("paused"), one("managed")]);
}

#[gpui_kit::test]
fn a_refused_change_changes_nothing(cx: &mut TestAppContext) {
    let app = with_mouse(cx);
    let refused = RpcError::new(RpcError::PERMISSION_DENIED, "not allowed");
    app.mock.fail_next("device.manage", refused);
    app.click("manage-mock:mouse:1", cx);
    assert_eq!(app.label(MOUSE, cx).as_deref(), Some("Mouse, Connected"));
}

#[gpui_kit::test]
fn lists_nothing_while_disconnected(cx: &mut TestAppContext) {
    let app = with_mouse(cx);
    assert!(app.find(MOUSE, cx).is_some());
    app.mock.connection(Connection::Disconnected("gone".into()));
    assert!(app.find(MOUSE, cx).is_none());
    app.mock.connection(Connection::Demo);
    assert!(app.find(MOUSE, cx).is_some());
}

#[gpui_kit::test]
fn opens_a_device(cx: &mut TestAppContext) {
    let app = with_mouse(cx);
    app.click("open-mock:mouse:1", cx);
    assert_eq!(app.route(cx), Route::device(DeviceId::from_raw(MOUSE)));
}

#[gpui_kit::test]
fn the_keyboard_opens_a_device(cx: &mut TestAppContext) {
    let app = with_mouse(cx);
    // The sidebar is one stop, on "All devices". Then its button, "Rescan", the name.
    for _ in 0..4 {
        app.press("tab", cx);
    }
    app.press("enter", cx);
    assert_eq!(app.route(cx), Route::device(DeviceId::from_raw(MOUSE)));
}

#[test]
fn icons_are_built_in() {
    use DeviceClass::*;
    for class in [Mouse, Keyboard, Headset, MacroPad, Gpu, EyeTracker, Other] {
        let path = class_icon(class).path();
        assert!(Assets.load(&path).unwrap().is_some(), "{path}");
    }
}
