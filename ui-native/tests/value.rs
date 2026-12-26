// SPDX-License-Identifier: MIT
//! The value editor by itself: what a user does with mouse and keyboard, and what it reports.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::base::Root;
use gpui_kit::prelude::*;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, Context, Entity, TestAppContext, Window, div, px, size};
use ogm_plugin_api::schema::{Cond, EnumOption, Field, Kind, Unit, Widget};
use ogm_ui::widgets::value::{Changed, EditorContext, Slot, ValueEditor, field_row};
use serde_json::{Value, json};

/// Stands for a page: shows the row, and gives back what the editor reports, as a draft does.
struct Host {
    editor: Entity<ValueEditor>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(field_row(&self.editor, cx))
    }
}

struct App {
    window: AnyWindowHandle,
    editor: Entity<ValueEditor>,
    /// Every value reported.
    reported: Rc<RefCell<Vec<Value>>>,
}

fn open(field: Field, value: Value, cx: &mut TestAppContext) -> App {
    open_with(field, value, EditorContext::default(), cx)
}

fn open_with(field: Field, value: Value, context: EditorContext, cx: &mut TestAppContext) -> App {
    cx.update(ogm_ui::init);
    let reported = Rc::new(RefCell::new(Vec::new()));
    let mut made = None;
    let window = cx.open_window(size(px(900.), px(900.)), |window, cx| {
        let editor = cx.new(|cx| {
            let mut editor = ValueEditor::new(field, Some(&value), &context, window, cx);
            editor.set_saved(Some(&value), cx);
            editor
        });
        made = Some(editor.clone());
        let host = cx.new(|cx| {
            let reported = reported.clone();
            cx.subscribe_in(
                &editor,
                window,
                move |_, editor, _: &Changed, window, cx| {
                    let value = editor.read(cx).value().clone();
                    reported.borrow_mut().push(value.clone());
                    editor.update(cx, |e, cx| e.set_value(Some(&value), window, cx));
                    cx.notify();
                },
            )
            .detach();
            Host { editor }
        });
        // Only an active window tells its fields that they lost the keyboard.
        window.activate_window();
        Root::new(host, window, cx)
    });
    cx.run_until_parked();
    App {
        window: window.into(),
        editor: made.expect("built"),
        reported,
    }
}

impl App {
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Window, &mut gpui_kit::App) -> R,
    ) -> R {
        let result = cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        });
        cx.run_until_parked();
        result.unwrap()
    }

    fn press(&self, keys: &str, cx: &mut TestAppContext) {
        for key in keys.split(' ') {
            self.update(cx, |window, cx| window.press(key, cx));
        }
    }

    fn input(&self, text: &str, cx: &mut TestAppContext) {
        self.update(cx, |window, cx| window.input(text, cx));
    }

    /// Clicks the element with this accessible name.
    fn click(&self, label: &str, cx: &mut TestAppContext) {
        self.update(cx, |window, cx| {
            let at = window.find_by_label(label).bounds().center();
            window.drag(at, at, cx);
        });
    }

    fn has(&self, label: &str, cx: &mut TestAppContext) -> bool {
        self.update(cx, |window, _| !window.find_all_by_label(label).is_empty())
    }

    fn focused(&self, label: &str, cx: &mut TestAppContext) -> bool {
        self.update(cx, |window, _| {
            let found = window.find_all_by_label(label);
            found.iter().any(|e| e.focused() == Some(true))
        })
    }

    fn focus(&self, cx: &mut TestAppContext) {
        let editor = self.editor.clone();
        self.update(cx, |window, cx| {
            assert!(editor.update(cx, |e, cx| e.focus(window, cx)));
        });
    }

    fn value(&self, cx: &TestAppContext) -> Value {
        self.editor.read_with(cx, |e, _| e.value().clone())
    }

    fn set(&self, value: Value, cx: &mut TestAppContext) {
        let editor = self.editor.clone();
        self.update(cx, |window, cx| {
            editor.update(cx, |e, cx| e.set_value(Some(&value), window, cx));
        });
    }

    /// Everything shown as wrong.
    fn problems(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.update(cx, |window, _| {
            let alerts = window.find_all_by_role(gpui_kit::Role::Alert);
            let text = |a: &gpui_kit::test::ElementSnapshot| a.label().unwrap_or("").to_owned();
            alerts.iter().map(text).collect()
        })
    }

    fn reported(&self) -> Vec<Value> {
        self.reported.take()
    }
}

fn dpi() -> Field {
    let kind = Kind::int_with(100, 12000, 50, Some(Unit::Dpi));
    Field::new("dpi", "DPI", kind)
}

fn stages() -> Field {
    Field::new("stages", "Stages", Kind::list(dpi().kind, 1, 4))
}

#[gpui_kit::test]
fn a_switch_and_undo(cx: &mut TestAppContext) {
    let app = open(Field::new("on", "Lights", Kind::Bool), json!(true), cx);
    assert!(!app.has("Lights: undo", cx));
    app.click("Lights", cx);
    assert_eq!(app.reported(), [json!(false)]);
    app.click("Lights: undo", cx);
    assert_eq!(app.reported(), [json!(true)]);
    assert!(!app.has("Lights: undo", cx));
    // With the keyboard.
    app.press("tab space", cx);
    assert_eq!(app.reported(), [json!(false)]);
}

#[gpui_kit::test]
fn a_number_is_typed(cx: &mut TestAppContext) {
    let app = open(dpi(), json!(1600), cx);
    app.focus(cx);
    app.press("ctrl-a", cx);
    app.input("80", cx);
    // Not finished: neither reported nor complained about.
    assert_eq!(app.reported(), [json!(8), json!(80)][..0]);
    assert!(app.problems(cx).is_empty());
    app.input("0", cx);
    assert_eq!(app.reported(), [json!(800)]);
    app.press("enter", cx);
    assert_eq!(app.reported(), [json!(800)][..0]);

    app.press("ctrl-a", cx);
    app.input("810", cx);
    app.press("enter", cx);
    assert_eq!(app.value(cx), json!(810));
    let wrong = "Goes in steps of 50: use 800 or 850.";
    assert_eq!(app.problems(cx), [wrong]);

    // Text that is no number stays, and is no valid value.
    app.press("ctrl-a", cx);
    app.input("fast", cx);
    app.press("tab", cx);
    assert_eq!(app.value(cx), json!("fast"));
    assert_eq!(app.problems(cx), ["Enter a whole number."]);
    let shown = app.update(cx, |window, _| {
        let field = window.find("control");
        field.value().map(str::to_owned)
    });
    assert_eq!(shown.as_deref(), Some("fast"));
}

#[gpui_kit::test]
fn escape_brings_back_the_number(cx: &mut TestAppContext) {
    let app = open(dpi(), json!(1600), cx);
    app.focus(cx);
    app.press("ctrl-a", cx);
    app.input("3200", cx);
    assert_eq!(app.value(cx), json!(3200));
    app.press("escape", cx);
    assert_eq!(app.value(cx), json!(1600));
    app.press("tab", cx);
    assert_eq!(app.value(cx), json!(1600));
}

#[gpui_kit::test]
fn keys_and_buttons_step_a_number(cx: &mut TestAppContext) {
    let app = open(dpi(), json!(1600), cx);
    app.focus(cx);
    app.press("up", cx);
    app.press("pageup", cx);
    app.press("down down", cx);
    let steps = [1650, 2150, 2100, 2050].map(|n| json!(n));
    assert_eq!(app.reported(), steps);
    app.click("DPI: more by 50", cx);
    assert_eq!(app.value(cx), json!(2100));
    app.set(json!(12000), cx);
    app.press("up", cx);
    assert_eq!(app.value(cx), json!(12000));
}

#[gpui_kit::test]
fn the_slider_moves_with_keys_and_mouse(cx: &mut TestAppContext) {
    let kind = Kind::float(0.1, 2., None);
    let app = open(Field::new("s", "Speed", kind), json!(1.), cx);
    // The slider is before the field.
    app.press("tab right", cx);
    assert_eq!(app.value(cx), json!(1.01));
    app.press("end", cx);
    assert_eq!(app.value(cx), json!(2.));
    app.update(cx, |window, cx| {
        let track = window.find("slider").bounds();
        let y = track.center().y;
        let at = |x| gpui_kit::point(x, y);
        window.drag(at(track.right() - px(9.)), at(track.left()), cx);
    });
    assert_eq!(app.value(cx), json!(0.1));
}

#[gpui_kit::test]
fn a_value_from_elsewhere_does_not_take_what_is_typed(cx: &mut TestAppContext) {
    let app = open(dpi(), json!(1600), cx);
    app.focus(cx);
    app.press("ctrl-a", cx);
    app.input("32", cx);
    app.set(json!(400), cx);
    app.input("00", cx);
    assert_eq!(app.value(cx), json!(3200));
    app.press("enter", cx);
    app.set(json!(500), cx);
    app.press("up", cx);
    assert_eq!(app.value(cx), json!(550));
}

#[gpui_kit::test]
fn texts_explain_what_is_wrong(cx: &mut TestAppContext) {
    let kind = Kind::String {
        max_len: Some(8),
        pattern: Some("[A-Z]*".into()),
    };
    let field = Field::new("tag", "Tag", kind).description("Upper-case letters");
    let app = open(field, json!("A"), cx);
    app.focus(cx);
    app.press("end", cx);
    app.input("bc!", cx);
    assert!(app.problems(cx).is_empty());
    app.press("enter", cx);
    assert_eq!(app.value(cx), json!("Abc!"));
    assert_eq!(app.problems(cx), ["Not accepted: see the description."]);
}

#[gpui_kit::test]
fn buttons_and_radios_choose(cx: &mut TestAppContext) {
    let kind = Kind::options([("a", "One"), ("b", "Two"), ("c", "Three")]);
    let app = open(Field::new("e", "Which", kind.clone()), json!("a"), cx);
    app.click("Two", cx);
    // The one chosen stays chosen.
    app.click("Two", cx);
    assert_eq!(app.reported(), [json!("b")]);
    app.press("tab enter", cx);
    assert_eq!(app.reported().len(), 1);

    let radios = Field::new("e", "Which", kind).widget(Widget::Radio);
    let app = open(radios, json!("a"), cx);
    app.press("tab down", cx);
    app.press("space", cx);
    assert_eq!(app.value(cx), json!("b"));
}

#[gpui_kit::test]
fn a_list_to_open_works_with_keys(cx: &mut TestAppContext) {
    let options = ["one", "two", "three", "four", "five"].map(|o| (o, o));
    let field = Field::new("e", "Which", Kind::options(options));
    let app = open(field, json!("gone"), cx);
    let gone = "“gone” is not offered any more. Choose another.";
    assert_eq!(app.problems(cx), [gone]);
    app.focus(cx);
    // The first line is the value that is gone.
    app.press("enter down enter", cx);
    assert_eq!(app.value(cx), json!("one"));
    assert!(app.problems(cx).is_empty());
}

#[gpui_kit::test]
fn a_long_list_is_searched(cx: &mut TestAppContext) {
    let zones =
        (0..20).map(|i| EnumOption::new(format!("Area/City_{i}"), format!("Area/City_{i}")));
    let field = Field::new("z", "Zone", Kind::string()).suggestions(zones.collect());
    let app = open(field, json!("Area/City_3"), cx);
    app.focus(cx);
    app.press("enter", cx);
    app.input("city 17", cx);
    app.press("enter", cx);
    assert_eq!(app.value(cx), json!("Area/City_17"));
}

#[gpui_kit::test]
fn colors(cx: &mut TestAppContext) {
    let app = open(
        Field::new("c", "Color", Kind::color()),
        json!("#ff6600"),
        cx,
    );
    app.focus(cx);
    app.press("ctrl-a", cx);
    app.input("0f0", cx);
    app.press("enter", cx);
    assert_eq!(app.value(cx), json!("#00ff00"));
    app.press("ctrl-a", cx);
    app.input("green", cx);
    app.press("enter", cx);
    assert_eq!(app.problems(cx), ["Enter a color such as #ff6600."]);
    app.press("escape", cx);
}

#[gpui_kit::test]
fn a_key_binding_keeps_its_arguments(cx: &mut TestAppContext) {
    let value = json!({ "action": "a.b", "args": { "x": 1 } });
    let app = open(Field::new("k", "Key", Kind::KeyBinding), value, cx);
    app.focus(cx);
    app.press("end", cx);
    app.input("c", cx);
    let changed = json!({ "action": "a.bc", "args": { "x": 1 } });
    assert_eq!(app.value(cx), changed);
    app.press("ctrl-a backspace enter", cx);
    assert_eq!(app.value(cx), json!({ "action": "none" }));
}

#[gpui_kit::test]
fn items_come_and_go(cx: &mut TestAppContext) {
    let app = open(stages(), json!([800, 1600, 3200]), cx);
    app.click("Add: Stage", cx);
    assert_eq!(app.value(cx), json!([800, 1600, 3200, 3200]));
    // The new one has the keyboard; the list is full.
    app.press("ctrl-a", cx);
    app.input("6400", cx);
    assert_eq!(app.value(cx), json!([800, 1600, 3200, 6400]));
    app.click("Add: Stage", cx);
    assert_eq!(app.value(cx).as_array().unwrap().len(), 4);
    app.click("Stage 2: remove", cx);
    assert_eq!(app.value(cx), json!([800, 3200, 6400]));
    // The keyboard is on the next one's button.
    app.press("enter", cx);
    assert_eq!(app.value(cx), json!([800, 6400]));
    app.press("enter", cx);
    assert_eq!(app.value(cx), json!([800]));
    // One must stay.
    app.click("Stage 1: remove", cx);
    assert_eq!(app.value(cx), json!([800]));
    // Several changes are one change of the list.
    app.click("Stages: undo", cx);
    assert_eq!(app.value(cx), json!([800, 1600, 3200]));
}

#[gpui_kit::test]
fn the_wrong_item_says_so(cx: &mut TestAppContext) {
    let app = open(stages(), json!([800, 50, 1600]), cx);
    let message = "Must be from 100 to 12000 DPI.";
    assert_eq!(app.problems(cx), [message]);
    app.set(json!([]), cx);
    assert_eq!(app.problems(cx), ["Needs 1 to 4 items."]);
}

fn steps() -> Field {
    let action = Kind::options([("none", "Nothing"), ("keys", "Press keys"), ("url", "Open")]);
    let item = Kind::Struct {
        fields: vec![
            Field::new("type", "Do", action).default_value("none"),
            Field::new("keys", "Keys", Kind::string())
                .default_value("")
                .visible_if(Cond::eq("type", "keys")),
            Field::new("wait", "Wait", Kind::int(0, 1000))
                .widget(Widget::Spinbox)
                .default_value(0),
        ],
    };
    Field::new("steps", "Steps", Kind::list(item, 0, 5))
}

#[gpui_kit::test]
fn items_keep_their_text_when_they_move(cx: &mut TestAppContext) {
    let value = json!([{ "type": "keys", "keys": "a" }, { "type": "keys", "keys": "b" }]);
    let app = open(steps(), value, cx);
    // Text that is wrong in the second one.
    app.update(cx, |window, cx| {
        let fields = window.find_all_by_label("Wait");
        let at = fields[1].bounds().center();
        window.drag(at, at, cx);
    });
    app.press("ctrl-a", cx);
    app.input("x", cx);
    app.click("Step 2: move up", cx);
    let moved = json!([
        { "type": "keys", "keys": "b", "wait": "x" },
        { "type": "keys", "keys": "a" },
    ]);
    assert_eq!(app.value(cx), moved);
    // It is the first now: the other button has the keyboard, and takes it back.
    assert!(app.focused("Step 1: move down", cx));
    app.press("enter", cx);
    assert_eq!(app.value(cx)[1]["wait"], json!("x"));
    assert_eq!(app.problems(cx), ["Enter a whole number."]);

    app.click("Step 1: copy", cx);
    assert_eq!(app.value(cx)[1]["keys"], json!("a"));
    assert_eq!(app.value(cx)[2]["keys"], json!("b"));
}

#[gpui_kit::test]
fn a_new_step_is_empty_and_shows_what_applies(cx: &mut TestAppContext) {
    let app = open(steps(), json!([]), cx);
    app.click("Add: Step", cx);
    let empty = json!({ "type": "none", "keys": "", "wait": 0 });
    assert_eq!(app.value(cx), json!([empty]));
    assert!(!app.has("Keys", cx));
    app.click("Press keys", cx);
    assert!(app.has("Keys", cx));
    app.click("Step 1: fold", cx);
    assert!(!app.has("Keys", cx));
    app.click("Step 1: open", cx);
    assert!(app.has("Keys", cx));
}

#[gpui_kit::test]
fn named_items_are_tabs(cx: &mut TestAppContext) {
    let item = Kind::Struct {
        fields: vec![
            Field::new("name", "Name", Kind::string()),
            dpi().default_value(800),
        ],
    };
    let field = Field::new("p", "Profiles", Kind::list(item, 1, 3));
    let app = open(field, json!([{ "name": "Work", "dpi": 400 }]), cx);
    app.click("Add: Profile", cx);
    let new = json!({ "name": "Profile 2", "dpi": 800 });
    assert_eq!(app.value(cx)[1], new);
    app.press("ctrl-a", cx);
    app.input("Games", cx);
    assert_eq!(app.value(cx)[1]["name"], json!("Games"));
    app.click("Profile 2: move left", cx);
    assert_eq!(app.value(cx)[0]["name"], json!("Games"));
    app.click("Profile 1: remove", cx);
    assert_eq!(app.value(cx), json!([{ "name": "Work", "dpi": 400 }]));
}

#[gpui_kit::test]
fn structs_mark_and_undo_single_fields(cx: &mut TestAppContext) {
    let kind = Kind::Struct {
        fields: vec![
            Field::new("name", "Name", Kind::string()),
            dpi().default_value(800),
        ],
    };
    // Without the field that has a default, and with one that is not known any more.
    let value = json!({ "name": "a", "old": 1 });
    let app = open(Field::new("p", "Profile", kind), value, cx);
    let unknown = "old: Not known here any more. It goes away with the next change.";
    assert_eq!(app.problems(cx), [unknown]);
    app.click("DPI: more by 50", cx);
    assert_eq!(app.value(cx), json!({ "name": "a", "dpi": 850 }));
    assert!(app.problems(cx).is_empty());
    assert!(!app.has("Name: undo", cx));
    app.click("DPI: undo", cx);
    assert_eq!(app.value(cx), json!({ "name": "a", "dpi": 800 }));
    // The same as before, though the default is written out now.
    assert!(!app.has("Profile: undo", cx));
    app.set(json!({}), cx);
    assert_eq!(app.problems(cx), ["Name: Needs a value."]);
}

#[gpui_kit::test]
fn refusals_are_shown_where_they_belong_until_changed(cx: &mut TestAppContext) {
    let app = open(stages(), json!([800, 1600]), cx);
    let refuse = |reasons: &[(&str, &str)], cx: &mut TestAppContext| {
        let reasons: BTreeMap<_, _> = (reasons.iter())
            .map(|(path, reason)| ((*path).to_owned(), (*reason).to_owned()))
            .collect();
        app.editor.update(cx, |e, cx| e.set_refused(&reasons, cx));
    };
    refuse(&[("[1]", "Not this one."), ("[7]", "Gone.")], cx);
    let mut shown = app.problems(cx);
    shown.sort();
    assert_eq!(shown, ["Gone.", "Not this one."]);
    app.click("Stage 2: more by 50", cx);
    assert!(app.problems(cx).is_empty());
    refuse(&[("", "No.")], cx);
    assert_eq!(app.problems(cx), ["No."]);
    refuse(&[], cx);
    assert!(app.problems(cx).is_empty());
}

#[gpui_kit::test]
fn a_disabled_editor_changes_nothing(cx: &mut TestAppContext) {
    let app = open(stages(), json!([800, 1600]), cx);
    app.editor.update(cx, |e, cx| e.set_disabled(true, cx));
    for button in ["Stage 1: more by 50", "Stage 1: remove", "Add: Stage"] {
        app.click(button, cx);
    }
    app.press("tab up", cx);
    assert_eq!(app.value(cx), json!([800, 1600]));
    assert!(app.reported().is_empty());
}

/// A control from outside, as curves and key layouts will be.
struct Plugged {
    slot_editor: Entity<ValueEditor>,
}

impl Render for Plugged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.slot_editor.clone();
        let points = editor.read(cx).value().as_array().map_or(0, Vec::len);
        gpui_kit::component::button::Button::new("plugged")
            .label(format!("{points} points"))
            .on_click(move |_, _, cx| {
                editor.update(cx, |e, cx| e.edit(json!([[0, 0], [5, 5], [9, 9]]), cx));
            })
    }
}

#[gpui_kit::test]
fn other_widgets_plug_in_also_below_a_struct(cx: &mut TestAppContext) {
    use ogm_plugin_api::schema::Axis;
    let axis = || Axis::new("x", 0., 10., None);
    let curve = Kind::Curve {
        x: axis(),
        y: axis(),
        min_points: 2,
        max_points: 5,
    };
    let fan = Kind::Struct {
        fields: vec![Field::new("curve", "Curve", curve)],
    };
    let parents = Rc::new(RefCell::new(Vec::new()));
    let seen = parents.clone();
    let plug = move |slot: &Slot, _: &mut Window, cx: &mut gpui_kit::App| {
        if !matches!(slot.field.kind, Kind::Curve { .. }) {
            return None;
        }
        seen.borrow_mut().push(slot.parent.is_some());
        let editor = slot.editor.upgrade()?;
        let view = cx.new(|cx| {
            cx.observe(&editor, |_, _, cx| cx.notify()).detach();
            Plugged {
                slot_editor: editor,
            }
        });
        Some(view.into())
    };
    let context = EditorContext {
        plug: Some(Rc::new(plug)),
        ..Default::default()
    };
    let value = json!({ "curve": [[0, 0], [10, 10]] });
    let app = open_with(Field::new("fan", "Fan", fan), value, context, cx);
    assert_eq!(*parents.borrow(), [true]);
    app.click("2 points", cx);
    assert_eq!(app.value(cx)["curve"][2], json!([9, 9]));
    assert!(app.has("3 points", cx));
}
