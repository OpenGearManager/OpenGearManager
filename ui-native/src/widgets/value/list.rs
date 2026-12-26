// SPDX-License-Identifier: MIT
//! Lists. Numbers, colors and switches stand side by side; texts and choices one per line;
//! structs and other large items in cards that fold, or in tabs if they have a `name`
//! (profiles, pages). Each item keeps its editor when others come, move or go.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Role, SharedString, Subscription,
    TestSupportExt as _, Window, div, px,
};
use ogm_plugin_api::schema::{Field, Kind, Widget};
use serde_json::{Value, json};

use super::text::singular;
use super::{Body, Changed, EditorContext, ValueEditor, display, empty_value, focus_editor};
use crate::ui::muted;

/// Longer lists of cards start folded.
const OPEN_CARDS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// Side by side.
    Chips,
    /// One per line.
    Rows,
    Cards,
    /// One at a time.
    Tabs,
}

impl Style {
    fn of(item: &Kind) -> Self {
        match item {
            Kind::Bool | Kind::Int { .. } | Kind::Float { .. } | Kind::Color { .. } => Self::Chips,
            Kind::String { .. } | Kind::Enum { .. } | Kind::KeyBinding => Self::Rows,
            Kind::Struct { fields } if fields.iter().any(|f| f.key == "name") => Self::Tabs,
            _ => Self::Cards,
        }
    }
}

struct Item {
    /// Names its elements, so that they follow it to another place.
    key: usize,
    editor: Entity<ValueEditor>,
    open: bool,
    up: FocusHandle,
    down: FocusHandle,
    remove: FocusHandle,
    _events: Subscription,
}

pub(super) struct List {
    style: Style,
    items: Vec<Item>,
    next_key: usize,
    /// The tab.
    current: usize,
    add: FocusHandle,
}

#[derive(Debug, Clone, Copy)]
enum Change {
    Add,
    /// Items by [`Item::key`].
    Copy(usize),
    Remove(usize),
    /// Up is -1.
    Move(usize, isize),
}

impl List {
    pub fn new(
        field: &Rc<Field>,
        value: &Value,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Self {
        let mut list = Self {
            style: Style::of(item_kind(field).0),
            items: Vec::new(),
            next_key: 0,
            current: 0,
            add: cx.focus_handle(),
        };
        let values = values(value);
        for (i, value) in values.iter().enumerate() {
            let item = list.item(field, i, value, context, window, cx);
            list.items.push(item);
        }
        for item in &mut list.items {
            item.open = values.len() <= OPEN_CARDS;
        }
        list
    }

    fn item(
        &mut self,
        field: &Field,
        index: usize,
        value: &Value,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Item {
        let mut item = Field::new("item", item_label(field, index), item_kind(field).0.clone());
        if self.style == Style::Chips {
            item = item.widget(Widget::Spinbox);
        }
        let parent = Some(cx.weak_entity());
        let editor =
            cx.new(|cx| ValueEditor::below(parent, item, Some(value), context, window, cx));
        let events = cx.subscribe(&editor, |list, editor, _: &Changed, cx| {
            list.item_changed(&editor, cx);
        });
        self.next_key += 1;
        Item {
            key: self.next_key,
            editor,
            open: true,
            up: cx.focus_handle(),
            down: cx.focus_handle(),
            remove: cx.focus_handle(),
            _events: events,
        }
    }

    pub fn editors(&self) -> impl Iterator<Item = &Entity<ValueEditor>> {
        self.items.iter().map(|item| &item.editor)
    }

    pub fn set_disabled(&self, disabled: bool, cx: &mut App) {
        for editor in self.editors() {
            editor.update(cx, |e, cx| e.set_disabled(disabled, cx));
        }
    }

    /// A value from outside: it does not say which item is which, so they go by position.
    pub fn show(
        &mut self,
        editor: &ValueEditor,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) {
        let values = values(&editor.value);
        self.items.truncate(values.len());
        for (i, value) in values.iter().enumerate() {
            match self.items.get(i) {
                Some(item) => item.editor.update(cx, |e, cx| {
                    e.set_value(Some(value), window, cx);
                }),
                None => {
                    let item = self.item(&editor.field, i, value, &editor.context, window, cx);
                    item.editor
                        .update(cx, |e, cx| e.set_disabled(editor.disabled, cx));
                    self.items.push(item);
                }
            }
        }
        self.current = self.current.min(values.len().saturating_sub(1));
    }

    fn index(&self, key: usize) -> Option<usize> {
        self.items.iter().position(|item| item.key == key)
    }

    pub fn render(
        &self,
        editor: &ValueEditor,
        _: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> AnyElement {
        let buttons = Buttons::of(editor, self);
        let add = buttons.add(cx);
        match self.style {
            Style::Chips => h_flex()
                .flex_wrap()
                .items_start()
                .gap_2()
                .children(self.items.iter().map(|item| {
                    let narrow = matches!(item.editor.read(cx).field.kind, Kind::Bool);
                    let width = if narrow { px(40.) } else { px(170.) };
                    let remove = buttons.remove(item, cx);
                    group(item, cx)
                        .flex()
                        .items_start()
                        .gap_1()
                        .p_1()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .child(div().w(width).child(item.editor.clone()))
                        // In line with the field, also when there is a message below it.
                        .children(remove.map(|button| h_flex().h_8().child(button)))
                }))
                .children(add.map(|add| h_flex().h_10().child(add)))
                .into_any_element(),
            Style::Rows => v_flex()
                .w_full()
                .gap_2()
                .children(self.items.iter().enumerate().map(|(i, item)| {
                    let number = muted(format!("{}.", i + 1), cx).w_6().text_right();
                    group(item, cx)
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(h_flex().h_8().child(number))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .max_w(px(420.))
                                .child(item.editor.clone()),
                        )
                        .child(h_flex().h_8().children(buttons.item(i, item, cx)))
                }))
                .children(add)
                .into_any_element(),
            Style::Cards => v_flex()
                .w_full()
                .gap_2()
                .children(
                    (self.items.iter().enumerate())
                        .map(|(i, item)| self.card(item, buttons.item(i, item, cx), cx)),
                )
                .children(add)
                .into_any_element(),
            Style::Tabs => {
                let names = self.items.iter().map(|item| {
                    let item = item.editor.read(cx);
                    let name = item.value.get("name").and_then(Value::as_str);
                    let name = name.filter(|n| !n.trim().is_empty());
                    let label = name.map_or_else(|| item.label(), |n| n.to_owned().into());
                    Tab::new().label(label)
                });
                let tabs = (!self.items.is_empty()).then(|| {
                    TabBar::new("items")
                        .segmented()
                        .selected_index(self.current)
                        .children(names)
                        .on_click(cx.listener(|editor, i: &usize, _, cx| {
                            if let Body::List(list) = &mut editor.body {
                                list.current = *i;
                                cx.notify();
                            }
                        }))
                });
                let shown = self.items.get(self.current).map(|item| {
                    let title = item.editor.read(cx).label();
                    let head = h_flex()
                        .justify_between()
                        .child(muted(title, cx))
                        .child(h_flex().children(buttons.item(self.current, item, cx)));
                    boxed(item, cx).child(head).child(item.editor.clone())
                });
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(h_flex().flex_wrap().gap_2().children(tabs).children(add))
                    .children(shown)
                    .into_any_element()
            }
        }
    }

    fn card(
        &self,
        item: &Item,
        buttons: Vec<Button>,
        cx: &mut Context<ValueEditor>,
    ) -> impl IntoElement + use<> {
        let key = item.key;
        let editor = item.editor.read(cx);
        let title = editor.label();
        let folded = (!item.open).then(|| {
            // What is wrong must not hide in a folded card.
            let problems = match editor.problems().len() {
                0 => None,
                1 => Some("1 problem".to_owned()),
                n => Some(format!("{n} problems")),
            };
            let problems = problems.map(|text| {
                div()
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(text)
            });
            h_flex()
                .min_w_0()
                .gap_2()
                .child(muted(summary(editor), cx).truncate())
                .children(problems)
        });
        let (icon, verb) = if item.open {
            (IconName::ChevronDown, "fold")
        } else {
            (IconName::ChevronRight, "open")
        };
        let toggle = Button::new("fold")
            .ghost()
            .small()
            .icon(icon)
            .label(title.clone())
            .aria_expanded(item.open)
            .accessibility_label(SharedString::from(format!("{title}: {verb}")))
            .on_click(cx.listener(move |editor, _, _, cx| {
                if let Body::List(list) = &mut editor.body
                    && let Some(i) = list.index(key)
                {
                    list.items[i].open ^= true;
                    cx.notify();
                }
            }));
        let head = h_flex()
            .w_full()
            .gap_2()
            .child(div().flex_shrink_0().child(toggle))
            .child(div().flex_1().min_w_0().children(folded))
            .child(h_flex().flex_shrink_0().children(buttons));
        boxed(item, cx).p_2().child(head).when(item.open, |card| {
            card.child(div().px_2().pb_2().child(item.editor.clone()))
        })
    }
}

/// An item as one thing, with its name.
fn group(item: &Item, cx: &App) -> impl IntoElement + ParentElement + Styled + use<> {
    div()
        .id(("item", item.key))
        .test_support()
        .role(Role::Group)
        .aria_label(item.editor.read(cx).label())
}

fn boxed(item: &Item, cx: &App) -> impl IntoElement + ParentElement + Styled + use<> {
    group(item, cx)
        .flex()
        .flex_col()
        .w_full()
        .gap_2()
        .p_4()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
}

/// The first values that say what an item does: "Press keys · ctrl+t".
fn summary(item: &ValueEditor) -> String {
    let Body::Record(record) = &item.body else {
        return display(&item.field.kind, &item.value);
    };
    let Kind::Struct { fields } = &item.field.kind else {
        return String::new();
    };
    let telling = |f: &&Field| {
        matches!(
            f.kind,
            Kind::Enum { .. } | Kind::String { .. } | Kind::Int { .. } | Kind::Float { .. }
        )
    };
    let shown = record.shown_keys(&item.value);
    let texts = fields.iter().filter(telling).filter_map(|f| {
        let value = item.value.get(&f.key)?;
        let same = f.default.as_ref() == Some(value) && !matches!(f.kind, Kind::Enum { .. });
        let text = display(&f.kind, value);
        (shown.contains(&f.key.as_str()) && !same && !text.is_empty()).then_some(text)
    });
    texts.take(3).collect::<Vec<_>>().join(" · ")
}

/// The buttons of a list and of its items, as far as they are allowed now.
struct Buttons {
    name: String,
    disabled: bool,
    len: usize,
    min: usize,
    max: usize,
    add: FocusHandle,
    /// Items in tabs go left and right.
    tabs: bool,
    /// Copying adds what "Add" adds, for simple items.
    copies: bool,
}

impl Buttons {
    fn of(editor: &ValueEditor, list: &List) -> Self {
        let (_, min, max) = item_kind(&editor.field);
        Self {
            name: singular(editor.field.label.as_str()),
            disabled: editor.disabled,
            len: list.items.len(),
            min,
            max,
            add: list.add.clone(),
            tabs: list.style == Style::Tabs,
            copies: matches!(list.style, Style::Tabs | Style::Cards),
        }
    }

    fn is_fixed(&self) -> bool {
        self.min == self.max
    }

    fn add(&self, cx: &mut Context<ValueEditor>) -> Option<Div> {
        if self.is_fixed() {
            return None;
        }
        let full = self.len >= self.max;
        let button = Button::new("add")
            .outline()
            .small()
            .icon(IconName::Plus)
            .label("Add")
            .track_focus(&self.add)
            .disabled(self.disabled || full)
            .accessibility_label(SharedString::from(format!("Add: {}", self.name)))
            .on_click(cx.listener(|editor, _, window, cx| {
                editor.change_list(Change::Add, window, cx);
            }));
        let why = full.then(|| muted(format!("At most {}", self.max), cx).text_xs());
        Some(h_flex().gap_2().child(button).children(why))
    }

    fn button(
        &self,
        id: &'static str,
        icon: IconName,
        item: &Item,
        verb: &str,
        change: Change,
        cx: &mut Context<ValueEditor>,
    ) -> Button {
        let label = item.editor.read(cx).label();
        let mut tooltip = verb.to_owned();
        tooltip[..1].make_ascii_uppercase();
        Button::new(id)
            .ghost()
            .small()
            .icon(icon)
            .tooltip(tooltip)
            .accessibility_label(SharedString::from(format!("{label}: {verb}")))
            .on_click(cx.listener(move |editor, _, window, cx| {
                editor.change_list(change, window, cx);
            }))
    }

    fn remove(&self, item: &Item, cx: &mut Context<ValueEditor>) -> Option<Button> {
        let change = Change::Remove(item.key);
        let icon = if self.copies {
            IconName::Trash
        } else {
            IconName::Close
        };
        (!self.is_fixed()).then(|| {
            self.button("remove", icon, item, "remove", change, cx)
                .track_focus(&item.remove)
                .disabled(self.disabled || self.len <= self.min)
        })
    }

    fn item(&self, index: usize, item: &Item, cx: &mut Context<ValueEditor>) -> Vec<Button> {
        let key = item.key;
        let mut buttons = Vec::new();
        if self.len > 1 {
            let (up, down) = if self.tabs {
                (IconName::ArrowLeft, IconName::ArrowRight)
            } else {
                (IconName::ArrowUp, IconName::ArrowDown)
            };
            let (before, after) = if self.tabs {
                ("move left", "move right")
            } else {
                ("move up", "move down")
            };
            buttons.push(
                self.button("up", up, item, before, Change::Move(key, -1), cx)
                    .track_focus(&item.up)
                    .disabled(self.disabled || index == 0),
            );
            buttons.push(
                self.button("down", down, item, after, Change::Move(key, 1), cx)
                    .track_focus(&item.down)
                    .disabled(self.disabled || index + 1 == self.len),
            );
        }
        if self.copies && !self.is_fixed() {
            buttons.push(
                self.button("copy", IconName::Copy, item, "copy", Change::Copy(key), cx)
                    .disabled(self.disabled || self.len >= self.max),
            );
        }
        buttons.extend(self.remove(item, cx));
        buttons
    }
}

impl ValueEditor {
    fn item_changed(&mut self, item: &Entity<ValueEditor>, cx: &mut Context<Self>) {
        let Body::List(list) = &self.body else {
            return;
        };
        let index = list.editors().position(|e| e == item);
        let items = self.value.as_array_mut();
        if let Some(value) = index.and_then(|i| items?.get_mut(i)) {
            *value = item.read(cx).value.clone();
            self.refused = None;
            cx.emit(Changed);
            cx.notify();
        }
    }

    fn change_list(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let (_, min, max) = item_kind(&self.field);
        let field = self.field.clone();
        let context = self.context.clone();
        let mut values = values(&self.value).to_vec();
        let Body::List(list) = &mut self.body else {
            return;
        };
        match change {
            Change::Add | Change::Copy(_) => {
                if values.len() >= max {
                    return;
                }
                let (at, value) = match change {
                    Change::Copy(key) => match list.index(key) {
                        Some(i) => (i + 1, values[i].clone()),
                        None => return,
                    },
                    _ => (values.len(), new_item(&field, list.style, &values)),
                };
                let value = with_new_name(&field, value, &values);
                let item = list.item(&field, at, &value, &context, window, cx);
                let editor = item.editor.clone();
                values.insert(at, value);
                list.items.insert(at, item);
                list.current = at;
                // To type at once; the control is drawn by then.
                window.defer(cx, move |window, cx| {
                    focus_editor(&editor, window, cx);
                });
            }
            Change::Remove(key) => {
                let Some(i) = list.index(key).filter(|_| values.len() > min) else {
                    return;
                };
                values.remove(i);
                list.items.remove(i);
                if list.current >= i {
                    list.current = list.current.saturating_sub(1);
                }
                // The button pressed is gone; the keyboard goes on from the next one.
                let next = list.items.get(i.min(list.items.len().saturating_sub(1)));
                let next = next.filter(|_| values.len() > min && list.style != Style::Tabs);
                next.map_or(&list.add, |item| &item.remove)
                    .focus(window, cx);
            }
            Change::Move(key, by) => {
                let Some(from) = list.index(key) else {
                    return;
                };
                let to = from.checked_add_signed(by).filter(|to| *to < values.len());
                let Some(to) = to else {
                    return;
                };
                values.swap(from, to);
                list.items.swap(from, to);
                list.current = to;
                // At the end the button pressed is disabled: the other one is of use.
                let item = &list.items[to];
                if to == 0 {
                    item.down.focus(window, cx);
                } else if to + 1 == values.len() {
                    item.up.focus(window, cx);
                }
            }
        }
        for (i, item) in list.items.iter().enumerate() {
            let label = item_label(&field, i);
            item.editor.update(cx, |item, cx| {
                if item.field.label.as_str() != label {
                    Rc::make_mut(&mut item.field).label = label.into();
                    cx.notify();
                }
            });
        }
        self.value = Value::Array(values);
        self.refused = None;
        cx.emit(Changed);
        cx.notify();
    }
}

fn item_kind(field: &Field) -> (&Kind, usize, usize) {
    match &field.kind {
        Kind::List {
            item,
            min_len,
            max_len,
        } => (item, *min_len, *max_len),
        _ => unreachable!("made for lists"),
    }
}

fn item_label(field: &Field, index: usize) -> String {
    format!("{} {}", singular(field.label.as_str()), index + 1)
}

fn values(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// A simple item begins like the last one, as it is often near to it; a large one empty, as
/// "copy" is there too.
fn new_item(field: &Field, style: Style, values: &[Value]) -> Value {
    match (style, values.last()) {
        (Style::Chips, Some(last)) => last.clone(),
        _ => empty_value(item_kind(field).0),
    }
}

/// Gives an item with a `name` one that is not taken: "Page 3".
fn with_new_name(field: &Field, mut value: Value, values: &[Value]) -> Value {
    if Style::of(item_kind(field).0) == Style::Tabs
        && let Some(item) = value.as_object_mut()
    {
        let taken = |name: &str| values.iter().any(|v| v["name"] == *name);
        let mut names = (values.len()..).map(|i| item_label(field, i));
        let name = names.find(|name| !taken(name)).expect("endless");
        item.insert("name".into(), json!(name));
    }
    value
}
