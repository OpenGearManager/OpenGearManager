// SPDX-License-Identifier: MIT
//! The draft of the actions: what it follows, what it keeps, and what an apply says.

mod common;

use common::{TestApp, open};
use gpui_kit::TestAppContext;
use ogm_plugin_api::{DeviceId, Management};
use ogm_protocol::actions::{ActionsDocument, AutolinkRequest, Delivery, SlotRef};
use ogm_protocol::rpc::RpcError;
use ogm_ui::actions::edit::{add_page, remove_instance};
use ogm_ui::actions::{ActionsStore, ApplyError};
use ogm_ui::backend::Connection;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::route::Route;
use serde_json::json;

fn deck() -> DeviceId {
    DeviceId::new("streamdeck", "plus-xl", "DEMO")
}

fn demo(cx: &mut TestAppContext) -> TestApp {
    open(MockBackend::demo(), Route::Devices, cx)
}

fn read<R>(app: &TestApp, cx: &TestAppContext, f: impl FnOnce(&ActionsStore) -> R) -> R {
    app.state.actions.read_with(cx, |store, _| f(store))
}

fn edit(app: &TestApp, cx: &mut TestAppContext, change: impl FnOnce(&mut ActionsDocument)) {
    app.state
        .actions
        .update(cx, |store, cx| store.edit(cx, change));
    cx.run_until_parked();
}

fn apply(app: &TestApp, cx: &mut TestAppContext) {
    app.state.actions.update(cx, |store, cx| store.apply(cx));
    cx.run_until_parked();
}

fn work(doc: &mut ActionsDocument) {
    assert!(add_page(doc, &deck(), "Work"));
}

fn pages(doc: &ActionsDocument) -> Vec<String> {
    doc.pages[&deck()].pages.clone()
}

#[gpui_kit::test]
fn loads_everything_and_follows_without_a_draft(cx: &mut TestAppContext) {
    let app = demo(cx);
    read(&app, cx, |store| {
        assert!(store.is_ready() && !store.is_dirty());
        assert_eq!(store.draft().instances.len(), 17);
        assert_eq!(store.types().len(), 2);
        assert!(store.control(&deck(), "dial_6").is_some());
        // Not managed: nothing is known of what it can do.
        let known = store.descriptors().keys();
        assert!(
            !known
                .into_iter()
                .any(|id| id.as_str() == "dummy:virtual:DUMMY0001")
        );
    });
    app.mock.change_actions(work);
    cx.run_until_parked();
    read(&app, cx, |store| {
        assert_eq!(pages(store.draft()), ["Main", "Media", "Work"]);
        assert!(!store.is_dirty() && !store.changed_elsewhere());
    });
}

#[gpui_kit::test]
fn a_draft_is_applied_as_a_whole(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, work);
    assert!(read(&app, cx, |s| s.is_dirty()));
    assert!(app.mock.calls("actions.set").is_empty());
    apply(&app, cx);
    let calls = app.mock.calls("actions.set");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]["document"]["pages"][deck().as_str()]["pages"],
        json!(["Main", "Media", "Work"])
    );
    read(&app, cx, |store| {
        assert!(!store.is_dirty() && !store.is_applying());
        assert_eq!(pages(store.saved()), ["Main", "Media", "Work"]);
    });
}

#[gpui_kit::test]
fn taking_a_change_back_leaves_no_draft(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, |doc| doc.gestures.hold_ms = 600);
    assert!(read(&app, cx, |s| s.is_dirty()));
    edit(&app, cx, |doc| doc.gestures.hold_ms = 500);
    assert!(!read(&app, cx, |s| s.is_dirty()));
}

#[gpui_kit::test]
fn a_draft_follows_the_page_shown_and_settings_of_plugin_pages(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, work);
    app.mock.change_actions(|doc| {
        doc.pages.get_mut(&deck()).unwrap().current = Some("Media".into());
        // Its settings page saves right away.
        let counter = doc.instances.iter_mut().find(|i| i.id == "counter_1");
        counter.unwrap().settings = json!({"count": 9});
    });
    cx.run_until_parked();
    read(&app, cx, |store| {
        assert!(store.is_dirty() && !store.changed_elsewhere());
        assert_eq!(store.draft().current_page(&deck()), Some("Media"));
        let counter = store.draft().instance("counter_1").unwrap();
        assert_eq!(counter.settings, json!({"count": 9}));
        assert_eq!(pages(store.draft()), ["Main", "Media", "Work"]);
    });
}

#[gpui_kit::test]
fn other_changes_are_a_conflict_the_user_decides(cx: &mut TestAppContext) {
    let app = demo(cx);
    let elsewhere = |doc: &mut ActionsDocument| doc.gestures.hold_ms = 700;
    edit(&app, cx, work);
    app.mock.change_actions(elsewhere);
    cx.run_until_parked();
    assert!(read(&app, cx, |s| s.changed_elsewhere()));
    // Keep mine: reverting later still goes to theirs.
    app.state
        .actions
        .update(cx, |store, cx| store.keep_draft(cx));
    read(&app, cx, |store| {
        assert!(!store.changed_elsewhere() && store.is_dirty());
        assert_eq!(store.draft().gestures.hold_ms, 500);
        assert_eq!(store.saved().gestures.hold_ms, 700);
    });
    app.state.actions.update(cx, |store, cx| store.revert(cx));
    read(&app, cx, |store| {
        assert!(!store.is_dirty());
        assert_eq!(store.draft().gestures.hold_ms, 700);
        assert_eq!(pages(store.draft()), ["Main", "Media"]);
    });
    // Load theirs.
    edit(&app, cx, work);
    app.mock.change_actions(|doc| doc.gestures.hold_ms = 800);
    cx.run_until_parked();
    app.state.actions.update(cx, |store, cx| store.revert(cx));
    read(&app, cx, |store| {
        assert!(!store.is_dirty() && !store.changed_elsewhere());
        assert_eq!(store.draft().gestures.hold_ms, 800);
    });
}

#[gpui_kit::test]
fn taking_the_draft_back_by_hand_shows_what_changed_elsewhere(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, |doc| doc.gestures.double_ms = 250);
    app.mock.change_actions(|doc| doc.gestures.hold_ms = 700);
    cx.run_until_parked();
    edit(&app, cx, |doc| doc.gestures.double_ms = 300);
    read(&app, cx, |store| {
        assert!(!store.is_dirty() && !store.changed_elsewhere());
        assert_eq!(store.draft().gestures.hold_ms, 700);
    });
}

#[gpui_kit::test]
fn a_draft_outlives_a_lost_connection(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, work);
    app.mock.connection(Connection::Disconnected("gone".into()));
    cx.run_until_parked();
    app.mock.connection(Connection::Demo);
    cx.run_until_parked();
    read(&app, cx, |store| {
        assert!(store.is_dirty() && !store.changed_elsewhere());
        assert_eq!(pages(store.draft()), ["Main", "Media", "Work"]);
        assert!(store.control(&deck(), "1").is_some());
    });
}

#[gpui_kit::test]
fn an_edit_while_applying_stays_a_draft(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.state.actions.update(cx, |store, cx| {
        store.edit(cx, work);
        store.apply(cx);
        store.edit(cx, |doc| doc.gestures.hold_ms = 600);
    });
    cx.run_until_parked();
    read(&app, cx, |store| {
        assert!(store.is_dirty() && !store.changed_elsewhere());
        assert_eq!(store.saved().gestures.hold_ms, 500);
        assert_eq!(pages(store.saved()), ["Main", "Media", "Work"]);
        assert_eq!(store.draft().gestures.hold_ms, 600);
    });
}

#[gpui_kit::test]
fn says_in_plain_words_why_it_was_refused(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, |doc| {
        doc.links[0].gesture = Some("triple".into());
        doc.links[1].page = Some("Gone".into());
        let next = doc.links.iter_mut().find(|l| l.port.port == "next");
        next.unwrap().gesture = None;
        let go = doc.links.iter_mut().find(|l| l.port.port == "go");
        go.unwrap().delivery = Some(Delivery::Button);
        let keys = doc.instances.iter_mut().find(|i| i.id == "keys_1");
        keys.unwrap().settings = json!({"keys": 5});
        doc.gestures.hold_ms = 0;
    });
    apply(&app, cx);
    let errors: Vec<ApplyError> = read(&app, cx, |s| s.errors().to_vec());
    let of = |subject: &str| -> Vec<&str> {
        let errors = errors.iter().filter(|e| e.subject.starts_with(subject));
        errors.map(|e| e.reason.as_str()).collect()
    };
    let play = of("Play / pause: ");
    assert!(play[0].contains("does not go with “press”"), "{play:?}");
    assert!(
        play[1].contains("There is no page “Gone” any more."),
        "{play:?}"
    );
    let page = of("Go to page: ");
    assert!(page[0].contains("Choose “Automatic”"), "{page:?}");
    assert_eq!(page[1], "Choose whether it is for turning left or right.");
    assert_eq!(of("Copy").len(), 1);
    assert_eq!(
        of("Timing of presses"),
        ["The times must be more than 0 ms."]
    );
    // No ids or brackets of the document.
    for error in &errors {
        let text = format!("{} {}", error.subject, error.reason);
        assert!(!text.contains('`') && !text.contains("links["), "{text}");
    }
    let subject = &errors.iter().find(|e| e.reason == play[1]).unwrap().subject;
    assert_eq!(
        subject,
        "Play / pause: Face from Stream Deck + XL, Key 1, Screen"
    );
    // The draft stays, and goes with its errors.
    assert!(read(&app, cx, |s| s.is_dirty()));
    app.state.actions.update(cx, |store, cx| store.revert(cx));
    assert!(read(&app, cx, |s| s.errors().is_empty()));
}

#[gpui_kit::test]
fn a_failed_call_is_said_too(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, work);
    app.mock
        .fail_next("actions.set", RpcError::internal("disk full"));
    apply(&app, cx);
    read(&app, cx, |store| {
        assert_eq!(store.errors()[0].reason, "Disk full.");
        assert!(store.is_dirty());
    });
    let mut mock = MockBackend::demo();
    mock.read_only = true;
    let app = open(mock, Route::Devices, cx);
    edit(&app, cx, work);
    apply(&app, cx);
    let reason = read(&app, cx, |s| s.errors()[0].reason.clone());
    assert!(reason.contains("not change them"), "{reason}");
}

#[gpui_kit::test]
fn shows_why_it_could_not_load(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    mock.fail_next("actions.get", RpcError::internal("no luck"));
    let app = open(mock, Route::Devices, cx);
    read(&app, cx, |store| {
        assert!(!store.is_ready());
        assert_eq!(store.load_error(), Some("no luck"));
    });
    app.state.actions.update(cx, |store, cx| store.load(cx));
    cx.run_until_parked();
    read(&app, cx, |store| {
        assert!(store.is_ready() && store.load_error().is_none());
    });
}

#[gpui_kit::test]
fn places_against_the_draft(cx: &mut TestAppContext) {
    let app = demo(cx);
    let mut request = AutolinkRequest {
        action: "actions/text".into(),
        device: deck(),
        control: "9".into(),
        instance: None,
        slot: None,
        page: Some("Main".into()),
    };
    let mut place = |request: &AutolinkRequest| {
        let store = &app.state.actions;
        store.update(cx, |store, cx| store.place(request, cx))
    };
    // `text_1` is there; what the draft has counts, not what the daemon has.
    assert_eq!(place(&request).unwrap().instance.id, "text_2");
    request.control = "16".into();
    assert_eq!(place(&request).unwrap().instance.id, "text_3");
    // A slot of an instance that only the draft has.
    request.action = "actions/multi".into();
    request.control = "17".into();
    let group = place(&request).unwrap().instance.id;
    request.instance = Some(group.clone());
    request.slot = Some(SlotRef::new("keys", 1));
    request.control = "18".into();
    let second = place(&request).unwrap();
    assert!(!second.new);
    assert_eq!(second.instance.slots["keys"], 2);
    // Nothing of it fits: the draft stays.
    request.instance = None;
    request.slot = None;
    request.action = "actions/clock".into();
    request.device = DeviceId::new("logitech", "g910-orion-spectrum", "0");
    request.control = "g1".into();
    assert!(place(&request).unwrap().links.is_empty());
    request.control = "g99".into();
    assert!(place(&request).unwrap_err().contains("not there"));
    let clocks = read(&app, cx, |store| {
        let all = store.draft().instances.iter();
        all.filter(|i| i.action == "actions/clock").count()
    });
    assert_eq!(clocks, 1);
}

#[gpui_kit::test]
fn knows_only_the_devices_in_use(cx: &mut TestAppContext) {
    let app = demo(cx);
    let device = app.state.store.read_with(cx, |store, _| {
        store.device(&deck()).cloned().expect("the deck")
    });
    let paused = app.state.store.update(cx, |store, cx| {
        store.set_management(&device, Management::Paused, cx)
    });
    cx.run_until_parked();
    drop(paused);
    assert!(read(&app, cx, |s| s.control(&deck(), "1").is_none()));
    // Its links stay, with the reason why they do nothing.
    let problem = app.state.actions.read_with(cx, |store, cx| {
        let link = store.draft().links[0].clone();
        store.names(cx).problem(&link)
    });
    assert_eq!(problem.as_deref(), Some("The device is not in use now"));
}

#[gpui_kit::test]
fn the_sidebar_says_that_there_is_a_draft(cx: &mut TestAppContext) {
    let app = demo(cx);
    edit(&app, cx, |doc| remove_instance(doc, "keys_1"));
    // It stays while other pages are open.
    app.navigate(Route::Status, cx);
    app.navigate(Route::actions(), cx);
    assert!(app.find("apply-bar", cx).is_some());
    assert!(app.find("instance-keys_1", cx).is_none());
}
