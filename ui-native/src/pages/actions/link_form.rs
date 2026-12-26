// SPDX-License-Identifier: MIT
//! Makes or changes one link: which part of which control does what for a port, on which page.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, Role, SharedString,
    TestSupportExt as _, Window, div, px,
};
use ogm_plugin_api::DeviceId;
use ogm_plugin_api::schema::{Field, Kind, Unit, Widget};
use ogm_protocol::actions::{Control, Delivery, Link, PartKind, Port, PortKind, gestures};
use serde_json::json;

use super::choice::{Choice, Chosen, Entry};
use crate::actions::edit::{compatible_parts, pages_of};
use crate::actions::names::{delivery_label, gesture_label, part_caps, part_label, port_takes};
use crate::pages::plugins::parts::choice;
use crate::state::AppState;
use crate::ui::muted;
use crate::widgets::value::{Changed, EditorContext, ValueEditor};

pub(super) enum LinkFormEvent {
    /// The user is done.
    Save(Link),
    Cancel,
}

pub(super) struct LinkForm {
    state: AppState,
    port: Port,
    /// The link that is changed; `None`: a new one.
    pub original: Option<Link>,
    pub link: Link,
    device: Entity<Choice>,
    control: Entity<Choice>,
    hold: Entity<ValueEditor>,
    double: Entity<ValueEditor>,
    /// Has the focus after a click anywhere in the form, for Escape.
    focus: FocusHandle,
}

impl EventEmitter<LinkFormEvent> for LinkForm {}

/// The longest and shortest time for a hold or between two presses.
pub(super) fn milliseconds(key: &str, label: &str) -> Field {
    let mut field = Field::new(key, label, Kind::int_with(10, 10_000, 10, Some(Unit::Ms)));
    field.hints.widget = Some(Widget::Spinbox);
    field
}

/// `None` while it is no number.
pub(super) fn milliseconds_of(editor: &Entity<ValueEditor>, cx: &App) -> Option<u32> {
    u32::try_from(editor.read(cx).value().as_u64()?).ok()
}

impl LinkForm {
    pub fn new(
        state: &AppState,
        port: Port,
        original: Option<Link>,
        link: Link,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let device = cx.new(|cx| Choice::new("Device", Vec::new(), "", window, cx));
        let control = cx.new(|cx| Choice::new("Control", Vec::new(), "", window, cx));
        cx.subscribe(&device, |this, _, Chosen(device), cx| {
            this.link.device = DeviceId::from_raw(device.as_str());
            this.link.page = None;
            this.link.control.clear();
            this.fit(cx);
        })
        .detach();
        cx.subscribe(&control, |this, _, Chosen(control), cx| {
            this.link.control.clone_from(control);
            this.fit(cx);
        })
        .detach();
        let timings = state.actions.read(cx).draft().gestures;
        let none = EditorContext::default();
        let mut time = |key: &str, label: &str, own: Option<u32>, all: u32| {
            let value = json!(own.unwrap_or(all));
            cx.new(|cx| ValueEditor::new(milliseconds(key, label), Some(&value), &none, window, cx))
        };
        let hold = time("hold-ms", "Hold for", link.hold_ms, timings.hold_ms);
        let double = time("double-ms", "Within", link.double_ms, timings.double_ms);
        cx.subscribe(&hold, move |this, editor, _: &Changed, cx| {
            this.link.hold_ms = milliseconds_of(&editor, cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&double, move |this, editor, _: &Changed, cx| {
            this.link.double_ms = milliseconds_of(&editor, cx);
            cx.notify();
        })
        .detach();
        cx.observe(&state.actions, |_, _, cx| cx.notify()).detach();
        // To go on with the keyboard.
        control.update(cx, |control, cx| control.focus(window, cx));
        let mut this = Self {
            state: state.clone(),
            port,
            original,
            link,
            device,
            control,
            hold,
            double,
            focus: cx.focus_handle(),
        };
        if this.original.is_none() {
            this.fit(cx);
        }
        this
    }

    fn controls<'a>(&self, device: &DeviceId, cx: &'a App) -> &'a [Control] {
        let store = self.state.actions.read(cx);
        store
            .descriptors()
            .get(device)
            .map_or(&[], |d| d.controls.as_slice())
    }

    /// The parts of the control chosen that go with the port.
    fn parts(&self, cx: &App) -> Vec<PartKind> {
        let controls = self.controls(&self.link.device, cx);
        let control = controls.iter().find(|c| c.id == self.link.control);
        control.map_or_else(Vec::new, |c| compatible_parts(&self.port, c))
    }

    /// Keeps what is chosen together: a control the port fits on, a part it has, a gesture of
    /// that part.
    fn fit(&mut self, cx: &mut Context<Self>) {
        if self.parts(cx).is_empty() {
            let controls = self.controls(&self.link.device, cx).iter();
            let mut fitting = controls.filter(|c| !compatible_parts(&self.port, c).is_empty());
            self.link.control = fitting.next().map(|c| c.id.clone()).unwrap_or_default();
        }
        let parts = self.parts(cx);
        if !parts.contains(&self.link.part) {
            self.set_part(parts.first().copied().unwrap_or(self.link.part));
        }
        self.set_part(self.link.part);
        cx.notify();
    }

    fn set_part(&mut self, part: PartKind) {
        self.link.part = part;
        let known = part.gestures();
        let gesture = self.link.gesture.as_deref();
        if !gesture.is_some_and(|g| known.contains(&g)) {
            // What the port is made for, as auto-link does.
            let wanted = known.iter().find(|g| self.port.has_attr(g));
            let first = part.default_gesture().or(known.last().copied());
            self.link.gesture = wanted.copied().or(first).map(str::to_owned);
        }
        self.fit_gesture();
    }

    fn fit_gesture(&mut self) {
        let gesture = self.link.gesture.as_deref();
        if gesture != Some(gestures::HOLD) {
            self.link.hold_ms = None;
        }
        if gesture != Some(gestures::DOUBLE) {
            self.link.double_ms = None;
        }
    }

    /// After a choice with the mouse the focus is nowhere, and Escape would do nothing.
    fn take_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.last_input_was_keyboard() {
            self.focus.focus(window, cx);
        }
    }

    /// Something is chosen for everything, and the times are right.
    fn is_complete(&self, cx: &App) -> bool {
        let right = |editor: &Entity<ValueEditor>| editor.read(cx).problems().is_empty();
        let times = match self.link.gesture.as_deref() {
            Some(gestures::HOLD) => right(&self.hold),
            Some(gestures::DOUBLE) => right(&self.double),
            _ => true,
        };
        times && self.parts(cx).contains(&self.link.part)
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if !self.is_complete(cx) {
            return;
        }
        let mut link = self.link.clone();
        // The usual ones are not written down, as auto-link does not either.
        let timings = self.state.actions.read(cx).draft().gestures;
        link.hold_ms = link.hold_ms.filter(|ms| *ms != timings.hold_ms);
        link.double_ms = link.double_ms.filter(|ms| *ms != timings.double_ms);
        cx.emit(LinkFormEvent::Save(link));
    }

    /// Whose screen or light this link takes over.
    fn takes_from(&self, cx: &App) -> Option<String> {
        let store = self.state.actions.read(cx);
        let gone = store.draft().displaced(std::slice::from_ref(&self.link));
        let gone = gone
            .into_iter()
            .filter(|l| Some(l) != self.original.as_ref());
        let names = store.names(cx);
        let mut owners: Vec<String> = gone.map(|l| names.instance(&l.instance)).collect();
        owners.dedup();
        (!owners.is_empty()).then(|| {
            let part = part_label(self.link.part).to_lowercase();
            format!(
                "Takes this {part} from {}: only one action can use it on a page.",
                owners.join(" and ")
            )
        })
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.state.actions.read(cx);
        let names = store.names(cx);
        let mut devices: Vec<Entry> = (names.devices.iter())
            .filter(|d| {
                (store.descriptors().get(&d.info.id)).is_some_and(|d| !d.controls.is_empty())
            })
            .map(|d| Entry::new(d.info.id.as_str(), d.info.name.clone()))
            .collect();
        let device = self.link.device.as_str().to_owned();
        if !devices.iter().any(|d| d.value == device) {
            devices.push(Entry::new(&device, format!("{device} (not there now)")));
        }
        let mut controls: Vec<Entry> = (self.controls(&self.link.device, cx).iter())
            .filter(|c| !compatible_parts(&self.port, c).is_empty())
            .map(|c| Entry::new(&c.id, c.label.to_string()))
            .collect();
        let control = self.link.control.clone();
        if !control.is_empty() && !controls.iter().any(|c| c.value == control) {
            controls.push(Entry::new(&control, format!("{control} (does not fit)")));
        }
        self.device
            .update(cx, |c, cx| c.set(devices, &device, window, cx));
        self.control
            .update(cx, |c, cx| c.set(controls, &control, window, cx));
    }

    fn gesture_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let known = self.link.part.gestures();
        let current = self.link.effective_gesture()?.to_owned();
        let options = known
            .iter()
            .map(|g| ((*g).to_owned(), gesture_label(g).to_owned().into()));
        let this = cx.weak_entity();
        let gesture = choice(
            "link-gesture",
            "When",
            &current,
            options.collect(),
            false,
            move |gesture: String, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.take_focus(window, cx);
                    this.link.gesture = Some(gesture);
                    this.fit_gesture();
                    cx.notify();
                });
            },
        );
        Some(row("When", gesture))
    }

    /// Only for a port that can be told in two ways.
    fn delivery_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let known = |d: &&Delivery| **d != Delivery::Unknown;
        let accepts: Vec<Delivery> = self.port.accepts.iter().filter(known).copied().collect();
        if self.port.kind != PortKind::Input || accepts.len() < 2 && self.link.delivery.is_none() {
            return None;
        }
        let gesture = self.link.effective_gesture().unwrap_or(gestures::PRESS);
        let automatic = match self.port.delivery_for(gesture) {
            Some(d) => format!("Automatic ({})", delivery_label(d).to_lowercase()),
            None => "Automatic".into(),
        };
        let mut options: Vec<(Option<Delivery>, SharedString)> = vec![(None, automatic.into())];
        options.extend(
            accepts
                .iter()
                .map(|d| (Some(*d), delivery_label(*d).into())),
        );
        let this = cx.weak_entity();
        let delivery = choice(
            "link-delivery",
            "Tell the action",
            &self.link.delivery,
            options,
            false,
            move |delivery, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.take_focus(window, cx);
                    this.link.delivery = delivery;
                    cx.notify();
                });
            },
        );
        Some(row("Tell it", delivery))
    }

    fn page_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.state.actions.read(cx);
        let pages = pages_of(store.draft(), &self.link.device);
        if pages.is_empty() && self.link.page.is_none() {
            return None;
        }
        let mut options: Vec<(Option<String>, SharedString)> = vec![(None, "Every page".into())];
        options.extend(pages.iter().map(|p| (Some(p.clone()), p.clone().into())));
        if let Some(page) = self.link.page.as_ref().filter(|p| !pages.contains(p)) {
            options.push((Some(page.clone()), format!("{page} (deleted)").into()));
        }
        let this = cx.weak_entity();
        let page = choice(
            "link-page",
            "Page",
            &self.link.page,
            options,
            false,
            move |page, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.take_focus(window, cx);
                    this.link.page = page;
                    cx.notify();
                });
            },
        );
        Some(row("On page", page))
    }

    fn part_row(&self, parts: &[PartKind], cx: &mut Context<Self>) -> AnyElement {
        let controls = self.controls(&self.link.device, cx);
        let control = controls.iter().find(|c| c.id == self.link.control);
        let label = |part: PartKind| -> SharedString {
            let caps = control.and_then(|c| c.get(part)).map(part_caps);
            match caps.filter(|c| !c.is_empty()) {
                Some(caps) => format!("{} ({caps})", part_label(part)).into(),
                None => part_label(part).into(),
            }
        };
        let options: Vec<_> = parts.iter().map(|p| (*p, label(*p))).collect();
        if options.len() == 1 {
            return row("Part", div().text_sm().child(options[0].1.clone()));
        }
        let this = cx.weak_entity();
        let part = choice(
            "link-part",
            "Part",
            &self.link.part,
            options,
            false,
            move |part, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.take_focus(window, cx);
                    this.set_part(part);
                    cx.notify();
                });
            },
        );
        row("Part", part)
    }
}

fn row(label: &'static str, control: impl IntoElement) -> AnyElement {
    h_flex()
        .gap_3()
        .child(div().w(px(72.)).flex_shrink_0().text_sm().child(label))
        .child(div().flex_1().min_w_0().child(control))
        .into_any_element()
}

impl Render for LinkForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(window, cx);
        let parts = self.parts(cx);
        let nothing = parts.is_empty().then(|| {
            let text = format!(
                "Nothing on this device goes with “{}”. It takes: {}.",
                self.port.label,
                port_takes(&self.port).to_lowercase()
            );
            div()
                .id("link-problem")
                .test_support()
                .role(Role::Alert)
                .aria_label(text.clone())
                .text_sm()
                .text_color(cx.theme().danger)
                .child(text)
        });
        let time = match self.link.gesture.as_deref() {
            Some(gestures::HOLD) => Some(row("Hold for", self.hold.clone())),
            Some(gestures::DOUBLE) => Some(row("Within", self.double.clone())),
            _ => None,
        };
        let takes = self.takes_from(cx).map(|text| {
            div()
                .id("link-takes")
                .test_support()
                .aria_label(text.clone())
                .child(muted(text, cx))
        });
        let has_parts = !parts.is_empty();
        let save = if self.original.is_some() {
            "Change link"
        } else {
            "Add link"
        };
        v_flex()
            .id("link-form")
            .test_support()
            .role(Role::Group)
            .aria_label(SharedString::from(format!("Link for {}", self.port.label)))
            .track_focus(&self.focus)
            .gap_2()
            .p_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().primary)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(LinkFormEvent::Cancel);
                }
            }))
            .child(row("Device", self.device.clone()))
            .child(row("Control", self.control.clone()))
            .children(nothing)
            .when(has_parts, |this| {
                this.child(self.part_row(&parts, cx))
                    .children(self.gesture_row(cx))
                    .children(time)
                    .children(self.page_row(cx))
                    .children(self.delivery_row(cx))
            })
            .children(takes)
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("link-cancel")
                            .ghost()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(LinkFormEvent::Cancel))),
                    )
                    .child(
                        Button::new("link-save")
                            .primary()
                            .small()
                            .label(save)
                            .disabled(!self.is_complete(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}
