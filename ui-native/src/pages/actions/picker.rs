// SPDX-License-Identifier: MIT
//! Settings of the built-in actions that name something of a device by its id: the device, a
//! page, a setting, an action, a value. The daemon has them as text (the choices change while
//! it runs), so a list of what is there now replaces the text field.

use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{AnyView, App, Context, Entity, WeakEntity, Window, div, px};
use ogm_plugin_api::DeviceId;
use ogm_plugin_api::schema::{Field, Kind};
use ogm_protocol::actions::ActionsDocument;
use ogm_protocol::api::DeviceSummary;
use serde_json::{Value, json};

use super::choice::{Choice, Chosen, Entry};
use crate::actions::Descriptors;
use crate::state::AppState;
use crate::widgets::value::{Plug, Slot, ValueEditor};

const PAGE: &str = "actions/page";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    /// Of an action that goes to a page: empty is the device of the key.
    PageDevice,
    Device,
    Page,
    Setting,
    Action,
    /// "`device` `value`".
    Reading,
}

impl What {
    /// What the field `key` of an action (`page` if it goes to a page) names.
    fn of(key: &str, page: bool) -> Option<Self> {
        Some(match key {
            "device" if page => Self::PageDevice,
            "device" => Self::Device,
            "target" => Self::Page,
            "path" => Self::Setting,
            "action" => Self::Action,
            "reading" => Self::Reading,
            _ => return None,
        })
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::PageDevice | Self::Device => "Choose a device…",
            Self::Page => "Choose a page…",
            Self::Setting => "Choose a setting…",
            Self::Action => "Choose an action…",
            Self::Reading => "Choose a value…",
        }
    }
}

/// What there is to choose from.
struct Known<'a> {
    devices: &'a [DeviceSummary],
    descriptors: &'a Descriptors,
    doc: &'a ActionsDocument,
}

impl Known<'_> {
    fn device_entries(&self, mut can: impl FnMut(&DeviceId) -> bool) -> Vec<Entry> {
        let devices = self.devices.iter().filter(|d| can(&d.info.id));
        devices
            .map(|d| Entry::new(d.info.id.as_str(), d.info.name.clone()))
            .collect()
    }

    fn entries(&self, what: What, device: &str) -> Vec<Entry> {
        let device = DeviceId::from_raw(device);
        let descriptor = self.descriptors.get(&device);
        match what {
            What::PageDevice => {
                let own = Entry::new("", "The device the key is on");
                let has_pages = |id: &DeviceId| self.doc.pages.contains_key(id);
                [vec![own], self.device_entries(has_pages)].concat()
            }
            What::Device => self.device_entries(|id| self.descriptors.contains_key(id)),
            What::Page => {
                let mut entries = vec![
                    Entry::new("next", "Next page"),
                    Entry::new("previous", "Previous page"),
                ];
                // Without a device, it is the one of the key: any may be meant.
                let of = |id: &DeviceId| device.as_str().is_empty() || *id == device;
                let pages = self.doc.pages.iter().filter(|(id, _)| of(id));
                for page in pages.flat_map(|(_, pages)| &pages.pages) {
                    if !entries.iter().any(|e| e.value == *page) {
                        entries.push(Entry::new(page, format!("Page “{page}”")));
                    }
                }
                entries
            }
            What::Setting => {
                let settings = descriptor.iter().flat_map(|d| d.settings());
                settings
                    .filter(|(_, s)| !matches!(s.kind, Kind::WebComponent { .. }))
                    .map(|(path, s)| {
                        let group = path.split('.').next().unwrap_or_default();
                        let groups = descriptor.iter().flat_map(|d| &d.groups);
                        let group = groups.into_iter().find(|g| g.key == group);
                        let group = group.map(|g| format!("{}: ", g.label));
                        let label = format!("{}{}", group.unwrap_or_default(), s.label);
                        Entry::new(path, label)
                    })
                    .collect()
            }
            What::Action => {
                let actions = descriptor.iter().flat_map(|d| &d.actions);
                actions
                    .map(|a| Entry::new(a.key.clone(), a.label.to_string()))
                    .collect()
            }
            What::Reading => {
                let mut entries = Vec::new();
                for d in self.devices {
                    let descriptor = self.descriptors.get(&d.info.id);
                    for field in descriptor.iter().flat_map(|d| &d.state) {
                        entries.push(Entry::new(
                            format!("{} {}", d.info.id, field.key),
                            format!("{}: {}", d.info.name, field.label),
                        ));
                    }
                }
                entries
            }
        }
    }
}

struct Picker {
    what: What,
    state: AppState,
    editor: WeakEntity<ValueEditor>,
    parent: WeakEntity<ValueEditor>,
    choice: Entity<Choice>,
}

impl Picker {
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(parent)) = (self.editor.upgrade(), self.parent.upgrade()) else {
            return;
        };
        let (editor, parent) = (editor.read(cx), parent.read(cx).value());
        let current = editor.value().as_str().unwrap_or_default().to_owned();
        let disabled = editor.is_disabled();
        let device = parent.get("device").and_then(Value::as_str);
        let actions = self.state.actions.read(cx);
        let known = Known {
            devices: self.state.store.read(cx).devices(),
            descriptors: actions.descriptors(),
            doc: actions.draft(),
        };
        let device = device.unwrap_or_default();
        // A step has the fields of all kinds of steps; its `type` says which count.
        let what = match parent.get("type").and_then(Value::as_str) {
            Some("page") if self.what == What::Device => What::PageDevice,
            _ => self.what,
        };
        let mut entries = known.entries(what, device);
        if !current.is_empty() && !entries.iter().any(|e| e.value == current) {
            let label = format!("{current} (not there now)");
            entries.insert(0, Entry::new(current.clone(), label));
        }
        let needs_device = matches!(self.what, What::Setting | What::Action) && device.is_empty();
        let placeholder = if needs_device {
            "Choose the device first"
        } else {
            self.what.placeholder()
        };
        self.choice.update(cx, |choice, cx| {
            choice.set_placeholder(placeholder);
            choice.set_disabled(disabled, cx);
            choice.set(entries, &current, window, cx);
        });
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(window, cx);
        div().w_full().max_w(px(280.)).child(self.choice.clone())
    }
}

/// The settings of a type for [`plug`]: descriptions that say how to write an id are left out.
pub(super) fn without_ids(kind: &mut Kind) {
    match kind {
        Kind::Struct { fields } => {
            for field in fields {
                let named = is_text(field) && What::of(&field.key, false).is_some();
                if named {
                    field.description = None;
                }
                without_ids(&mut field.kind);
            }
        }
        Kind::List { item, .. } => without_ids(item),
        _ => {}
    }
}

fn is_text(field: &Field) -> bool {
    matches!(field.kind, Kind::String { .. }) && field.hints.suggestions.is_empty()
}

/// Lists for the fields of the built-in action `action`. Not for other providers: their fields
/// with the same names mean something else.
pub(super) fn plug(state: &AppState, action: &str) -> Plug {
    let state = state.clone();
    let page = action == PAGE;
    Rc::new(move |slot: &Slot, window: &mut Window, cx: &mut App| {
        let parent = slot.parent.clone()?;
        if !is_text(&slot.field) {
            return None;
        }
        let what = What::of(&slot.field.key, page)?;
        let label = slot.field.label.to_string();
        let picker = cx.new(|cx| {
            let choice = cx.new(|cx| Choice::new(label, Vec::new(), "", window, cx));
            cx.subscribe(&choice, |this: &mut Picker, _, Chosen(value), cx| {
                let _ = this.editor.update(cx, |e, cx| e.edit(json!(value), cx));
            })
            .detach();
            cx.observe(&state.actions, |_, _, cx| cx.notify()).detach();
            // The editors are not made yet.
            cx.defer_in(window, |this: &mut Picker, _, cx| {
                let editors = [this.editor.upgrade(), this.parent.upgrade()];
                for editor in editors.into_iter().flatten() {
                    cx.observe(&editor, |_, _, cx| cx.notify()).detach();
                }
                cx.notify();
            });
            Picker {
                what,
                state: state.clone(),
                editor: slot.editor.clone(),
                parent,
                choice,
            }
        });
        Some(AnyView::from(picker))
    })
}
