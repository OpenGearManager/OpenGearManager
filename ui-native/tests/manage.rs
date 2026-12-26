// SPDX-License-Identifier: MIT
//! Devices that are paused or not managed, and the buttons to change that.

mod common;

use common::{TestApp, open};
use gpui_kit::TestAppContext;
use ogm_plugin_api::schema::DeviceClass;
use ogm_plugin_api::{DeviceId, Management};
use ogm_protocol::rpc::RpcError;
use ogm_ui::backend::mock::{MockBackend, device};
use ogm_ui::pages::PageKey;
use ogm_ui::route::Route;
use serde_json::{Value, json};

const DUMMY: &str = "dummy:virtual:DUMMY0000";
const PAUSED: &str = "logitech:g502-proteus-spectrum:0";
const UNMANAGED: &str = "dummy:virtual:DUMMY0001";

fn id(id: &str) -> DeviceId {
    DeviceId::from_raw(id)
}

fn demo(device: &str, cx: &mut TestAppContext) -> TestApp {
    open(MockBackend::demo(), Route::device(id(device)), cx)
}

fn asked(app: &TestApp) -> Vec<Value> {
    let calls = app.mock.calls("device.manage");
    calls
        .into_iter()
        .map(|mut c| c["management"].take())
        .collect()
}

fn page(app: &TestApp, cx: &TestAppContext) -> PageKey {
    app.shell
        .read_with(cx, |shell, _| shell.page().cloned())
        .expect("a page")
}

/// Marks a setting as changed and not applied.
fn change(app: &TestApp, device: &str, cx: &mut TestAppContext) {
    let device = id(device);
    cx.update(|cx| {
        (app.state.drafts).update(cx, |drafts, cx| {
            drafts.set(&device, "general.enabled", Some(json!(false)), cx);
        });
    });
    cx.run_until_parked();
}

fn changes(app: &TestApp, device: &str, cx: &TestAppContext) -> usize {
    (app.state.drafts).read_with(cx, |d, _| d.count(&id(device)))
}

#[gpui_kit::test]
fn a_device_is_managed(cx: &mut TestAppContext) {
    let app = demo(UNMANAGED, cx);
    let title = app.label("manage-card", cx);
    assert_eq!(title.as_deref(), Some("Not managed"));
    assert!(app.find("stop-managing", cx).is_none());
    app.click("manage", cx);
    assert_eq!(asked(&app), ["managed"]);
    assert_eq!(page(&app, cx), PageKey::Device(id(UNMANAGED)));
    assert_eq!(app.messages(cx).len(), 1);
}

#[gpui_kit::test]
fn a_refusal_is_said(cx: &mut TestAppContext) {
    let app = demo(PAUSED, cx);
    let title = app.label("manage-card", cx);
    assert_eq!(title.as_deref(), Some("Paused"));
    app.mock
        .fail_next("device.manage", RpcError::internal("no luck"));
    app.click("manage", cx);
    assert_eq!(app.messages(cx).len(), 1);
    assert_eq!(page(&app, cx), PageKey::Manage(id(PAUSED)));
    // The button works again.
    app.click("manage", cx);
    assert_eq!(page(&app, cx), PageKey::Device(id(PAUSED)));
}

#[gpui_kit::test]
fn a_device_that_does_not_open_says_so(cx: &mut TestAppContext) {
    use Management::Managed;
    let mut broken = device("mock:gpu:1", "Graphics card", DeviceClass::Gpu, Managed);
    broken.open = false;
    broken.error = Some("permission denied".into());
    let app = open(
        MockBackend::new(vec![broken]),
        Route::device(id("mock:gpu:1")),
        cx,
    );
    assert!(app.find("try-again", cx).is_some());
}

#[gpui_kit::test]
fn pausing_keeps_the_changes(cx: &mut TestAppContext) {
    let app = demo(DUMMY, cx);
    change(&app, DUMMY, cx);
    app.click("pause", cx);
    assert_eq!(asked(&app), ["paused"]);
    assert_eq!(page(&app, cx), PageKey::Manage(id(DUMMY)));
    assert_eq!(changes(&app, DUMMY, cx), 1);
    app.click("manage", cx);
    assert!(app.find("apply-bar", cx).is_some());
}

#[gpui_kit::test]
fn stopping_asks_and_drops_the_changes(cx: &mut TestAppContext) {
    let app = demo(DUMMY, cx);
    change(&app, DUMMY, cx);
    app.click("stop-managing", cx);
    assert!(asked(&app).is_empty());
    app.press("escape", cx);
    assert!(asked(&app).is_empty());
    app.click("stop-managing", cx);
    // Refused: nothing is lost.
    app.mock
        .fail_next("device.manage", RpcError::internal("no luck"));
    app.click("ok", cx);
    assert_eq!(changes(&app, DUMMY, cx), 1);
    app.click("stop-managing", cx);
    app.click("ok", cx);
    assert_eq!(asked(&app), ["unmanaged", "unmanaged"]);
    assert_eq!(page(&app, cx), PageKey::Manage(id(DUMMY)));
    assert_eq!(changes(&app, DUMMY, cx), 0);
}
