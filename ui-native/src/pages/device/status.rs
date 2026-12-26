// SPDX-License-Identifier: MIT
//! What the device says about itself: its state, what its controls do, its actions, and what
//! it sent. Read only while the tab is shown.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Entity, Role, SharedString, Task, TestSupportExt as _, Window, div, px,
};
use ogm_plugin_api::schema::{Action, Control, DeviceDescriptor, Field, Kind, PartKind, Unit};
use ogm_plugin_api::{DeviceId, Event, Value, Values};
use ogm_protocol::actions::{ActionsDocument, ProviderTypes, find_type, phases};

use super::errors::plain;
use super::parts::{admin, card};
use super::plugs;
use crate::actions::names::{gesture_label, instance_name, part_caps, part_label};
use crate::route::Route;
use crate::state::AppState;
use crate::store::DaemonEvent;
use crate::ui::{Notice, cut, muted, notify};
use crate::widgets::value::{EditorContext, ValueEditor, display};

const POLL: Duration = Duration::from_secs(2);
/// How many inputs are kept.
const RECENT: usize = 50;

pub struct StatusTab {
    id: DeviceId,
    descriptor: Rc<DeviceDescriptor>,
    state: AppState,
    values: Values,
    /// Why the values could not be read.
    error: Option<SharedString>,
    actions: ActionsDocument,
    types: Vec<ProviderTypes>,
    /// The newest first, with the time it came.
    recent: VecDeque<(Duration, SharedString)>,
    /// Since the tab was opened.
    clock: Box<dyn Fn() -> Duration>,
    /// By the action's key, made when the user opens it.
    forms: BTreeMap<String, Form>,
    running: BTreeSet<String>,
    /// What an action answered, if it is more than "done".
    results: BTreeMap<String, SharedString>,
    _poll: Task<()>,
    _links: Task<()>,
}

/// The arguments of an action.
struct Form {
    open: bool,
    args: Entity<ValueEditor>,
}

impl StatusTab {
    pub fn new(
        id: DeviceId,
        descriptor: Rc<DeviceDescriptor>,
        state: &AppState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe_in(&state.store, window, |this, _, event, _, cx| {
            this.event(event, cx);
        })
        .detach();
        let executor = cx.background_executor().clone();
        let start = executor.now();
        let mut this = Self {
            id,
            descriptor,
            state: state.clone(),
            values: Values::new(),
            error: None,
            actions: ActionsDocument::default(),
            types: Vec::new(),
            recent: VecDeque::new(),
            clock: Box::new(move || executor.now() - start),
            forms: BTreeMap::new(),
            running: BTreeSet::new(),
            results: BTreeMap::new(),
            _poll: Task::ready(()),
            _links: Task::ready(()),
        };
        this.poll(cx);
        this.read_links(cx);
        this
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        let reads = !self.descriptor.state.is_empty();
        let store = self.state.store.clone();
        let id = self.id.clone();
        self._poll = cx.spawn(async move |this, cx| {
            loop {
                let call = store.read_with(cx, |store, _| {
                    let ready = reads && store.connection().is_ready();
                    ready.then(|| store.client().state(id.clone()))
                });
                let answer = match call {
                    Some(call) => Some(call.await),
                    None => None,
                };
                let shown = this.update(cx, |this, cx| {
                    match answer {
                        Some(Ok(values)) => {
                            this.values = values;
                            this.error = None;
                        }
                        Some(Err(e)) => this.error = Some(plain(&e).into()),
                        None => {}
                    }
                    // Also for the times of the inputs.
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
    }

    /// Which actions the controls have, as applied.
    fn read_links(&mut self, cx: &mut Context<Self>) {
        if self.descriptor.controls.is_empty() {
            return;
        }
        let client = self.state.client(cx);
        self._links = cx.spawn(async move |this, cx| {
            let document = client.actions_get().await;
            let types = client.actions_types().await;
            _ = this.update(cx, |this, cx| {
                match document {
                    Ok(document) => this.actions = document,
                    Err(e) => tracing::warn!("cannot read the actions: {e}"),
                }
                // Without them an action has its id as its name.
                this.types = types.unwrap_or_default();
                cx.notify();
            });
        });
    }

    fn event(&mut self, event: &DaemonEvent, cx: &mut Context<Self>) {
        match &event.0 {
            Event::StateChanged { device, values } if *device == self.id => {
                self.values.extend(values.clone());
            }
            Event::Input {
                device,
                event,
                payload,
            } if *device == self.id => {
                let text = input_text(&self.descriptor, event, payload);
                self.recent.push_front(((self.clock)(), text.into()));
                self.recent.truncate(RECENT);
            }
            Event::ActionsChanged => return self.read_links(cx),
            _ => return,
        }
        cx.notify();
    }

    // ---- device actions

    /// The button of an action: opens its form, asks, or runs it.
    fn press(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let descriptor = self.descriptor.clone();
        let Some(action) = descriptor.action(key) else {
            return;
        };
        let Some(kind) = &action.args else {
            return self.start(action, window, cx);
        };
        let context = EditorContext {
            layouts: descriptor.layouts.clone().into(),
            plug: Some(plugs::plug()),
        };
        let form = self.forms.entry(key.to_owned()).or_insert_with(|| {
            let field = Field::new(format!("args-{key}"), action.label.clone(), kind.clone());
            let args = cx.new(|cx| ValueEditor::new(field, None, &context, window, cx));
            // For the button, which is off while something is wrong.
            cx.observe(&args, |_, _, cx| cx.notify()).detach();
            Form { open: false, args }
        });
        form.open = !form.open;
        if form.open {
            let args = form.args.clone();
            window.defer(cx, move |window, cx| {
                args.update(cx, |args, cx| args.focus(window, cx));
            });
        }
        cx.notify();
    }

    /// Asks first if the action wants that.
    fn start(&mut self, action: &Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = &action.confirm else {
            return self.run(&action.key, window, cx);
        };
        let title: SharedString = format!("{}?", action.label).into();
        let question: SharedString = question.to_string().into();
        let label: SharedString = action.label.to_string().into();
        let (this, key) = (cx.weak_entity(), action.key.clone());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, key) = (this.clone(), key.clone());
            dialog
                .title(title.clone())
                .description(question.clone())
                .confirm()
                .ok_text(label.clone())
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    _ = this.update(cx, |this, cx| this.run(&key, window, cx));
                    true
                })
        });
    }

    fn run(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let descriptor = self.descriptor.clone();
        let Some(action) = descriptor.action(key) else {
            return;
        };
        let args = match self.forms.get(key) {
            Some(form) => form.args.read(cx).value().clone(),
            None => Value::Null,
        };
        self.running.insert(key.to_owned());
        self.results.remove(key);
        cx.notify();
        let call = self.state.client(cx).action(self.id.clone(), key, args);
        let (label, key) = (action.label.to_string(), key.to_owned());
        let returns = action.returns.clone();
        let this = cx.weak_entity();
        // Not a task of the tab: the user wants to know how it went, on another tab too.
        window
            .spawn(cx, async move |cx| {
                let result = call.await;
                _ = cx.update(|_, cx| {
                    let shown = match &result {
                        Ok(Value::Null) | Err(_) => None,
                        Ok(value) => Some(result_text(returns.as_ref(), value)),
                    };
                    _ = this.update(cx, |this, cx| {
                        this.running.remove(&key);
                        if let Some(text) = shown {
                            this.results.insert(key.clone(), text.into());
                        }
                        cx.notify();
                    });
                    let note = match result {
                        Ok(_) => Notice::success(format!("{label}: done.")),
                        Err(e) => Notice::error(format!("{label}: {}", plain(&e))),
                    };
                    notify(note, cx);
                });
            })
            .detach();
    }

    // ---- what is shown

    fn tiles(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let tiles: Vec<_> = (self.descriptor.state.iter())
            .filter_map(|field| self.tile(field, cx))
            .collect();
        (!tiles.is_empty()).then(|| {
            div()
                .id("state")
                .test_support()
                .flex()
                .flex_wrap()
                .gap_3()
                .opacity(if self.error.is_some() { 0.5 } else { 1. })
                .children(tiles)
        })
    }

    /// `None`: a text that is empty, such as a list of problems without any.
    fn tile(&self, field: &Field, cx: &App) -> Option<impl IntoElement + use<>> {
        let value = self.values.get(&field.key).unwrap_or(&Value::Null);
        let empty = match value {
            Value::String(text) => text.trim().is_empty(),
            Value::Array(items) => items.is_empty(),
            _ => false,
        };
        if empty {
            return None;
        }
        let text: SharedString = display(&field.kind, value).into();
        let label: SharedString = field.label.to_string().into();
        let percent = match &field.kind {
            Kind::Int { unit, .. } | Kind::Float { unit, .. } if *unit == Some(Unit::Percent) => {
                value.as_f64()
            }
            _ => None,
        };
        // A sentence would not fit in large letters.
        let letters = text.chars().count();
        let long = letters > 28;
        Some(
            v_flex()
                .id(SharedString::from(format!("state-{}", field.key)))
                .test_support()
                .aria_label(format!("{label}: {text}"))
                .w(px(match letters {
                    0..=14 => 164.,
                    15..=28 => 280.,
                    _ => 340.,
                }))
                .flex_grow(1.)
                .max_w(px(if long { 700. } else { 300. }))
                .gap_1()
                .px_3()
                .py_2p5()
                .border_1()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius_lg)
                .child(muted(label.clone(), cx).text_xs())
                .child(
                    div()
                        .map(|this| {
                            if long {
                                this.text_sm()
                            } else {
                                this.text_xl().font_semibold()
                            }
                        })
                        .child(text),
                )
                .children(percent.map(|p| {
                    Progress::new(SharedString::from(format!("bar-{}", field.key)))
                        .value(p.clamp(0., 100.) as f32)
                        .accessibility_label(label)
                }))
                .children((field.description.as_ref()).map(|d| muted(d.to_string(), cx).text_xs())),
        )
    }

    fn controls(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.descriptor.controls.is_empty() {
            return None;
        }
        let edit = Button::new("edit-in-actions")
            .small()
            .outline()
            .label("Edit in Actions")
            .on_click(cx.listener(|this, _, _, cx| {
                let device = Some(this.id.clone());
                this.state.navigate(Route::Actions { device }, cx);
            }));
        let text = "What its keys, dials and lights do now. Parts in use are filled.";
        let controls = self.descriptor.controls.iter().map(|c| self.control(c, cx));
        Some(
            card(
                "Controls",
                Some(text.into()),
                Some(edit.into_any_element()),
                cx,
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .px_4()
                    .pb_4()
                    .children(controls),
            ),
        )
    }

    fn control(&self, control: &Control, cx: &App) -> impl IntoElement + use<> {
        let links =
            (self.actions.links.iter()).filter(|l| l.device == self.id && l.control == control.id);
        let used: BTreeSet<PartKind> = links.clone().map(|l| l.part).collect();
        let mut names: Vec<String> = Vec::new();
        for link in links {
            let name = match self.actions.instance(&link.instance) {
                Some(instance) => instance_name(instance, find_type(&self.types, &instance.action)),
                None => link.instance.clone(),
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let action: SharedString = if names.is_empty() {
            "No action".into()
        } else {
            names.join(", ").into()
        };
        let label: SharedString = control.label.to_string().into();
        let parts = control.parts.iter().map(|part| {
            let kind = part.kind();
            let caps = part_caps(part);
            let tag = Tag::secondary().xsmall();
            let tag = if used.contains(&kind) {
                Tag::primary().xsmall()
            } else {
                tag.outline()
            };
            let id = format!("part-{}-{kind}", control.id);
            div()
                .id(SharedString::from(id))
                .child(tag.child(part_label(kind)))
                .when(!caps.is_empty(), |this| {
                    this.tooltip(move |window, cx| Tooltip::new(caps.clone()).build(window, cx))
                })
        });
        v_flex()
            .id(SharedString::from(format!("control-{}", control.id)))
            .test_support()
            .aria_label(format!("{label}: {action}"))
            .w(px(190.))
            .flex_grow(1.)
            .max_w(px(300.))
            .gap_1()
            .p_2()
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted.opacity(0.5))
            .child(cut(label).text_sm().font_medium())
            .child(h_flex().flex_wrap().gap_1().children(parts))
            .child(
                div()
                    .text_xs()
                    .when(names.is_empty(), |this| {
                        this.text_color(cx.theme().muted_foreground)
                    })
                    .child(cut(action)),
            )
    }

    fn device_actions(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.descriptor.actions.is_empty() {
            return None;
        }
        let border = cx.theme().border;
        let actions: Vec<_> = (self.descriptor.actions.iter())
            .map(|action| {
                div()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(border)
                    .child(self.device_action(action, cx))
            })
            .collect();
        let text = "Things the device can do once, now.";
        let head = card("Device actions", Some(text.into()), None, cx);
        Some(head.children(actions))
    }

    fn device_action(&self, action: &Action, cx: &mut Context<Self>) -> Div {
        let key = action.key.clone();
        let label: SharedString = action.label.to_string().into();
        let form = self.forms.get(&key).filter(|form| form.open);
        let running = self.running.contains(&key);
        // With arguments the button opens the form, which has its own.
        let word = match (&action.args, form.is_some()) {
            (None, _) => "Run",
            (Some(_), false) => "Set up…",
            (Some(_), true) => "Close",
        };
        let button = Button::new(SharedString::from(format!("action-{key}")))
            .small()
            .outline()
            .label(word)
            .accessibility_label(format!("{label}: {word}"))
            .loading(running && form.is_none())
            .disabled(running)
            .on_click({
                let key = key.clone();
                cx.listener(move |this, _, window, cx| this.press(&key, window, cx))
            });
        let button = match &action.args {
            Some(_) => button.aria_expanded(form.is_some()),
            None => button,
        };
        let head = h_flex()
            .justify_between()
            .items_start()
            .gap_4()
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(div().text_sm().font_medium().child(label.clone()))
                            .when(action.requires_privilege, |this| {
                                this.child(admin(format!("admin-action-{key}")))
                            }),
                    )
                    .children(
                        (action.description.as_ref()).map(|d| muted(d.to_string(), cx).text_xs()),
                    ),
            )
            .child(div().flex_shrink_0().child(button));
        let form = form.map(|form| {
            let wrong = !form.args.read(cx).problems().is_empty();
            let run = Button::new(SharedString::from(format!("run-{key}")))
                .small()
                .primary()
                .label("Run")
                .accessibility_label(format!("{label}: run"))
                .loading(running)
                .disabled(running || wrong)
                .on_click({
                    let action = action.clone();
                    cx.listener(move |this, _, window, cx| this.start(&action, window, cx))
                });
            v_flex()
                .p_3()
                .gap_3()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted.opacity(0.5))
                .child(form.args.clone())
                .child(h_flex().justify_end().child(run))
        });
        let result = self.results.get(&key).map(|text| {
            div()
                .id(SharedString::from(format!("result-{key}")))
                .test_support()
                .aria_label(text.clone())
                .p_3()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted.opacity(0.5))
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .children(
                    (text.lines()).map(|line| div().child(SharedString::from(line.to_owned()))),
                )
        });
        v_flex().gap_2().child(head).children(form).children(result)
    }

    fn recent_input(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        if self.descriptor.events.is_empty() {
            return None;
        }
        let now = (self.clock)();
        let rows = self.recent.iter().enumerate().map(|(i, (at, text))| {
            h_flex()
                .id(("input", i))
                .test_support()
                .aria_label(text.clone())
                .gap_3()
                .text_sm()
                .child(
                    muted(ago(now.saturating_sub(*at)), cx)
                        .w(px(90.))
                        .flex_shrink_0(),
                )
                .child(div().min_w_0().child(text.clone()))
        });
        let text = "What the device sent since you opened this tab.";
        let list = v_flex()
            .id("recent-input")
            .role(Role::List)
            .max_h(px(260.))
            .overflow_y_scroll()
            .px_4()
            .pb_4()
            .gap_1();
        let list = if self.recent.is_empty() {
            list.child(muted("Nothing yet. Press a key on the device.", cx))
        } else {
            list.children(rows)
        };
        Some(card("Recent input", Some(text.into()), None, cx).child(list))
    }

    fn capabilities(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        if self.descriptor.capabilities.is_empty() {
            return None;
        }
        let tags = self
            .descriptor
            .capabilities
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let at = c.at.clone();
                div()
                    .id(("capability", i))
                    .child(
                        Tag::secondary()
                            .small()
                            .child(format!("{}@{}", c.id, c.version)),
                    )
                    .when_some(at, |this, at| {
                        let text = format!("Settings below {at}");
                        this.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                    })
            });
        let text = "For developers: what other plugins can use of this device.";
        Some(
            card("Capabilities", Some(text.into()), None, cx)
                .child(h_flex().flex_wrap().gap_1p5().px_4().pb_4().children(tags)),
        )
    }
}

impl Render for StatusTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.error.clone().map(|e| {
            Alert::error("state-error", e).title("The state of the device could not be read")
        });
        let bare = self.descriptor.state.is_empty()
            && self.descriptor.controls.is_empty()
            && self.descriptor.actions.is_empty();
        v_flex()
            .id("status-tab")
            .test_support()
            .gap_4()
            .children(error)
            .children(self.tiles(cx))
            .when(bare, |this| {
                this.child(muted("The device reports no state and has no actions.", cx))
            })
            .children(self.controls(cx))
            .children(self.device_actions(cx))
            .children(self.recent_input(cx))
            .children(self.capabilities(cx))
    }
}

/// "just now", "12 s ago", "3 min ago".
fn ago(time: Duration) -> String {
    match time.as_secs() {
        0..=1 => "just now".into(),
        s @ 2..=59 => format!("{s} s ago"),
        s => format!("{} min ago", s / 60),
    }
}

/// The answer of an action: a value of its kind, or its fields.
fn result_text(kind: Option<&Kind>, value: &Value) -> String {
    match (kind, value) {
        (Some(kind), value) if !value.is_object() && !value.is_array() => display(kind, value),
        (_, Value::String(text)) => text.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_default(),
    }
}

/// "Key 4: pressed", "Dial 1: Turn right ×3", "Strip: Tap at 120, 40".
fn input_text(descriptor: &DeviceDescriptor, event: &str, payload: &Value) -> String {
    let text = |key: &str| payload.get(key).and_then(Value::as_str);
    let number = |key: &str| payload.get(key).and_then(Value::as_u64);
    if let ("control", Some(control), Some(gesture)) = (event, text("control"), text("gesture")) {
        let name = match descriptor.control(control) {
            Some(c) => c.label.to_string(),
            None => control.to_owned(),
        };
        let mut what = match (text("part"), text("phase")) {
            (Some("press"), Some(phases::DOWN)) => "pressed".to_owned(),
            (Some("press"), Some(phases::UP)) => "released".to_owned(),
            _ => gesture_label(gesture).to_owned(),
        };
        if let Some(count) = number("count").filter(|n| *n > 1) {
            what += &format!(" ×{count}");
        }
        if let (Some(x), Some(y)) = (number("x"), number("y")) {
            what += &format!(" at {x}, {y}");
        }
        return format!("{name}: {what}");
    }
    let name = match descriptor.event(event) {
        Some(e) => e.label.to_string(),
        None => event.to_owned(),
    };
    match payload {
        Value::Null => name,
        payload => format!("{name}: {payload}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inputs_in_words() {
        let descriptor = DeviceDescriptor {
            controls: vec![Control::new("3", "Key 4").press()],
            ..Default::default()
        };
        let say = |event: &str, payload| input_text(&descriptor, event, &payload);
        let press =
            |phase| json!({ "control": "3", "part": "press", "gesture": "press", "phase": phase });
        assert_eq!(say("control", press("down")), "Key 4: pressed");
        assert_eq!(say("control", press("up")), "Key 4: released");
        let turn = json!({ "control": "d", "part": "turn", "gesture": "dial:right", "count": 3 });
        assert_eq!(say("control", turn), "d: Turn right ×3");
        let tap = json!({
            "control": "d", "part": "touch", "gesture": "touch:tap", "x": 120, "y": 40,
        });
        assert_eq!(say("control", tap), "d: Tap at 120, 40");
        assert_eq!(say("blink", json!({ "n": 1 })), r#"blink: {"n":1}"#);
        assert_eq!(say("blink", Value::Null), "blink");
    }

    #[test]
    fn times_and_results_in_words() {
        let ago = |s| ago(Duration::from_secs(s));
        assert_eq!(
            [ago(1), ago(59), ago(130)],
            ["just now", "59 s ago", "2 min ago"]
        );
        assert_eq!(result_text(None, &json!("hi")), "hi");
        assert_eq!(result_text(Some(&Kind::Bool), &json!(true)), "On");
        assert_eq!(result_text(None, &json!({ "a": 1 })), "{\n  \"a\": 1\n}");
    }
}
