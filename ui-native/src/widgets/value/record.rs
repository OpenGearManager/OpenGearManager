// SPDX-License-Identifier: MIT
//! Structs: one line per field, those shown whose condition holds.

use std::collections::BTreeMap;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, Subscription, Window};
use ogm_plugin_api::schema::{Field, Kind, Widget};
use serde_json::{Map, Value};

use super::text::or_default;
use super::{Changed, EditorContext, ValueEditor, column, field_row};
use crate::ui::muted;

struct Part {
    field: Field,
    editor: Entity<ValueEditor>,
    _events: Subscription,
}

pub(super) struct Record {
    parts: Vec<Part>,
    /// The struct's, also those without an editor.
    fields: Vec<Field>,
}

impl Record {
    pub fn new(
        fields: &[Field],
        value: &Value,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Self {
        let shown = fields
            .iter()
            .filter(|f| f.hints.widget != Some(Widget::Hidden));
        let parts = shown.map(|field| {
            let parent = Some(cx.weak_entity());
            let value = value.get(&field.key);
            let editor =
                cx.new(|cx| ValueEditor::below(parent, field.clone(), value, context, window, cx));
            let events = cx.subscribe(&editor, |record, editor, _: &Changed, cx| {
                record.field_changed(&editor, cx);
            });
            Part {
                field: field.clone(),
                editor,
                _events: events,
            }
        });
        Self {
            parts: parts.collect(),
            fields: fields.to_vec(),
        }
    }

    pub fn editors(&self) -> impl Iterator<Item = &Entity<ValueEditor>> {
        self.parts.iter().map(|part| &part.editor)
    }

    pub fn key_of(&self, editor: &Entity<ValueEditor>) -> &str {
        let part = self.parts.iter().find(|part| part.editor == *editor);
        part.map_or("", |part| &part.field.key)
    }

    pub fn set_disabled(&self, disabled: bool, cx: &mut App) {
        for editor in self.editors() {
            editor.update(cx, |e, cx| e.set_disabled(disabled, cx));
        }
    }

    pub fn set_saved(&self, saved: Option<&Value>, cx: &mut App) {
        for part in &self.parts {
            // One without the field has its default.
            let saved = saved.map(|s| or_default(&part.field, s.get(&part.field.key)));
            part.editor
                .update(cx, |e, cx| e.set_saved(saved.as_ref(), cx));
        }
    }

    pub fn show(&mut self, value: &Value, window: &mut Window, cx: &mut App) {
        for part in &self.parts {
            let value = value.get(&part.field.key);
            part.editor
                .update(cx, |e, cx| e.set_value(value, window, cx));
        }
    }

    /// The editors of the fields whose condition holds.
    pub fn shown(&self, value: &Value) -> Vec<Entity<ValueEditor>> {
        self.shown_parts(value).map(|p| p.editor.clone()).collect()
    }

    pub fn shown_keys(&self, value: &Value) -> Vec<&str> {
        self.shown_parts(value)
            .map(|p| p.field.key.as_str())
            .collect()
    }

    fn shown_parts(&self, value: &Value) -> impl Iterator<Item = &Part> {
        self.parts.iter().filter(move |part| {
            let Some(cond) = &part.field.visible_if else {
                return true;
            };
            // Only what the condition asks for: values can be large pictures.
            let mut values = BTreeMap::new();
            for key in cond.keys() {
                let field = self.fields.iter().find(|f| f.key == key);
                let given = value.get(key).or(field.and_then(|f| f.default.as_ref()));
                if let Some(given) = given {
                    values.insert(key.to_owned(), given.clone());
                }
            }
            cond.eval(&values)
        })
    }

    pub fn render(&self, editor: &ValueEditor, cx: &mut Context<ValueEditor>) -> AnyElement {
        let shown = self.shown(&editor.value);
        if shown.is_empty() {
            return muted("Nothing to set here.", cx).into_any_element();
        }
        column()
            .children(shown.iter().map(|editor| {
                let nested = matches!(editor.read(cx).field.kind, Kind::Struct { .. });
                let row = field_row(editor, cx);
                // Its fields belong together, under its name.
                if nested {
                    let frame = column().p_4().rounded(cx.theme().radius).border_1();
                    let frame = frame.border_color(cx.theme().border);
                    frame.child(row).into_any_element()
                } else {
                    row.into_any_element()
                }
            }))
            .into_any_element()
    }
}

impl ValueEditor {
    fn field_changed(&mut self, part: &Entity<ValueEditor>, cx: &mut Context<Self>) {
        let super::Body::Record(record) = &self.body else {
            return;
        };
        let key = record.key_of(part).to_owned();
        let known: Vec<&str> = record.fields.iter().map(|f| f.key.as_str()).collect();
        let mut object = match self.value.take() {
            Value::Object(object) => object,
            _ => Map::new(),
        };
        // The daemon refuses a struct with others, and nobody could take them out here.
        object.retain(|key, _| known.contains(&key.as_str()));
        object.insert(key, part.read(cx).value.clone());
        self.value = Value::Object(object);
        self.refused = None;
        cx.emit(Changed);
        cx.notify();
    }
}
