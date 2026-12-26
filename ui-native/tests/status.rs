// SPDX-License-Identifier: MIT
//! The Status page with made-up devices.

mod common;

use common::open;
use gpui_kit::TestAppContext;
use ogm_plugin_api::DeviceId;
use ogm_plugin_api::Management::{Managed, Paused, Unmanaged};
use ogm_plugin_api::schema::DeviceClass;
use ogm_protocol::rpc::RpcError;
use ogm_ui::backend::Connection;
use ogm_ui::backend::mock::{MockBackend, device};
use ogm_ui::route::Route;

#[gpui_kit::test]
fn says_what_it_is_connected_to(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Status, cx);
    for (id, text) in [
        ("connection", "Connection: Demo data, no daemon"),
        ("version", "Version: 0.1.0-mock"),
        ("system", "System: Linux"),
        ("uptime", "Running for: 1 h 23 min"),
        (
            "config",
            "Settings folder: /home/user/.config/opengearmanager",
        ),
    ] {
        assert_eq!(app.label(id, cx).as_deref(), Some(text));
    }
    // Nothing is said twice, and what is not known is left out.
    assert!(app.find("address", cx).is_none());
    assert!(app.find("pid", cx).is_none());
}

#[gpui_kit::test]
fn follows_the_connection(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Status, cx);
    app.mock.connection(Connection::Disconnected("gone".into()));
    let label = app.label("connection", cx);
    assert_eq!(label.as_deref(), Some("Connection: Not connected"));
    assert!(app.find("version", cx).is_none());
    assert!(app.find("devices-summary", cx).is_none());
    app.mock
        .connection(Connection::Daemon("/run/ogm.sock".into()));
    let label = app.label("address", cx);
    assert_eq!(label.as_deref(), Some("Address: /run/ogm.sock"));
    assert!(app.find("version", cx).is_some());
}

#[gpui_kit::test]
fn names_devices_that_do_not_work(cx: &mut TestAppContext) {
    let mut broken = device("mock:gpu:1", "Card", DeviceClass::Gpu, Managed);
    broken.open = false;
    broken.error = Some("permission denied".into());
    let devices = vec![
        device("mock:mouse:1", "Mouse", DeviceClass::Mouse, Managed),
        device("mock:pad:1", "Pad", DeviceClass::MacroPad, Paused),
        device("mock:headset:1", "Headset", DeviceClass::Headset, Unmanaged),
        broken,
    ];
    let app = open(MockBackend::new(devices), Route::Status, cx);
    let label = app.label("devices-summary", cx);
    let text = "4 found: 1 in use, 1 with an error, 1 paused, 1 not managed.";
    assert_eq!(label.as_deref(), Some(text));
    let label = app.label("failed-mock:gpu:1", cx);
    assert_eq!(
        label.as_deref(),
        Some(
            "Card: The daemon is not allowed to use the device. On Linux its udev rules may be missing."
        )
    );
    app.click("open-mock:gpu:1", cx);
    let card = DeviceId::from_raw("mock:gpu:1");
    assert_eq!(app.route(cx), Route::device(card));
}

#[gpui_kit::test]
fn renders_without_devices(cx: &mut TestAppContext) {
    let app = open(MockBackend::new(Vec::new()), Route::Status, cx);
    let label = app.label("devices-summary", cx);
    assert_eq!(label.as_deref(), Some("No devices were found."));
}

#[gpui_kit::test]
fn shows_a_refusal(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    app.mock.fail_next("status", RpcError::internal("no luck"));
    app.navigate(Route::Status, cx);
    assert!(app.find("status-error", cx).is_some());
    assert!(app.find("version", cx).is_none());
}

#[gpui_kit::test]
fn reads_the_settings_files_again(cx: &mut TestAppContext) {
    let mut mock = MockBackend::demo();
    mock.config_warnings = vec!["mouse.toml: `dpi`: too large".into()];
    let app = open(mock, Route::Status, cx);
    assert!(app.find("config-warnings", cx).is_none());
    app.click("reload-config", cx);
    assert_eq!(app.mock.calls("config.reload").len(), 1);
    let label = app.label("config-warnings", cx);
    assert_eq!(label.as_deref(), Some("mouse.toml: `dpi`: too large"));
}
