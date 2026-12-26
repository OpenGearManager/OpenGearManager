// SPDX-License-Identifier: MIT
//! The editor for a value of any [`Kind`]: a setting of a device, an argument of an action, a
//! setting of an action. It knows no daemon and no draft: a value goes in, [`Changed`] comes
//! out, and [`ValueEditor::value`] is the value then.
//!
//! ```ignore
//! let context = EditorContext { layouts: descriptor.layouts.clone().into(), ..Default::default() };
//! let editor = cx.new(|cx| ValueEditor::new(setting.field.clone(), draft.get(path), &context, window, cx));
//! editor.update(cx, |e, cx| e.set_saved(applied.get(path), cx));       // marks what is not applied
//! cx.subscribe(&editor, |page, editor, _: &Changed, cx| {              // the user changed it
//!     page.draft.insert(path, editor.read(cx).value().clone());
//! });
//! // in render: the label, description, "changed" with undo, the control and what is wrong
//! field_row(&editor, cx)
//! ```
//!
//! - **Keep the entity** as long as the field is shown; make no new one per render. Give a
//!   value that changed elsewhere with [`ValueEditor::set_value`]; giving back what the
//!   editor just reported does nothing.
//! - **Invalid values are values.** A number that is too large, and even a text that is no
//!   number, is reported like any other and kept in the draft. [`check`] says what is wrong
//!   with it (empty: apply it), the editor shows it.
//! - Lists and structs are editors of editors. An item keeps its editor, with cursor and
//!   text, when items are added, moved or removed around it.
//! - **Curves, key layouts and web pages** come from a [`Plug`] in the [`EditorContext`],
//!   which can also replace the control of any other field.

mod check;
mod color;
mod input;
mod list;
mod picture;
mod record;
mod row;
mod select;
mod text;

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, Context, Div, Entity, EventEmitter, Role, SharedString,
    TestSupportExt as _, WeakEntity, Window, div,
};
use ogm_plugin_api::schema::{DeviceLayout, Field, Kind, Widget};
use serde_json::{Value, json};

use crate::ui::muted;

pub use check::{Problem, check};
pub use picture::image_of_data_url;
pub use row::{Row, field_row};
pub use text::{display, empty_value, same, unit_label};

use color::ColorInput;
use input::{NumberInput, TextInput};
use list::List;
use picture::Picture;
use record::Record;
use select::SelectInput;

/// The user changed the value; [`ValueEditor::value`] has it.
#[derive(Debug, Clone, Copy)]
pub struct Changed;

/// What editors need besides the field, the same for all below one.
#[derive(Clone, Default)]
pub struct EditorContext {
    /// Of the device, for kinds that color or bind its keys.
    pub layouts: Rc<[DeviceLayout]>,
    pub plug: Option<Plug>,
}

/// Makes the control of a field in place of the usual one; `None`: the usual one. Asked once
/// per editor, for nested fields too. The view gets its value from `slot`, reports with
/// [`ValueEditor::edit`], and observes `slot.editor` to follow
/// [`value`](ValueEditor::value) and [`is_disabled`](ValueEditor::is_disabled).
pub type Plug = Rc<dyn Fn(&Slot, &mut Window, &mut App) -> Option<AnyView>>;

/// Where a [`Plug`] puts its control.
pub struct Slot {
    /// Not to be read before [`Plug`] has returned: it is being made.
    pub editor: WeakEntity<ValueEditor>,
    /// The editor of the struct or list this one is a part of: web components are given the
    /// whole struct. The same restriction.
    pub parent: Option<WeakEntity<ValueEditor>>,
    pub field: Rc<Field>,
    pub value: Value,
    pub layouts: Rc<[DeviceLayout]>,
}

pub struct ValueEditor {
    field: Rc<Field>,
    context: EditorContext,
    /// Without one of its own: the default.
    value: Value,
    /// What the device has; `None`: not known, or not to be compared.
    saved: Option<Value>,
    disabled: bool,
    /// Why the daemon refused this value.
    refused: Option<SharedString>,
    /// The text differs from the value: it is not finished, or cannot be read. What is wrong
    /// is not shown before the user is done.
    typing: bool,
    body: Body,
}

/// The state of the control. Those without any are drawn from the value.
enum Body {
    Plain,
    Text(TextInput),
    Number(NumberInput),
    Color(ColorInput),
    Select(SelectInput),
    Picture(Picture),
    List(List),
    Record(Record),
    Plugged(AnyView),
}

impl EventEmitter<Changed> for ValueEditor {}

impl ValueEditor {
    /// `value: None`: it has none yet; the default is shown.
    pub fn new(
        field: Field,
        value: Option<&Value>,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::below(None, field, value, context, window, cx)
    }

    /// As part of a list or struct.
    fn below(
        parent: Option<WeakEntity<Self>>,
        field: Field,
        value: Option<&Value>,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = Rc::new(field);
        let value = text::or_default(&field, value);
        let slot = Slot {
            editor: cx.weak_entity(),
            parent,
            field: field.clone(),
            value: value.clone(),
            layouts: context.layouts.clone(),
        };
        let plugged = context
            .plug
            .as_ref()
            .and_then(|plug| plug(&slot, window, cx));
        let body = match plugged {
            Some(view) => Body::Plugged(view),
            None => Body::new(&field, &value, context, window, cx),
        };
        Self {
            field,
            context: context.clone(),
            value,
            saved: None,
            disabled: false,
            refused: None,
            typing: false,
            body,
        }
    }

    pub fn field(&self) -> &Rc<Field> {
        &self.field
    }

    /// The value shown. May be invalid: see [`check`].
    pub fn value(&self) -> &Value {
        &self.value
    }

    pub fn layouts(&self) -> &Rc<[DeviceLayout]> {
        &self.context.layouts
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Everything wrong with the value.
    pub fn problems(&self) -> Vec<Problem> {
        check(&self.field, &self.value, &self.context.layouts)
    }

    /// Shows a value that changed elsewhere; reports nothing.
    pub fn set_value(
        &mut self,
        value: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = text::or_default(&self.field, value);
        if value == self.value {
            return;
        }
        self.value = value;
        self.refused = None;
        self.show_value(window, cx);
        cx.notify();
    }

    /// What the device has now: fields that differ are marked and can be undone. `None`:
    /// nothing is marked. A saved struct marks its fields one by one.
    pub fn set_saved(&mut self, saved: Option<&Value>, cx: &mut Context<Self>) {
        self.saved = saved.cloned();
        if let Body::Record(record) = &self.body {
            record.set_saved(saved, cx);
        }
        cx.notify();
    }

    /// Whether the value differs from the saved one.
    pub fn is_changed(&self) -> bool {
        (self.saved.as_ref()).is_some_and(|saved| !same(&self.field.kind, saved, &self.value))
    }

    pub fn saved(&self) -> Option<&Value> {
        self.saved.as_ref()
    }

    /// Back to the saved value, as the user's change.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = self.saved.clone() else {
            return;
        };
        self.set_value(Some(&saved), window, cx);
        self.typing = false;
        cx.emit(Changed);
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled == disabled {
            return;
        }
        self.disabled = disabled;
        match &self.body {
            Body::List(list) => list.set_disabled(disabled, cx),
            Body::Record(record) => record.set_disabled(disabled, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Why the daemon refused parts of this value, by path below it (`""`, `[1]`, `.name`):
    /// from [`errors_by_path`](crate::backend::errors_by_path), without the setting's own
    /// path. Shown at the parts until they change. Empty: nothing is refused.
    pub fn set_refused(&mut self, reasons: &BTreeMap<String, String>, cx: &mut Context<Self>) {
        let mut own = Vec::new();
        let mut below: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (path, reason) in reasons {
            match split_path(path) {
                Some((part, rest)) => {
                    let part = below.entry(part.to_owned()).or_default();
                    part.insert(rest.to_owned(), reason.clone());
                }
                None => own.push(reason.clone()),
            }
        }
        let none = BTreeMap::new();
        let mut give = |part: String, editor: &Entity<Self>| {
            let reasons = below.remove(&part);
            editor.update(cx, |e, cx| {
                e.set_refused(reasons.as_ref().unwrap_or(&none), cx);
            });
        };
        match &self.body {
            Body::List(list) => {
                for (i, editor) in list.editors().enumerate() {
                    give(format!("[{i}]"), editor);
                }
            }
            Body::Record(record) => {
                for editor in record.editors() {
                    give(format!(".{}", record.key_of(editor)), editor);
                }
            }
            _ => {}
        }
        // For what has no editor here.
        own.extend(below.into_values().flat_map(BTreeMap::into_values));
        self.refused = (!own.is_empty()).then(|| own.join(" ").into());
        cx.notify();
    }

    /// For the control of a [`Plug`]: the user chose this value.
    pub fn edit(&mut self, value: Value, cx: &mut Context<Self>) {
        if value == self.value {
            return;
        }
        self.value = value;
        self.refused = None;
        cx.emit(Changed);
        cx.notify();
    }

    /// Moves the keyboard to the first control that can take it. `false`: there is none.
    pub fn focus(&self, window: &mut Window, cx: &mut App) -> bool {
        match &self.body {
            Body::Text(text) => text.focus(window, cx),
            Body::Number(number) => number.focus(window, cx),
            Body::Color(color) => color.focus(window, cx),
            Body::Select(select) => select.focus(window, cx),
            Body::List(list) => {
                let mut editors = list.editors();
                return editors.any(|e| focus_editor(e, window, cx));
            }
            Body::Record(record) => {
                let shown = record.shown(&self.value);
                return shown.iter().any(|e| focus_editor(e, window, cx));
            }
            Body::Plain | Body::Picture(_) | Body::Plugged(_) => return false,
        }
        true
    }

    /// Needs the whole width, so its label goes above it.
    fn is_wide(&self) -> bool {
        matches!(
            self.field.kind,
            Kind::List { .. }
                | Kind::Struct { .. }
                | Kind::Curve { .. }
                | Kind::Layout { .. }
                | Kind::WebComponent { .. }
        )
    }

    fn label(&self) -> SharedString {
        self.field.label.as_str().to_owned().into()
    }

    /// Brings the control in line with a value from outside.
    fn show_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The body is taken out as it needs the rest of the editor.
        let mut body = std::mem::replace(&mut self.body, Body::Plain);
        match &mut body {
            Body::Plain | Body::Plugged(_) => {}
            Body::Text(text) => text.show(self, window, cx),
            Body::Number(number) => number.show(self, window, cx),
            Body::Color(color) => color.show(self, window, cx),
            Body::Select(select) => select.show(self, window, cx),
            Body::Picture(picture) => picture.show(&self.value),
            Body::List(list) => list.show(self, window, cx),
            Body::Record(record) => record.show(&self.value, window, cx),
        }
        self.body = body;
    }

    /// What is wrong with the value itself; its parts show their own.
    fn own_problems(&self) -> Vec<SharedString> {
        if self.typing {
            return Vec::new();
        }
        let parts: Box<dyn Fn(&Problem) -> bool> = match &self.body {
            Body::List(_) => Box::new(|p| p.path.starts_with('[')),
            Body::Record(record) => {
                let shown: Vec<String> = (record.shown(&self.value).iter())
                    .map(|e| record.key_of(e).to_owned())
                    .collect();
                let object = self.value.as_object();
                Box::new(move |p| {
                    // The editor of a field without a value shows the empty one, which may be
                    // right; only the struct knows that there is none.
                    split_path(&p.path).is_some_and(|(part, _)| {
                        let key = &part[1..];
                        shown.iter().any(|k| k == key)
                            && object.is_some_and(|o| o.contains_key(key))
                    })
                })
            }
            _ => Box::new(|_| false),
        };
        let own: Vec<SharedString> = (self.problems().iter())
            .filter(|p| !parts(p))
            .map(|p| p.to_string().into())
            .collect();
        // Our words for what we know too; the daemon's for the rest.
        if own.is_empty() {
            self.refused.iter().cloned().collect()
        } else {
            own
        }
    }

    fn control(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.body {
            Body::Plain => self.plain(cx),
            Body::Text(text) => text.render(self, cx),
            Body::Number(number) => number.render(self, cx),
            Body::Color(color) => color.render(self, cx),
            Body::Select(select) => select.render(self),
            Body::Picture(picture) => picture.render(self, cx),
            Body::List(list) => list.render(self, window, cx),
            Body::Record(record) => record.render(self, cx),
            Body::Plugged(view) => view.clone().into_any_element(),
        }
    }

    fn plain(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.field.kind {
            Kind::Bool => {
                let switch = Switch::new("control")
                    .checked(self.value == json!(true))
                    .disabled(self.disabled)
                    .accessibility_label(self.label())
                    .on_change(cx.listener(|this, on: &bool, _, cx| this.edit(json!(on), cx)));
                // As high as other controls, to stand in line with the label.
                div()
                    .flex()
                    .items_center()
                    .min_h_8()
                    .child(switch)
                    .into_any_element()
            }
            Kind::Enum { options } => {
                let current = options.iter().position(|o| self.value == *o.value);
                if self.field.hints.widget == Some(Widget::Radio) {
                    let values: Vec<_> = options.iter().map(|o| o.value.clone()).collect();
                    let radios = options.iter().enumerate().map(|(i, option)| {
                        Radio::new(("option", i)).label(option.label.as_str().to_owned())
                    });
                    return RadioGroup::vertical("control")
                        .selected_index(current)
                        .disabled(self.disabled)
                        .children(radios)
                        .on_change(cx.listener(move |this, i: &usize, _, cx| {
                            this.edit(json!(values[*i]), cx);
                        }))
                        .into_any_element();
                }
                select::segments(self, options, current, cx)
            }
            _ => muted("Cannot be changed in this app.", cx).into_any_element(),
        }
    }

    /// The description of the option chosen.
    fn hint(&self) -> Option<SharedString> {
        let options = match &self.field.kind {
            Kind::Enum { options } => options,
            Kind::String { .. } => &self.field.hints.suggestions,
            _ => return None,
        };
        let option = options.iter().find(|o| self.value == *o.value)?;
        Some(option.description.as_ref()?.as_str().to_owned().into())
    }
}

impl Body {
    fn new(
        field: &Rc<Field>,
        value: &Value,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Self {
        match &field.kind {
            Kind::Bool | Kind::WebComponent { .. } => Self::Plain,
            Kind::Int { .. } | Kind::Float { .. } => {
                Self::Number(NumberInput::new(field, value, window, cx))
            }
            Kind::Enum { options } => {
                if select::fits_segments(field.hints.widget, options) {
                    Self::Plain
                } else {
                    Self::Select(SelectInput::new(field, value, window, cx))
                }
            }
            Kind::String { .. } if !field.hints.suggestions.is_empty() => {
                Self::Select(SelectInput::new(field, value, window, cx))
            }
            Kind::Color { .. } => Self::Color(ColorInput::new(field, value, window, cx)),
            Kind::List { .. } => Self::List(List::new(field, value, context, window, cx)),
            Kind::Struct { fields } => {
                Self::Record(Record::new(fields, value, context, window, cx))
            }
            Kind::Image { .. } => Self::Picture(Picture::new(value)),
            // Without a plug, a curve or layout can be edited as JSON.
            Kind::String { .. } | Kind::KeyBinding | Kind::Curve { .. } | Kind::Layout { .. } => {
                Self::Text(TextInput::new(field, value, window, cx))
            }
        }
    }
}

impl Render for ValueEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let control = self.control(window, cx);
        v_flex()
            .id(SharedString::from(format!("value-{}", self.field.key)))
            .test_support()
            .w_full()
            .min_w_0()
            .gap_1()
            .child(control)
            .children(self.hint().map(|hint| muted(hint, cx).text_xs()))
            .children((self.own_problems().into_iter().enumerate()).map(|(i, p)| problem(i, p, cx)))
    }
}

/// What is wrong, below the control it belongs to.
fn problem(i: usize, message: SharedString, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(("problem", i))
        .test_support()
        .role(Role::Alert)
        .aria_label(message.clone())
        .text_sm()
        .text_color(cx.theme().danger)
        .child(message)
}

fn focus_editor(editor: &Entity<ValueEditor>, window: &mut Window, cx: &mut App) -> bool {
    // Handles only: focusing reads no editor.
    let editor = editor.clone();
    editor.update(cx, |editor, cx| editor.focus(window, cx))
}

/// `[0].name` is `[0]` and `.name`; `.a.b` is `.a` and `.b`. `None`: the value itself.
fn split_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.get(1..)?;
    let end = if path.starts_with('[') {
        path.find(']')? + 1
    } else if path.starts_with('.') {
        rest.find(['.', '[']).map_or(path.len(), |i| i + 1)
    } else {
        return None;
    };
    Some(path.split_at(end))
}

/// A column of fields.
fn column() -> Div {
    v_flex().w_full().min_w_0().gap_3()
}

#[cfg(test)]
mod tests {
    use super::split_path;

    #[test]
    fn paths_split_at_the_first_part() {
        assert_eq!(split_path(""), None);
        assert_eq!(split_path("[0].name"), Some(("[0]", ".name")));
        assert_eq!(split_path("[12]"), Some(("[12]", "")));
        assert_eq!(split_path(".a.b"), Some((".a", ".b")));
        assert_eq!(split_path(".a[1]"), Some((".a", "[1]")));
        assert_eq!(split_path("other"), None);
    }
}
