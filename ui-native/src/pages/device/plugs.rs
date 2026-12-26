// SPDX-License-Identifier: MIT
//! The controls for settings that are a curve, or have a value per key.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, Context, Entity, Image, Rgba, SharedString, Subscription, TestSupportExt as _,
    WeakEntity, Window, div,
};
use ogm_plugin_api::schema::{Field, Kind, LayoutKey};
use serde_json::{Map, Value};

use crate::ui::muted;
use crate::widgets::curve::{Curve, CurveEvent};
use crate::widgets::keys::{KeyFace, Keys, KeysEvent, KeysState, Selection};
use crate::widgets::value::{
    Changed, EditorContext, Plug, Slot, ValueEditor, display, image_of_data_url, same,
};

pub fn plug() -> Plug {
    Rc::new(|slot: &Slot, window: &mut Window, cx: &mut App| {
        let view: AnyView = match &slot.field.kind {
            Kind::Curve { .. } => curve(slot, cx)?.into(),
            Kind::Layout { layout, item } => key_values(layout, item, slot, window, cx)?.into(),
            _ => return None,
        };
        Some(view)
    })
}

struct CurveValue {
    curve: Entity<Curve>,
    _subscriptions: [Subscription; 2],
}

fn curve(slot: &Slot, cx: &mut App) -> Option<Entity<CurveValue>> {
    let editor = slot.editor.upgrade()?;
    let mut curve = Curve::of_kind(slot.field.label.to_string(), &slot.field.kind)?;
    let curve = cx.new(|cx| {
        curve.set_value(&slot.value, cx);
        curve
    });
    Some(cx.new(|cx: &mut Context<CurveValue>| {
        let weak = editor.downgrade();
        let to_editor = cx.subscribe(&curve, move |_, curve, event, cx| {
            if matches!(event, CurveEvent::Select(_) | CurveEvent::Release) {
                return;
            }
            let value = curve.read(cx).value();
            _ = weak.update(cx, |editor, cx| editor.edit(value, cx));
        });
        let from_editor = cx.observe(&editor, |this: &mut CurveValue, editor, cx| {
            let (value, disabled) = (
                editor.read(cx).value().clone(),
                editor.read(cx).is_disabled(),
            );
            this.curve.update(cx, |curve, cx| {
                curve.set_value(&value, cx);
                curve.set_disabled(disabled, cx);
            });
        });
        CurveValue {
            curve,
            _subscriptions: [to_editor, from_editor],
        }
    }))
}

impl Render for CurveValue {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.curve.clone()
    }
}

/// A value for each key of the device, as its color: the user selects keys, and then changes
/// the value of all of them.
struct KeyValues {
    label: SharedString,
    item: Kind,
    editor: WeakEntity<ValueEditor>,
    /// Only the keys that have one.
    values: Map<String, Value>,
    keys: Entity<KeysState>,
    /// For the selected keys; shows the value of the first.
    value: Entity<ValueEditor>,
    disabled: bool,
    pictures: HashMap<String, Option<Arc<Image>>>,
    _subscriptions: [Subscription; 4],
}

fn key_values(
    layout: &str,
    item: &Kind,
    slot: &Slot,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<KeyValues>> {
    // Without its layout the value can only be edited as text.
    let layout = slot.layouts.iter().find(|l| l.id == *layout)?.clone();
    let editor = slot.editor.upgrade()?;
    let keys = cx.new(|cx| KeysState::new(layout, Selection::Many, cx));
    let name = match item {
        Kind::Color { .. } => "Color",
        Kind::KeyBinding => "Action",
        _ => "Value",
    };
    let field = Field::new(format!("{}-selected", slot.field.key), name, item.clone());
    let context = EditorContext {
        layouts: slot.layouts.clone(),
        plug: None,
    };
    let value = cx.new(|cx| ValueEditor::new(field, None, &context, window, cx));
    Some(cx.new(|cx: &mut Context<KeyValues>| {
        let mut this = KeyValues {
            label: slot.field.label.to_string().into(),
            item: item.clone(),
            editor: editor.downgrade(),
            values: Map::new(),
            _subscriptions: [
                cx.observe_in(
                    &editor,
                    window,
                    |this: &mut KeyValues, editor, window, cx| {
                        let editor = editor.read(cx);
                        let (value, disabled) = (editor.value().clone(), editor.is_disabled());
                        this.disabled = disabled;
                        this.value.update(cx, |v, cx| v.set_disabled(disabled, cx));
                        this.show(&value, window, cx);
                    },
                ),
                cx.observe(&keys, |_, _, cx| cx.notify()),
                cx.subscribe_in(&keys, window, |this, _, event: &KeysEvent, window, cx| {
                    if matches!(event, KeysEvent::Select) {
                        this.show_selected(window, cx);
                    }
                }),
                cx.subscribe(&value, |this, _, _: &Changed, cx| this.give(cx)),
            ],
            keys,
            value,
            disabled: false,
            pictures: HashMap::new(),
        };
        this.set_values(&slot.value);
        this
    }))
}

impl KeyValues {
    fn set_values(&mut self, value: &Value) {
        self.values = value.as_object().cloned().unwrap_or_default();
        for value in self.values.values() {
            if let Some(url) = part(value, "image").filter(|url| !self.pictures.contains_key(*url))
            {
                self.pictures.insert(url.into(), image_of_data_url(url));
            }
        }
    }

    /// A value from outside: another program, or undo.
    fn show(&mut self, value: &Value, window: &mut Window, cx: &mut Context<Self>) {
        if value.as_object() != Some(&self.values) {
            self.set_values(value);
            self.show_selected(window, cx);
        }
        cx.notify();
    }

    fn show_selected(&self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.keys.read(cx).selected().first();
        let value = first.and_then(|key| self.values.get(key)).cloned();
        if value.is_some() {
            (self.value).update(cx, |v, cx| v.set_value(value.as_ref(), window, cx));
        }
    }

    /// The value shown, to all selected keys. One that is wrong is not: what is wrong is
    /// shown at the value itself.
    fn give(&mut self, cx: &mut Context<Self>) {
        let value = self.value.read(cx);
        if !value.problems().is_empty() {
            return;
        }
        let value = value.value().clone();
        for key in self.keys.read(cx).selected() {
            self.values.insert(key.clone(), value.clone());
        }
        self.report(cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        for key in self.keys.read(cx).selected() {
            self.values.remove(key);
        }
        self.report(cx);
    }

    fn report(&mut self, cx: &mut Context<Self>) {
        let value = Value::Object(self.values.clone());
        self.set_values(&value);
        _ = (self.editor).update(cx, |editor, cx| editor.edit(value, cx));
        cx.notify();
    }

    fn face(&self, key: &LayoutKey) -> KeyFace {
        let name = (key.label.as_ref()).map_or_else(|| key.id.clone(), |l| l.to_string());
        let Some(value) = self.values.get(&key.id) else {
            let text = format!("{name}: not set");
            return KeyFace::new().tooltip(text.clone()).name(text);
        };
        let text = display(&self.item, value);
        let color = match &self.item {
            Kind::Color { .. } => value.as_str(),
            _ => part(value, "color"),
        };
        let title = match &self.item {
            Kind::Color { .. } => None,
            Kind::KeyBinding => (text != "No action").then(|| text.clone()),
            Kind::Struct { .. } => part(value, "label").map(str::to_owned),
            _ => Some(text.clone()),
        };
        let picture = part(value, "image").and_then(|url| self.pictures.get(url)?.clone());
        let color = color.and_then(|c| Rgba::try_from(c).ok());
        let mut face = KeyFace::new();
        if let Some(color) = color {
            face = face.fill(color);
        }
        if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
            face = face.title(title);
        }
        if let Some(picture) = picture {
            face = face.image(picture);
        }
        let text = match &self.item {
            Kind::Struct { .. } => name,
            _ => format!("{name}: {text}"),
        };
        face.tooltip(text.clone()).name(text)
    }
}

/// A field of the value for one key, by which it is drawn on the key.
fn part<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

impl Render for KeyValues {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.keys.read(cx);
        let selected = state.selected().to_vec();
        let total = state.layout().keys.len();
        let shown = self.value.read(cx).value().clone();
        let give_all = selected.iter().any(|key| {
            let value = self.values.get(key);
            value.is_none_or(|v| !same(&self.item, v, &shown))
        });
        let any_set = selected.iter().any(|key| self.values.contains_key(key));
        let faces: HashMap<String, KeyFace> = (state.layout().keys.iter())
            .map(|key| (key.id.clone(), self.face(key)))
            .collect();
        let board = Keys::new(&self.keys, self.label.clone())
            .face(move |key, _| faces.get(&key.id).cloned().unwrap_or_default());

        let n = selected.len();
        let count: SharedString = match n {
            0 => format!("{} of {total} keys are set", self.values.len()).into(),
            1 if !any_set => "1 key selected, not set".into(),
            1 => "1 key selected".into(),
            n if !any_set => format!("{n} keys selected, none is set").into(),
            n => format!("{n} keys selected").into(),
        };
        let small = |id: &'static str, label: &str| {
            Button::new(id).small().outline().label(label.to_owned())
        };
        let selection = h_flex()
            .flex_wrap()
            .gap_2()
            .child(
                div()
                    .id("keys-count")
                    .test_support()
                    .aria_label(count.clone())
                    .child(muted(count, cx)),
            )
            .child(
                small("keys-all", "Select all")
                    .disabled(n == total)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.keys.update(cx, KeysState::select_all);
                    })),
            )
            .child(
                small("keys-none", "Select none")
                    .disabled(n == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.keys.update(cx, KeysState::select_none);
                    })),
            );
        let panel = v_flex()
            .p_3()
            .gap_2()
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted.opacity(0.5));
        let panel = if n == 0 {
            panel.child(muted(
                "Click a key to change it. Hold Ctrl for more keys, Shift for a block, or \
                 press Ctrl+A for all.",
                cx,
            ))
        } else {
            panel.child(self.value.clone()).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        small("keys-give", "Use for all selected")
                            .disabled(self.disabled || !give_all)
                            .on_click(cx.listener(|this, _, _, cx| this.give(cx))),
                    )
                    .child(
                        small("keys-clear", "Clear selected")
                            .disabled(self.disabled || !any_set)
                            .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                    ),
            )
        };
        v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(board)
            .child(selection)
            .child(panel)
    }
}
