// SPDX-License-Identifier: MIT
//! Installing plugins on the Plugins page, and what other pages say about it.

mod common;

use common::{TestApp, open};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AppContext as _, TestAppContext, px, size};
use ogm_protocol::rpc::RpcError;
use ogm_store_api::{Job, Keeper, Origin, Pending, Release, Suggestion, Todo};
use ogm_ui::backend::Connection;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::route::Route;
use serde_json::{Value, json};

const LAMP: &str = "https://github.com/somebody/ogm-plugin-lamp";

fn page(change: impl FnOnce(&MockBackend), cx: &mut TestAppContext) -> TestApp {
    let mock = MockBackend::demo();
    change(&mock);
    let app = open(mock, Route::Plugins, cx);
    // All of the page can be clicked.
    cx.simulate_window_resize(app.window, size(px(1000.), px(3000.)));
    app
}

fn sent(app: &TestApp, method: &str) -> Vec<Value> {
    let calls = app.mock.calls(&format!("ogm.plugins/{method}"));
    calls.into_iter().map(|p| p["params"].clone()).collect()
}

/// Clicks what has this accessible name.
fn click_named(app: &TestApp, name: &str, cx: &mut TestAppContext) {
    cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        let found = window.find_all_by_label(name);
        let at = found.last().expect(name).bounds().center();
        window.drag(at, at, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn installs_and_restarts(cx: &mut TestAppContext) {
    let app = page(|_| {}, cx);
    let label = app.label("available-steelseries", cx).unwrap();
    assert_eq!(label, "SteelSeries Arctis, OpenGearManager");
    assert!(app.find("available-logitech", cx).is_none(), "it is there");
    app.click("install-steelseries", cx);
    // Ours: no question.
    let request = json!({"listed": {"id": "steelseries"}});
    assert_eq!(sent(&app, "install"), [request]);
    assert_eq!(app.messages(cx), ["SteelSeries Arctis 0.1.0 is installed."]);
    let label = app.label("plugin-steelseries", cx).unwrap();
    assert!(
        label.ends_with("Runs after a restart of the service"),
        "{label}"
    );
    assert!(app.find("available-steelseries", cx).is_none());

    app.click("restart-service", cx);
    assert_eq!(sent(&app, "restart").len(), 1);
    // The connection went and came back.
    assert!(app.find("restart-needed", cx).is_none());
}

#[gpui_kit::test]
fn shows_updates_and_installs_them_when_asked(cx: &mut TestAppContext) {
    let app = page(
        |mock| {
            mock.with_store(|s| {
                let e = s.entry("logitech");
                (e.latest, e.update) = (Some("0.2.0".into()), true);
            });
        },
        cx,
    );
    assert!(sent(&app, "update").is_empty());
    let label = app.label("plugin-logitech", cx).unwrap();
    assert!(label.contains("Version 0.2.0 is available"), "{label}");
    app.click("update-logitech", cx);
    assert_eq!(sent(&app, "update"), [json!({"id": "logitech"})]);
    let label = app.label("plugin-logitech", cx).unwrap();
    assert!(label.contains("Version 0.2.0,"), "{label}");
    app.click("rollback-logitech", cx);
    let label = app.label("plugin-logitech", cx).unwrap();
    assert!(label.contains("Version 0.1.0,"), "{label}");
}

#[gpui_kit::test]
fn asks_before_it_removes(cx: &mut TestAppContext) {
    let app = page(|_| {}, cx);
    app.click("remove-logitech", cx);
    assert!(sent(&app, "remove").is_empty());
    app.press("escape", cx);
    assert!(sent(&app, "remove").is_empty());
    app.click("remove-logitech", cx);
    app.click("ok", cx);
    assert_eq!(sent(&app, "remove"), [json!({"id": "logitech"})]);
    // One that came with OGM cannot be removed here.
    assert!(app.find("remove-dummy", cx).is_none());
}

#[gpui_kit::test]
fn one_of_somebody_else_needs_a_yes(cx: &mut TestAppContext) {
    let app = page(
        |mock| {
            mock.with_store(|s| {
                let e = s.entry("steelseries");
                e.origin = Origin::Listed {
                    by: "somebody".into(),
                };
                e.repository = Some(LAMP.into());
            });
        },
        cx,
    );
    let label = app.label("available-steelseries", cx).unwrap();
    assert_eq!(label, "SteelSeries Arctis, By somebody");
    app.click("install-steelseries", cx);
    assert!(sent(&app, "install").is_empty());
    app.press("escape", cx);
    assert!(sent(&app, "install").is_empty());
    app.click("install-steelseries", cx);
    app.click("ok", cx);
    let request = json!({"listed": {"id": "steelseries", "trust": LAMP}});
    assert_eq!(sent(&app, "install"), [request]);
}

#[gpui_kit::test]
fn adds_a_repository(cx: &mut TestAppContext) {
    let app = page(|_| {}, cx);
    app.click("add-repository", cx);
    // The field has the focus.
    type_text(&app, "https://example.com/nothing", cx);
    app.press("enter", cx);
    let error = app.label("repository-error", cx).unwrap();
    assert!(error.contains("has no release"), "{error}");
    app.press("ctrl-a", cx);
    type_text(&app, LAMP, cx);
    assert!(app.find("repository-error", cx).is_none());
    app.press("enter", cx);
    let found = app.label("repository-found", cx).unwrap();
    assert_eq!(found, "Desk lamp, Version 1.2.0, MIT license, 4.3 MB");
    let warning = app.label("repository-warning", cx).unwrap();
    assert!(warning.contains("not made by OpenGearManager"), "{warning}");
    assert!(sent(&app, "install").is_empty() && sent(&app, "source.add").is_empty());

    app.click("only-add", cx);
    assert_eq!(sent(&app, "source.add"), [json!({"repository": LAMP})]);
    assert!(app.find("repository-address", cx).is_none());
    let label = app.label("available-lamp", cx).unwrap();
    assert_eq!(label, "Desk lamp, You added it, Version 1.2.0");
    assert!(app.find(format!("source-{LAMP}"), cx).is_some());

    // From the list it is asked about again.
    app.click("install-lamp", cx);
    app.click("ok", cx);
    let request = json!({"repository": {"repository": LAMP, "trust": LAMP}});
    assert_eq!(sent(&app, "install"), [request]);
}

fn type_text(app: &TestApp, text: &str, cx: &mut TestAppContext) {
    cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        window.input(text, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn installs_from_the_form(cx: &mut TestAppContext) {
    let app = page(|_| {}, cx);
    app.click("add-repository", cx);
    type_text(&app, LAMP, cx);
    app.press("enter", cx);
    app.click("trust-and-install", cx);
    let request = json!({"repository": {"repository": LAMP, "trust": LAMP}});
    assert_eq!(sent(&app, "install"), [request]);
    assert!(app.find("plugin-lamp", cx).is_some());
}

#[gpui_kit::test]
fn says_why_it_did_not_work(cx: &mut TestAppContext) {
    let app = page(|_| {}, cx);
    let e = RpcError::new(RpcError::PLUGIN, "its checksum is wrong");
    app.mock.fail_next("ogm.plugins/install", e);
    app.click("install-steelseries", cx);
    let said = app.label("plugin-failure", cx).unwrap();
    assert_eq!(said, "The plugin was not installed. Its checksum is wrong.");
    assert!(app.find("available-steelseries", cx).is_some());
    app.click("install-steelseries", cx);
    assert!(app.find("plugin-failure", cx).is_none());
}

#[gpui_kit::test]
fn after_an_upgrade_everything_comes_back_in_one_step(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    mock.with_store(|s| s.upgraded());
    let app = open(mock, Route::Devices, cx);
    let label = app.label("missing-plugins", cx).unwrap();
    assert!(
        label.starts_with("Logitech (HID++), NVIDIA GPU and Elgato Stream Deck are not installed"),
        "{label}"
    );
    app.click("install-missing", cx);
    let ids: Vec<_> = (sent(&app, "install").iter())
        .map(|p| p["listed"]["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["logitech", "nvidia", "streamdeck"]);
    assert_eq!(sent(&app, "restart").len(), 1);
    assert!(app.find("missing-plugins", cx).is_none());
}

#[gpui_kit::test]
fn mentions_settings_of_a_plugin_that_nobody_knows(cx: &mut TestAppContext) {
    let app = page(
        |mock| mock.with_store(|s| s.state.unknown = vec!["lamp".into()]),
        cx,
    );
    let label = app.label("unknown-plugins", cx).unwrap();
    assert!(
        label.starts_with("You have settings for lamp, but this plugin is in no list."),
        "{label}"
    );
    app.click("dismiss-unknown", cx);
    assert_eq!(sent(&app, "dismiss"), [json!({"id": "lamp"})]);
    assert!(app.find("unknown-plugins", cx).is_none());
}

#[gpui_kit::test]
fn offers_a_plugin_for_a_device(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    mock.with_store(|s| {
        s.state.suggestions.push(Suggestion {
            plugin: "steelseries".into(),
            connected: vec!["Arctis Nova Pro".into()],
            configured: false,
        });
    });
    let app = open(mock, Route::Devices, cx);
    let label = app.label("suggest-steelseries", cx).unwrap();
    assert_eq!(
        label,
        "Arctis Nova Pro is connected. The plugin SteelSeries Arctis is for it."
    );
    app.click("dismiss-steelseries", cx);
    assert_eq!(sent(&app, "dismiss"), [json!({"id": "steelseries"})]);
    assert!(app.find("suggest-steelseries", cx).is_none());
}

#[gpui_kit::test]
fn tells_about_a_new_version_of_itself(cx: &mut TestAppContext) {
    let update = Release {
        version: "9.0.0".into(),
        url: "https://github.com/OpenGearManager/OpenGearManager/releases/latest".into(),
    };
    let mock = MockBackend::demo();
    mock.with_store(|s| s.state.ogm.update = Some(update));
    let app = open(mock, Route::Devices, cx);
    click_named(&app, "Version 9.0.0 is available", cx);
    assert_eq!(app.route(cx), Route::Status);
    let label = app.label("updates", cx).unwrap();
    assert_eq!(label, "Updates: Version 9.0.0 is available");

    let mock = MockBackend::demo();
    mock.with_store(|s| s.state.ogm.package_manager = Some("pacman".into()));
    let app = open(mock, Route::Status, cx);
    let label = app.label("updates", cx).unwrap();
    assert!(label.contains("package manager (pacman)"), "{label}");
}

#[gpui_kit::test]
fn what_is_left_to_do(cx: &mut TestAppContext) {
    let app = page(
        |mock| {
            mock.with_store(|s| {
                let i = s.entry("nvidia").installed.as_mut().unwrap();
                i.todo.push(Todo {
                    text: "Only an administrator can install the helper.".into(),
                    commands: vec!["sudo x".into()],
                });
                i.problem = Some("it did not start: no driver".into());
                i.pending = Some(Pending::Change);
                i.hides = Some("0.0.9".into());
            });
        },
        cx,
    );
    let label = app.label("plugin-nvidia", cx).unwrap();
    for part in [
        "did not start",
        "until the service restarts",
        "Used instead",
    ] {
        assert!(label.contains(part), "{part}: {label}");
    }
}

#[gpui_kit::test]
fn a_service_that_may_not_install(cx: &mut TestAppContext) {
    let app = page(
        |mock| {
            mock.with_store(|s| {
                s.state.blocked = Some("This service runs as administrator.".into());
                s.state.suggestions.push(Suggestion {
                    plugin: "steelseries".into(),
                    connected: vec!["Arctis".into()],
                    configured: false,
                });
            });
        },
        cx,
    );
    assert!(app.find("plugins-blocked", cx).is_some());
    assert!(app.find("suggest-steelseries", cx).is_none());
    app.click("install-steelseries", cx);
    assert!(sent(&app, "install").is_empty());
    assert!(app.find("remove-logitech", cx).is_none());
}

#[gpui_kit::test]
fn an_old_service(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    let old = RpcError::new(RpcError::NOT_FOUND, "no extension or action provider");
    mock.fail_next("ogm.plugins/state", old);
    let app = open(mock, Route::Devices, cx);
    let old = RpcError::new(RpcError::NOT_FOUND, "no extension or action provider");
    app.mock.fail_next("ogm.plugins/state", old);
    app.navigate(Route::Plugins, cx);
    assert!(app.find("service-too-old", cx).is_some());
    // The loaded ones are listed as before.
    let label = app.label("plugin-streamdeck", cx).unwrap();
    assert!(label.ends_with("Library"), "{label}");
}

#[gpui_kit::test]
fn looks_for_new_versions(cx: &mut TestAppContext) {
    let app = page(|_| {}, cx);
    // When it opened, which the daemon does at most once a day.
    let checks = sent(&app, "check");
    assert!(!checks.is_empty() && checks.iter().all(|p| *p == json!({"force": false})));
    app.click("look-now", cx);
    assert_eq!(sent(&app, "check").last(), Some(&json!({"force": true})));
    assert_eq!(
        app.messages(cx),
        ["Nothing you installed has a newer version."]
    );
    click_named(&app, "Look for new versions once a day", cx);
    assert_eq!(sent(&app, "set_checks"), [json!({"enabled": false})]);

    app.mock.connection(Connection::Disconnected("gone".into()));
    app.mock.connection(Connection::Demo);
    assert!(app.find("look-now", cx).is_some());
}

#[gpui_kit::test]
fn a_download_shows_how_far_it_is(cx: &mut TestAppContext) {
    let app = page(
        |mock| {
            mock.with_store(|s| {
                s.state.job = Some(Job {
                    what: "Logitech (HID++)".into(),
                    done: 5_000_000,
                    total: 10_000_000,
                });
                assert_eq!(
                    s.entry("logitech").installed.as_ref().unwrap().keeper,
                    Keeper::Ogm
                );
            });
        },
        cx,
    );
    let label = app.label("plugin-progress", cx).unwrap();
    assert_eq!(label, "Logitech (HID++): 5.0 MB of 10.0 MB.");
}

#[gpui_kit::test]
fn all_of_it_with_the_keyboard(cx: &mut TestAppContext) {
    let app = page(
        |mock| {
            mock.with_store(|s| {
                let logitech = s.entry("logitech");
                (logitech.latest, logitech.update) = (Some("0.2.0".into()), true);
            });
        },
        cx,
    );
    let tab_to = |id: &'static str, cx: &mut TestAppContext| {
        for _ in 0..80 {
            app.press("tab", cx);
            if app.find(id, cx).is_some_and(|c| c.focused() == Some(true)) {
                return;
            }
        }
        panic!("Tab does not reach {id}");
    };
    tab_to("update-logitech", cx);
    tab_to("remove-logitech", cx);
    tab_to("add-repository", cx);
    tab_to("install-steelseries", cx);
    app.press("enter", cx);
    assert_eq!(sent(&app, "install").len(), 1);
    tab_to("restart-service", cx);

    // The form for a repository, from opening it to the consent.
    tab_to("add-repository", cx);
    app.press("enter", cx);
    type_text(&app, LAMP, cx);
    app.press("enter", cx);
    assert_eq!(sent(&app, "inspect").len(), 1);
    app.press("enter", cx);
    // Enter in the address looks it up again. It never means yes.
    assert_eq!(sent(&app, "install").len(), 1);
    app.press("escape", cx);
    assert_eq!(sent(&app, "source.add").len(), 0);
}
