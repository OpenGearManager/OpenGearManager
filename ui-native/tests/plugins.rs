// SPDX-License-Identifier: MIT
//! The Plugins page with made-up plugins.

mod common;

use common::{TestApp, open};
use gpui_kit::TestAppContext;
use ogm_protocol::rpc::RpcError;
use ogm_ui::backend::Connection;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::route::Route;

fn demo(cx: &mut TestAppContext) -> TestApp {
    open(MockBackend::demo(), Route::Plugins, cx)
}

#[gpui_kit::test]
fn lists_plugins_with_where_they_come_from(cx: &mut TestAppContext) {
    let app = demo(cx);
    let label = app.label("plugin-streamdeck", cx).unwrap();
    assert_eq!(
        label,
        "Elgato Stream Deck, Version 0.1.0, MIT license, Linux, Windows, From OpenGearManager"
    );
    let label = app.label("plugin-dummy", cx).unwrap();
    assert!(
        label.ends_with("Any system, Came with OpenGearManager"),
        "{label}"
    );
    let label = app.label("provider-actions", cx).unwrap();
    assert_eq!(label, "Built-in actions, 20 actions");
    assert!(app.find("type-example/volume", cx).is_some());
}

#[gpui_kit::test]
fn renders_without_plugins(cx: &mut TestAppContext) {
    let app = open(MockBackend::new(Vec::new()), Route::Plugins, cx);
    assert!(app.find("plugins-page", cx).is_some());
}

#[gpui_kit::test]
fn shows_why_the_plugins_could_not_be_read(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    let error = RpcError::internal("no luck");
    app.mock.fail_next("plugins.list", error.clone());
    app.mock.fail_next("actions.types", error);
    app.navigate(Route::Plugins, cx);
    assert_eq!(app.label("plugins-error", cx).as_deref(), Some("No luck."));
    assert_eq!(app.label("types-error", cx).as_deref(), Some("No luck."));
    // A new connection reads them again.
    app.mock.connection(Connection::Disconnected("gone".into()));
    app.mock.connection(Connection::Demo);
    assert!(app.find("plugins-error", cx).is_none());
    assert!(app.find("plugin-dummy", cx).is_some());
}

#[gpui_kit::test]
fn works_with_the_keyboard_alone(cx: &mut TestAppContext) {
    let app = demo(cx);
    tab_to(&app, "open-actions", cx);
    app.press("enter", cx);
    assert_eq!(app.route(cx), Route::actions());
}

/// Presses Tab until this control has the focus.
fn tab_to(app: &TestApp, id: &str, cx: &mut TestAppContext) {
    for _ in 0..60 {
        app.press("tab", cx);
        let found = app.find(id.to_owned(), cx).expect(id);
        if found.focused() == Some(true) {
            return;
        }
    }
    panic!("Tab does not reach {id}");
}
