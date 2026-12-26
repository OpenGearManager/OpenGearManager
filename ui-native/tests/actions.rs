// SPDX-License-Identifier: MIT
//! The Actions page with the demo devices.

mod common;

use common::{TestApp, open};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, ElementId, ScrollDelta, TestAppContext, point, px, size};
use ogm_plugin_api::DeviceId;
use ogm_protocol::actions::{ActionsDocument, Link, PartKind};
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::route::Route;
use serde_json::{Value, json};

const BOARD: &str = "actions-page";
const EDITOR: &str = "editor-scroll";
const LIBRARY: &str = "library-scroll";

fn deck() -> DeviceId {
    DeviceId::new("streamdeck", "plus-xl", "DEMO")
}

fn dummy() -> DeviceId {
    DeviceId::new("dummy", "virtual", "DUMMY0000")
}

fn on(device: DeviceId) -> Route {
    Route::Actions {
        device: Some(device),
    }
}

/// The deck, in a window with the panel beside the board.
fn demo(cx: &mut TestAppContext) -> TestApp {
    let app = open(MockBackend::demo(), on(deck()), cx);
    cx.simulate_window_resize(app.window, size(px(1280.), px(900.)));
    cx.run_until_parked();
    app
}

fn draft(app: &TestApp, cx: &TestAppContext) -> ActionsDocument {
    let actions = &app.state.actions;
    actions.read_with(cx, |store, _| store.draft().clone())
}

/// `instance port` of each link on a control of the deck, on Main and on every page.
fn on_key(app: &TestApp, control: &str, cx: &TestAppContext) -> Vec<String> {
    let doc = draft(app, cx);
    let links = doc.links.iter().filter(|l| {
        l.device == deck() && l.control == control && l.page.as_deref() != Some("Media")
    });
    links
        .map(|l| format!("{} {}", l.instance, l.port))
        .collect()
}

fn links_of(app: &TestApp, instance: &str, cx: &TestAppContext) -> Vec<Link> {
    draft(app, cx).links_of(instance).cloned().collect()
}

/// Scrolls `id` into the middle of the area `area`, and clicks it.
fn click(app: &TestApp, area: &'static str, id: impl Into<ElementId>, cx: &mut TestAppContext) {
    let id = id.into();
    show(app, area, id.clone(), cx);
    app.click(id, cx);
}

fn show(app: &TestApp, area: &'static str, id: ElementId, cx: &mut TestAppContext) {
    let frame = app.find(area, cx).expect(area).bounds();
    let target = app.find(id.clone(), cx);
    let target = target.unwrap_or_else(|| panic!("no {id}")).bounds();
    let delta = ScrollDelta::Pixels(point(px(0.), frame.center().y - target.center().y));
    cx.update_window(app.window, |_, window, cx| window.scroll(area, delta, cx))
        .unwrap();
    cx.run_until_parked();
}

fn drag(app: &TestApp, from: &str, to: &str, cx: &mut TestAppContext) {
    cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        window.drag_to(from.to_owned(), to.to_owned(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn keys(app: &TestApp, keys: &str, cx: &mut TestAppContext) {
    keys.split(' ').for_each(|key| app.press(key, cx));
}

fn type_text(app: &TestApp, text: &str, cx: &mut TestAppContext) {
    cx.update_window(app.window, |_, window, cx| window.input(text, cx))
        .unwrap();
    cx.run_until_parked();
}

/// Clicks what has this accessible name.
fn click_name(app: &TestApp, name: &str, cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        let found = window.find_all_by_label(name);
        let at = found.last().unwrap_or_else(|| panic!("no {name}")).bounds();
        window.drag(at.center(), at.center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// Picks an entry of the open menu.
fn pick(app: &TestApp, index: usize, cx: &mut TestAppContext) {
    cx.update_window(app.window, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(index, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn key_label(app: &TestApp, key: &str, cx: &mut TestAppContext) -> String {
    app.label(format!("key-{key}"), cx).expect("the key")
}

// ---- what is shown

#[gpui_kit::test]
fn shows_what_is_on_the_keys_of_the_page(cx: &mut TestAppContext) {
    let app = demo(cx);
    assert_eq!(key_label(&app, "1", cx), "Key 1: Play / pause");
    assert_eq!(key_label(&app, "9", cx), "Key 9: empty");
    // Only on the other page.
    assert_eq!(key_label(&app, "4", cx), "Key 4: empty");
    app.click("actions-page-choice", cx);
    pick(&app, 1, cx);
    assert_eq!(key_label(&app, "4", cx), "Key 4: Counter");
    assert_eq!(key_label(&app, "1", cx), "Key 1: empty");
    // On every page.
    assert_eq!(key_label(&app, "36", cx), "Key 36: Go to page");
    // The board does not follow the device.
    app.click("show-page", cx);
    assert_eq!(app.mock.calls("actions.page")[0]["page"], json!("Media"));
    assert!(app.find("show-page", cx).is_none());
    assert!(app.find("apply-bar", cx).is_none());
}

#[gpui_kit::test]
fn renders_without_devices_and_in_small_and_large_windows(cx: &mut TestAppContext) {
    let app = open(MockBackend::new(Vec::new()), Route::actions(), cx);
    assert!(app.find("no-controls", cx).is_some());
    let app = open(MockBackend::demo(), Route::actions(), cx);
    for (width, height) in [(700., 500.), (1000., 700.), (1280., 800.), (1800., 1000.)] {
        cx.simulate_window_resize(app.window, size(px(width), px(height)));
        assert!(app.find("key-k1", cx).is_some(), "{width}");
        assert!(app.find("library", cx).is_some(), "{width}");
        // The library is in view, whatever the board does.
        let library = app.find(LIBRARY, cx).unwrap().bounds();
        assert!(library.bottom() <= px(height) && library.size.height > px(100.));
    }
}

#[gpui_kit::test]
fn says_why_it_could_not_load_and_tries_again(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    let error = ogm_protocol::rpc::RpcError::internal("no luck");
    mock.fail_next("actions.get", error);
    let app = open(mock, Route::actions(), cx);
    assert_eq!(app.label("actions-error", cx).as_deref(), Some("no luck"));
    app.click("actions-retry", cx);
    assert!(app.find("actions-error", cx).is_none());
    assert!(app.find("key-k1", cx).is_some());
}

#[gpui_kit::test]
fn another_device_is_another_address(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("actions-device", cx);
    pick(&app, 0, cx);
    assert_eq!(app.route(cx), on(dummy()));
    assert!(app.find("key-k4", cx).is_some());
    assert!(app.find("key-dial", cx).is_some());
    assert!(app.find("key-9", cx).is_none());
}

// ---- placing

#[gpui_kit::test]
fn an_action_is_dragged_onto_a_key(cx: &mut TestAppContext) {
    let app = demo(cx);
    drag(&app, "action-actions/text", "key-9", cx);
    assert_eq!(on_key(&app, "9", cx), ["text_2 run", "text_2 face"]);
    assert_eq!(key_label(&app, "9", cx), "Key 9: Type text");
    // Its editor is open.
    assert!(app.find("instance-panel", cx).is_some());
    assert!(app.find("apply-bar", cx).is_some());
    app.click("apply", cx);
    let sent = &app.mock.calls("actions.set")[0]["document"];
    let links = sent["links"].as_array().unwrap();
    assert!(links.iter().any(|l| l["instance"] == "text_2"));
    assert!(app.find("apply-bar", cx).is_none());
}

#[gpui_kit::test]
fn an_action_that_does_not_fit_is_not_put_there(cx: &mut TestAppContext) {
    let app = demo(cx);
    let before = draft(&app, cx);
    // Only for dials, but its screen fits; the rest is for the user.
    drag(&app, "action-example/volume", "key-9", cx);
    let volume = draft(&app, cx);
    assert_eq!(volume.links.len(), before.links.len() + 1);
    app.navigate(
        on(DeviceId::new("logitech", "g910-orion-spectrum", "0")),
        cx,
    );
    click_name(&app, "Library", cx);
    let before = draft(&app, cx);
    drag(&app, "action-actions/clock", "key-g1", cx);
    assert_eq!(draft(&app, cx), before);
    assert!(app.find("notice", cx).is_some());
}

#[gpui_kit::test]
fn an_action_is_placed_with_the_keyboard_only(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_name(&app, "Search actions", cx);
    type_text(&app, "type text", cx);
    keys(&app, "enter", cx);
    let banner = app.label("placing", cx).unwrap();
    assert_eq!(banner, "Choose a key for “Type text”.");
    // The board has the focus: from key 1 to key 4.
    keys(&app, "right right right enter", cx);
    assert_eq!(on_key(&app, "4", cx), ["text_2 run", "text_2 face"]);
    assert!(app.find("placing", cx).is_none());
}

#[gpui_kit::test]
fn escape_gives_up_placing_and_keeps_the_selection(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("key-5", cx);
    app.click("instance-place", cx);
    assert!(app.find("placing", cx).is_some());
    keys(&app, "escape", cx);
    assert!(app.find("placing", cx).is_none());
    assert_eq!(app.label("control-panel", cx).as_deref(), Some("Key 5"));
    assert!(app.find("apply-bar", cx).is_none());
}

#[gpui_kit::test]
fn a_chosen_action_goes_on_the_empty_key_that_is_selected(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("key-9", cx);
    app.click("action-actions/text", cx);
    assert!(app.find("placing", cx).is_none());
    assert_eq!(on_key(&app, "9", cx), ["text_2 run", "text_2 face"]);
}

#[gpui_kit::test]
fn an_action_can_be_made_without_a_key(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("action-actions/multi", cx);
    app.click("add-unplaced", cx);
    let doc = draft(&app, cx);
    let new = doc.instance("multi_2").expect("made");
    assert_eq!(new.slots["keys"], 1);
    assert!(app.find("instance-panel", cx).is_some());
}

#[gpui_kit::test]
fn keys_are_swapped_by_dragging_and_by_choosing(cx: &mut TestAppContext) {
    let app = demo(cx);
    let (one, five) = (on_key(&app, "1", cx), on_key(&app, "5", cx));
    drag(&app, "key-1", "key-5", cx);
    assert_eq!(on_key(&app, "5", cx), one);
    assert_eq!(on_key(&app, "1", cx), five);
    // The key it went to is selected.
    assert_eq!(app.label("control-panel", cx).as_deref(), Some("Key 5"));
    app.click("control-move", cx);
    keys(&app, "right enter", cx);
    assert_eq!(on_key(&app, "6", cx), one);
    assert_eq!(on_key(&app, "5", cx), ["clock_1 face"]);
    // An empty key has nothing to drag.
    let before = draft(&app, cx);
    drag(&app, "key-9", "key-5", cx);
    assert_eq!(draft(&app, cx), before);
}

#[gpui_kit::test]
fn what_cannot_turn_does_not_take_a_dial(cx: &mut TestAppContext) {
    let app = demo(cx);
    let before = draft(&app, cx);
    show(&app, BOARD, "key-dial_6".into(), cx);
    drag(&app, "key-dial_6", "key-35", cx);
    assert_eq!(draft(&app, cx), before);
    assert!(app.find("notice", cx).is_some());
}

#[gpui_kit::test]
fn two_actions_on_one_press_are_pointed_out(cx: &mut TestAppContext) {
    let app = demo(cx);
    drag(&app, "action-actions/text", "key-1", cx);
    // The screen has one owner; the press has two.
    let on_it = on_key(&app, "1", cx);
    assert_eq!(on_it, ["media_1 run", "text_2 run", "text_2 face"]);
    assert!(app.find("notice", cx).is_some());
    app.click(("take-off", 1usize), cx);
    assert_eq!(on_key(&app, "1", cx), ["text_2 run", "text_2 face"]);
    // It is on another device still.
    assert_eq!(links_of(&app, "media_1", cx).len(), 1);
}

#[gpui_kit::test]
fn the_board_comes_into_view_to_choose_a_key(cx: &mut TestAppContext) {
    let app = demo(cx);
    show(&app, BOARD, "page-add".into(), cx);
    let top = |cx: &mut TestAppContext| app.find("key-1", cx).unwrap().bounds().top();
    assert!(top(cx) < px(0.));
    app.click("action-actions/text", cx);
    assert!(top(cx) > px(0.));
}

#[gpui_kit::test]
fn what_gets_the_focus_comes_into_view(cx: &mut TestAppContext) {
    let app = demo(cx);
    let row = |cx: &mut TestAppContext| app.find("instance-system_monitor_1", cx).unwrap().bounds();
    let frame = app.find(BOARD, cx).unwrap().bounds();
    assert!(row(cx).bottom() > frame.bottom());
    let mut tabs = 0;
    while row(cx).bottom() > frame.bottom() {
        keys(&app, "tab", cx);
        tabs += 1;
        assert!(tabs < 60);
    }
    // It is the row that has the focus, not something further down.
    keys(&app, "enter", cx);
    let panel = app.label("instance-panel", cx);
    assert_eq!(panel.as_deref(), Some("Action System monitor"));
}

// ---- the library

#[gpui_kit::test]
fn the_library_is_searched(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_name(&app, "Search actions", cx);
    type_text(&app, "TIME date", cx);
    assert!(app.find("action-actions/clock", cx).is_some());
    assert!(app.find("action-actions/text", cx).is_none());
    type_text(&app, "xyz", cx);
    assert!(app.find("library-empty", cx).is_some());
}

// ---- the editor

#[gpui_kit::test]
fn the_name_and_settings_change_the_draft(cx: &mut TestAppContext) {
    let app = demo(cx);
    click(&app, BOARD, "instance-text_1", cx);
    click_name(&app, "Name", cx);
    keys(&app, "ctrl-a", cx);
    type_text(&app, "Greeting", cx);
    assert_eq!(
        draft(&app, cx).instance("text_1").unwrap().name.as_deref(),
        Some("Greeting")
    );
    click_name(&app, "Text", cx);
    keys(&app, "ctrl-a", cx);
    type_text(&app, "Hello", cx);
    let text = |cx: &TestAppContext| draft(&app, cx).instance("text_1").unwrap().settings.clone();
    assert_eq!(text(cx)["text"], json!("Hello"));
    app.click("discard", cx);
    app.click("ok", cx);
    assert_eq!(text(cx)["text"], json!("Best regards"));
    // The fields show it too: typing goes on from there.
    click_name(&app, "Name", cx);
    keys(&app, "end", cx);
    type_text(&app, "!", cx);
    let name = draft(&app, cx).instance("text_1").unwrap().name.clone();
    assert_eq!(name.as_deref(), Some("Signature!"));
}

/// Every type can be made, opened and applied, or says what is missing in the panel.
#[gpui_kit::test]
fn every_type_of_action_has_an_editor(cx: &mut TestAppContext) {
    let app = demo(cx);
    let types = app.state.actions.read_with(cx, |store, _| {
        let types = store.types().iter();
        let ids = types.flat_map(|p| p.types.iter().map(|t| format!("{}/{}", p.provider, t.id)));
        ids.collect::<Vec<_>>()
    });
    assert_eq!(types.len(), 22);
    for ty in types {
        click_name(&app, "Library", cx);
        click(&app, LIBRARY, format!("action-{ty}"), cx);
        app.click("add-unplaced", cx);
        let panel = app.label("instance-panel", cx);
        assert!(panel.is_some_and(|p| p.starts_with("Action ")), "{ty}");
    }
    let doc = draft(&app, cx);
    assert_eq!(doc.instances.len(), 17 + 22);
}

#[gpui_kit::test]
fn go_to_page_offers_devices_and_pages(cx: &mut TestAppContext) {
    let app = demo(cx);
    click(&app, BOARD, "instance-page_1", cx);
    let settings =
        |cx: &TestAppContext| draft(&app, cx).instance("page_1").unwrap().settings.clone();
    // Next, previous, Main, Media.
    click_name(&app, "Page", cx);
    keys(&app, "down down down enter", cx);
    assert_eq!(settings(cx)["target"], json!("Media"));
    // The device of the key, or the only one that has pages.
    click_name(&app, "Device", cx);
    keys(&app, "down enter", cx);
    assert_eq!(settings(cx)["device"], json!(deck().as_str()));
}

#[gpui_kit::test]
fn settings_of_a_device_are_chosen_from_a_list(cx: &mut TestAppContext) {
    let app = demo(cx);
    click(&app, BOARD, "instance-device_set_1", cx);
    let path = |cx: &TestAppContext| {
        let doc = draft(&app, cx);
        let settings = &doc.instance("device_set_1").unwrap().settings;
        settings["path"].as_str().unwrap().to_owned()
    };
    click_name(&app, "Setting", cx);
    keys(&app, "down enter", cx);
    let chosen = path(cx);
    assert_ne!(chosen, "pointer.dpi");
    let descriptor = app
        .state
        .actions
        .read_with(cx, |store, _| store.descriptors()[&dummy()].clone());
    assert!(descriptor.setting(&chosen).is_some(), "{chosen}");
}

#[gpui_kit::test]
fn a_link_is_added_changed_and_removed(cx: &mut TestAppContext) {
    let app = demo(cx);
    click(&app, BOARD, "instance-text_1", cx);
    click(&app, EDITOR, "add-link-run", cx);
    // The first key that can be pressed, on the page shown.
    click(&app, EDITOR, "link-gesture", cx);
    pick(&app, 2, cx);
    click(&app, EDITOR, "link-save", cx);
    let links = links_of(&app, "text_1", cx);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].gesture.as_deref(), Some("hold"));
    assert_eq!(links[0].hold_ms, None);
    assert_eq!(links[0].page.as_deref(), Some("Main"));
    assert_eq!(links[0].part, PartKind::Press);
    let label = app.label(("link", 0usize), cx).unwrap();
    assert_eq!(label, "Key 1: Hold, Stream Deck + XL, page Main");
    // On every page.
    click(&app, EDITOR, ("link-change", 0usize), cx);
    click(&app, EDITOR, "link-page", cx);
    pick(&app, 0, cx);
    click(&app, EDITOR, "link-save", cx);
    let links = links_of(&app, "text_1", cx);
    assert_eq!((links.len(), &links[0].page), (1, &None));
    // Escape leaves it as it is.
    click(&app, EDITOR, ("link-change", 0usize), cx);
    assert!(app.find("link-form", cx).is_some());
    click(&app, EDITOR, "link-gesture", cx);
    pick(&app, 0, cx);
    keys(&app, "escape", cx);
    assert!(app.find("link-form", cx).is_none());
    assert_eq!(links_of(&app, "text_1", cx), links);
    click(&app, EDITOR, ("link-remove", 0usize), cx);
    assert!(links_of(&app, "text_1", cx).is_empty());
}

#[gpui_kit::test]
fn a_new_link_is_for_the_selected_key_and_says_what_it_takes(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("key-5", cx);
    click(&app, BOARD, "instance-text_1", cx);
    // Selecting an action that is not on key 5 selects no key; select it again beside it.
    click(&app, EDITOR, "add-link-face", cx);
    let label = app.label("link-takes", cx).unwrap();
    assert!(
        label.starts_with("Takes this screen from Play / pause"),
        "{label}"
    );
    click(&app, EDITOR, "link-save", cx);
    assert_eq!(on_key(&app, "1", cx), ["media_1 run", "text_1 face"]);
}

#[gpui_kit::test]
fn slots_are_added_placed_and_removed(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("key-2", cx);
    click(&app, EDITOR, "slot-add-keys", cx);
    let slots = |cx: &TestAppContext| draft(&app, cx).instance("multi_1").unwrap().slots["keys"];
    assert_eq!(slots(cx), 3);
    click(&app, EDITOR, ("slot-place", 2usize), cx);
    app.click("key-9", cx);
    assert_eq!(
        on_key(&app, "9", cx),
        ["multi_1 keys[2].press", "multi_1 keys[2].screen"]
    );
    // The later ones move down.
    click(&app, EDITOR, ("slot-remove", 0usize), cx);
    assert_eq!(slots(cx), 2);
    assert_eq!(
        on_key(&app, "9", cx),
        ["multi_1 keys[1].press", "multi_1 keys[1].screen"]
    );
    assert!(on_key(&app, "2", cx).is_empty());
}

#[gpui_kit::test]
fn an_action_is_deleted_after_a_question(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("key-1", cx);
    app.click("instance-delete", cx);
    keys(&app, "escape", cx);
    assert!(draft(&app, cx).instance("media_1").is_some());
    app.click("instance-delete", cx);
    app.click("ok", cx);
    assert!(draft(&app, cx).instance("media_1").is_none());
    assert!(links_of(&app, "media_1", cx).is_empty());
    assert!(app.find("instance-panel", cx).is_none());
}

#[gpui_kit::test]
fn an_action_of_a_missing_plugin_is_kept(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.mock.change_actions(|doc| {
        doc.instances
            .push(ogm_protocol::actions::Instance::new("scene_1", "obs/scene"));
        let port = ogm_protocol::actions::PortRef::new("run");
        let link = Link::new("scene_1", port, deck(), "17", PartKind::Press);
        doc.links.push(link);
    });
    assert_eq!(key_label(&app, "17", cx), "Key 17: scene");
    app.click("key-17", cx);
    assert!(app.find("instance-panel", cx).is_some());
    assert!(app.find("instance-place", cx).is_none());
    app.click("instance-delete", cx);
    app.click("ok", cx);
    assert!(on_key(&app, "17", cx).is_empty());
}

// ---- overview, pages, times

#[gpui_kit::test]
fn unused_actions_are_listed_and_removed(cx: &mut TestAppContext) {
    let app = demo(cx);
    click(&app, BOARD, "overview-filter", cx);
    pick(&app, 2, cx);
    assert!(app.find("instance-text_1", cx).is_some());
    assert!(app.find("instance-media_1", cx).is_none());
    click(&app, BOARD, "remove-unlinked", cx);
    app.click("ok", cx);
    let doc = draft(&app, cx);
    assert_eq!(doc.instances.len(), 15);
    assert_eq!(doc.links.len(), 37);
    assert!(app.find("overview-empty", cx).is_some());
}

#[gpui_kit::test]
fn pages_are_added_renamed_moved_and_deleted(cx: &mut TestAppContext) {
    let app = demo(cx);
    let pages = |cx: &TestAppContext| draft(&app, cx).pages[&deck()].pages.clone();
    show(&app, BOARD, "page-add".into(), cx);
    click_name(&app, "New page", cx);
    type_text(&app, "Media", cx);
    assert!(app.find("page-error", cx).is_some());
    type_text(&app, " 2", cx);
    keys(&app, "enter", cx);
    assert_eq!(pages(cx), ["Main", "Media", "Media 2"]);
    // The board shows it, and what goes on it is only there.
    assert_eq!(key_label(&app, "1", cx), "Key 1: empty");
    click(&app, BOARD, ("page-rename", 1usize), cx);
    keys(&app, "ctrl-a", cx);
    type_text(&app, "Music", cx);
    keys(&app, "enter", cx);
    assert_eq!(pages(cx), ["Main", "Music", "Media 2"]);
    let counter = links_of(&app, "counter_1", cx);
    assert!(counter.iter().all(|l| l.page.as_deref() == Some("Music")));
    // Escape keeps the name.
    click(&app, BOARD, ("page-rename", 1usize), cx);
    type_text(&app, "x", cx);
    keys(&app, "escape", cx);
    assert_eq!(pages(cx)[1], "Music");
    click(&app, BOARD, ("page-up", 1usize), cx);
    assert_eq!(pages(cx), ["Music", "Main", "Media 2"]);
    // One without links goes at once, others after a question.
    click(&app, BOARD, ("page-delete", 2usize), cx);
    assert_eq!(pages(cx), ["Music", "Main"]);
    click(&app, BOARD, ("page-delete", 0usize), cx);
    assert_eq!(pages(cx), ["Music", "Main"]);
    app.click("ok", cx);
    assert_eq!(pages(cx), ["Main"]);
    assert!(links_of(&app, "counter_1", cx).is_empty());
    app.click("apply", cx);
    assert_eq!(app.mock.calls("actions.set").len(), 1);
    assert!(app.find("apply-bar", cx).is_none());
}

#[gpui_kit::test]
fn times_are_changed_and_checked(cx: &mut TestAppContext) {
    let app = demo(cx);
    show(&app, BOARD, "row-all-hold-ms".into(), cx);
    click_name(&app, "Hold", cx);
    keys(&app, "ctrl-a", cx);
    type_text(&app, "600", cx);
    keys(&app, "enter", cx);
    assert_eq!(draft(&app, cx).gestures.hold_ms, 600);
    app.click("discard", cx);
    app.click("ok", cx);
    assert_eq!(draft(&app, cx).gestures.hold_ms, 500);
}

// ---- applying

#[gpui_kit::test]
fn a_refusal_says_what_and_shows_where(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.mock.change_actions(|doc| {
        doc.links[0].gesture = Some("triple".into());
    });
    cx.run_until_parked();
    drag(&app, "action-actions/text", "key-9", cx);
    app.click("apply", cx);
    let label = app.label(("apply-error", 0usize), cx).unwrap();
    assert!(
        label.starts_with("Play / pause: Run from Stream Deck + XL"),
        "{label}"
    );
    assert!(!label.contains('`'), "{label}");
    app.click(("show-error", 0usize), cx);
    assert_eq!(
        app.label("instance-panel", cx).as_deref(),
        Some("Action Media key")
    );
    // Correcting it there and applying again.
    let at = draft(&app, cx).links_of("media_1").count();
    assert_eq!(at, 3);
    click(&app, EDITOR, ("link-remove", 0usize), cx);
    app.click("apply", cx);
    assert!(app.find("apply-errors", cx).is_none());
    assert!(app.find("apply-bar", cx).is_none());
    let sent = app.mock.calls("actions.set");
    let last: &Value = &sent.last().unwrap()["document"]["links"];
    assert_eq!(last.as_array().unwrap().len(), 38);
}

#[gpui_kit::test]
fn a_change_elsewhere_is_loaded_or_replaced(cx: &mut TestAppContext) {
    let app = demo(cx);
    drag(&app, "action-actions/text", "key-9", cx);
    app.mock.change_actions(|doc| doc.gestures.hold_ms = 700);
    assert!(app.find("changed-elsewhere", cx).is_some());
    app.click("keep-mine", cx);
    assert!(app.find("changed-elsewhere", cx).is_none());
    assert!(app.find("apply-bar", cx).is_some());
    app.mock.change_actions(|doc| doc.gestures.hold_ms = 800);
    assert!(app.find("changed-elsewhere", cx).is_some());
    app.click("load-theirs", cx);
    app.click("ok", cx);
    assert!(app.find("apply-bar", cx).is_none());
    assert_eq!(draft(&app, cx).gestures.hold_ms, 800);
    assert!(on_key(&app, "9", cx).is_empty());
}

#[gpui_kit::test]
fn tab_closes_a_menu(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click("overview-filter", cx);
    assert!(app.find("popup-menu", cx).is_some());
    keys(&app, "tab", cx);
    assert!(app.find("popup-menu", cx).is_none());
}
