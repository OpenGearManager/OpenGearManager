// SPDX-License-Identifier: MIT
//! A managed device: its settings, made from its descriptor, and a tab with its state and
//! actions. The tab is in the route ([`crate::route::Route::Device`]).
//!
//! Changes are collected as a draft ([`Drafts`]), which outlives the page, and sent with
//! "Apply". The daemon checks them again and says what it refused. Settings that something
//! else changes meanwhile (another client, a button on the device) are followed, except
//! those the user changed.

mod drafts;
mod errors;
mod groups;
mod parts;
mod plugs;
mod probation;
mod status;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Entity, Pixels, Role, ScrollHandle, SharedString,
    Subscription, Task, TestSupportExt as _, Window, div, point, px,
};
use ogm_plugin_api::schema::{DeviceDescriptor, Importance, Kind, Setting};
use ogm_plugin_api::{ApplyReport, DeviceId, Event, Value, Values};
use ogm_protocol::rpc::RpcError;

use crate::backend::errors_by_path;
use crate::pages::manage;
use crate::route::Route;
use crate::state::AppState;
use crate::store::DaemonEvent;
use crate::ui::{
    Notice, apply_bar, ask_discard, count, cut, dot, muted, notify, notify_error, scroll_area,
};
use crate::widgets::value::{Changed, EditorContext, ValueEditor, empty_value};
use status::StatusTab;

pub use drafts::Drafts;
pub use errors::{plain, plain_text};

pub struct DevicePage {
    id: DeviceId,
    state: AppState,
    /// `None`: not read yet, or it could not be.
    device: Option<Described>,
    /// Why it could not be read.
    error: Option<SharedString>,
    /// Settings the daemon refused as they are now.
    refused: BTreeSet<String>,
    advanced: bool,
    applying: bool,
    managing: bool,
    /// The status tab, while it is shown.
    status: Option<Entity<StatusTab>>,
    /// The daemon can be asked, and the device is open.
    ready: (bool, bool),
    scroll: ScrollHandle,
    tab_scroll: ScrollHandle,
    /// The tab the scroll position belongs to.
    scrolled: Option<String>,
    /// A setting to scroll to when it is drawn.
    reveal: Option<String>,
    _loading: Task<()>,
}

/// What is known about the device.
struct Described {
    descriptor: Rc<DeviceDescriptor>,
    /// What the device has now.
    saved: Values,
    /// By the setting's path.
    editors: BTreeMap<String, Entity<ValueEditor>>,
    _changes: Vec<Subscription>,
}

/// A tab: a group of settings, or [`Route::STATUS_TAB`].
struct TabInfo {
    key: String,
    label: SharedString,
    /// Settings changed here, and those of them that cannot be applied.
    changed: usize,
    wrong: usize,
}

impl DevicePage {
    pub fn new(
        id: DeviceId,
        state: &AppState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&state.store, window, |this, _, window, cx| {
            this.store_changed(window, cx);
        })
        .detach();
        cx.subscribe_in(&state.store, window, |this, _, event, window, cx| {
            this.event(event, window, cx);
        })
        .detach();
        cx.observe(&state.drafts, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            id,
            state: state.clone(),
            device: None,
            error: None,
            refused: BTreeSet::new(),
            advanced: false,
            applying: false,
            managing: false,
            status: None,
            ready: (false, false),
            scroll: ScrollHandle::default(),
            tab_scroll: ScrollHandle::default(),
            scrolled: None,
            reveal: None,
            _loading: Task::ready(()),
        };
        this.ready = this.is_ready(cx);
        this.load(window, cx);
        this
    }

    // ---- reading the device

    fn is_ready(&self, cx: &App) -> (bool, bool) {
        let store = self.state.store.read(cx);
        let open = store.device(&self.id).is_some_and(|d| d.open);
        (store.connection().is_ready(), open)
    }

    fn store_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (connected, open) = self.is_ready(cx);
        let before = std::mem::replace(&mut self.ready, (connected, open));
        let device = self.state.store.read(cx).device(&self.id).is_some();
        // After a new connection anything may be different. A device that opened by itself
        // could not be read before.
        let opened = open && !before.1 && self.device.is_none();
        if connected && (!before.0 || (device && opened)) {
            self.load(window, cx);
        }
        cx.notify();
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.state.client(cx);
        let id = self.id.clone();
        self.error = None;
        self._loading = cx.spawn_in(window, async move |this, cx| {
            let answers = async { Ok((client.describe(id.clone()).await?, client.get(id).await?)) };
            let answers: Result<_, RpcError> = answers.await;
            _ = this.update_in(cx, |this, window, cx| {
                match answers {
                    Ok((descriptor, values)) => this.show(descriptor, values, window, cx),
                    Err(e) if this.device.is_none() => this.error = Some(plain(&e).into()),
                    // What is shown is still the best there is.
                    Err(e) => notify_error(&e, cx),
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    fn show(
        &mut self,
        descriptor: DeviceDescriptor,
        values: Values,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Changes of settings that are gone.
        let drafts = self.state.drafts.clone();
        for path in drafts.read(cx).of(&self.id).keys() {
            if descriptor.setting(path).is_none() {
                drafts.update(cx, |d, cx| d.set(&self.id, path, None, cx));
            }
        }
        if (self.device.as_ref()).is_some_and(|d| *d.descriptor == descriptor) {
            // The same editors, with the cursor where it is.
            self.follow(&values, window, cx);
            return;
        }
        self.refused.clear();
        self.status = None;
        let descriptor = Rc::new(descriptor);
        let context = EditorContext {
            layouts: descriptor.layouts.clone().into(),
            plug: Some(plugs::plug()),
        };
        let mut editors = BTreeMap::new();
        let mut changes = Vec::new();
        for (path, setting) in descriptor.settings() {
            let mut field = setting.field.clone();
            field.key = path.clone();
            let draft = drafts.read(cx).of(&self.id).remove(&path);
            let saved = base(setting, values.get(&path));
            let editor = cx.new(|cx| {
                let shown = draft.as_ref().unwrap_or(&saved);
                let mut editor = ValueEditor::new(field, Some(shown), &context, window, cx);
                editor.set_saved(Some(&saved), cx);
                editor
            });
            let key = path.clone();
            changes.push(cx.subscribe(&editor, move |this, _, _: &Changed, cx| {
                this.refused.remove(&key);
                this.update_draft(&key, cx);
            }));
            editors.insert(path, editor);
        }
        self.device = Some(Described {
            descriptor,
            saved: values,
            editors,
            _changes: changes,
        });
        for path in drafts.read(cx).of(&self.id).keys() {
            // The device may have the value by now.
            self.update_draft(path, cx);
        }
    }

    /// Takes over what the editor of a setting shows.
    fn update_draft(&self, path: &str, cx: &mut Context<Self>) {
        let Some(editor) = (self.device.as_ref()).and_then(|d| d.editors.get(path)) else {
            return;
        };
        let editor = editor.read(cx);
        let value = editor.is_changed().then(|| editor.value().clone());
        (self.state.drafts).update(cx, |d, cx| d.set(&self.id, path, value, cx));
        cx.notify();
    }

    /// The device has these values now.
    fn follow(&mut self, values: &Values, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = &mut self.device else {
            return;
        };
        let drafts = self.state.drafts.read(cx);
        let mut changed = Vec::new();
        let mut unchanged = Vec::new();
        for (path, value) in values {
            device.saved.insert(path.clone(), value.clone());
            if let Some(editor) = device.editors.get(path) {
                let list = if drafts.contains(&self.id, path) {
                    &mut changed
                } else {
                    &mut unchanged
                };
                list.push((path.clone(), editor.clone(), value));
            }
        }
        for (_, editor, value) in unchanged {
            editor.update(cx, |e, cx| {
                e.set_saved(Some(value), cx);
                e.set_value(Some(value), window, cx);
            });
        }
        for (path, editor, value) in changed {
            editor.update(cx, |e, cx| e.set_saved(Some(value), cx));
            self.update_draft(&path, cx);
        }
        cx.notify();
    }

    fn event(&mut self, event: &DaemonEvent, window: &mut Window, cx: &mut Context<Self>) {
        match &event.0 {
            Event::SettingsChanged { device, values, .. } if *device == self.id => {
                self.follow(values, window, cx);
            }
            Event::DescriptorChanged { device } if *device == self.id => self.load(window, cx),
            _ => {}
        }
    }

    // ---- the draft

    /// Changed settings, and whether each cannot be applied as it is. In the descriptor's
    /// order.
    fn changes(&self, cx: &App) -> Vec<(String, bool)> {
        let Some(device) = &self.device else {
            return Vec::new();
        };
        let drafts = self.state.drafts.read(cx);
        if !drafts.has(&self.id) {
            return Vec::new();
        }
        let now = self.values(cx);
        let settings = device.descriptor.settings().into_iter();
        settings
            .filter(|(path, _)| drafts.contains(&self.id, path))
            .map(|(path, setting)| {
                // One that does not count now cannot be corrected either; it is left out.
                let wrong = is_visible(setting, &now)
                    && (device.editors.get(&path))
                        .is_some_and(|e| !e.read(cx).problems().is_empty());
                (path, wrong)
            })
            .collect()
    }

    /// The value of every setting as shown.
    fn values(&self, cx: &App) -> Values {
        let Some(device) = &self.device else {
            return Values::new();
        };
        let editors = device.editors.iter();
        editors
            .map(|(path, e)| (path.clone(), e.read(cx).value().clone()))
            .collect()
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changes = self.changes(cx);
        if self.applying || changes.is_empty() || changes.iter().any(|(_, wrong)| *wrong) {
            return;
        }
        let Some(device) = &self.device else {
            return;
        };
        let mut values = Values::new();
        let mut dropped = Vec::new();
        for (path, _) in changes {
            let Some(editor) = device.editors.get(&path) else {
                continue;
            };
            if editor.read(cx).problems().is_empty() {
                values.insert(path, editor.read(cx).value().clone());
            } else {
                // Not visible, see `changes`.
                dropped.push(editor.clone());
            }
        }
        for editor in dropped {
            editor.update(cx, |e, cx| e.undo(window, cx));
        }
        self.applying = true;
        cx.notify();
        let set = self.state.client(cx).set(self.id.clone(), values.clone());
        let (this, id, state) = (cx.weak_entity(), self.id.clone(), self.state.clone());
        // Not a task of the page: the answer counts also when the user went on to another.
        window
            .spawn(cx, async move |cx| {
                let result = set.await;
                _ = cx.update(|window, cx| {
                    let (applied, wrong) = match &result {
                        Ok(report) => (report.applied.as_slice(), failures(report)),
                        Err(e) => (&[] as &[String], errors_by_path(e)),
                    };
                    let values: Values = (values.into_iter())
                        .filter(|(path, _)| applied.contains(path))
                        .collect();
                    (state.drafts).update(cx, |d, cx| d.applied(&id, &values, cx));
                    let left = this.update(cx, |this, cx| {
                        this.applying = false;
                        this.follow(&values, window, cx);
                        this.refuse(wrong.clone(), window, cx)
                    });
                    // What no setting on screen shows.
                    let left = left.unwrap_or(wrong);
                    for reason in left.into_values() {
                        let note = Notice::error(plain_text(&reason));
                        notify(note, cx);
                    }
                    match result {
                        Ok(report) => {
                            if report.needs_reconnect {
                                let text =
                                    "Some changes take effect after the device is connected again.";
                                notify(Notice::info(text), cx);
                            }
                            if let Some(request) = report.confirm {
                                probation::ask(id, request, state.client(cx), window, cx);
                            }
                        }
                        Err(e) if errors_by_path(&e).is_empty() => {
                            notify_error(&e, cx);
                        }
                        Err(_) => {}
                    }
                });
            })
            .detach();
    }

    /// Shows at the settings why they were refused. Returns what belongs to none.
    fn refuse(
        &mut self,
        mut reasons: BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BTreeMap<String, String> {
        let Some(device) = &self.device else {
            return reasons;
        };
        let mut first = None;
        for (path, _) in device.descriptor.settings() {
            let mut own = BTreeMap::new();
            reasons.retain(|at, reason| {
                let below = (at.strip_prefix(path.as_str()))
                    .filter(|rest| rest.is_empty() || rest.starts_with(['.', '[']));
                if let Some(rest) = below {
                    own.insert(rest.to_owned(), plain_text(reason));
                }
                below.is_none()
            });
            if own.is_empty() {
                continue;
            }
            if let Some(editor) = device.editors.get(&path) {
                editor.update(cx, |e, cx| e.set_refused(&own, cx));
            }
            first.get_or_insert(path.clone());
            self.refused.insert(path);
        }
        if let Some(path) = first {
            self.go_to(&path, window, cx);
        }
        reasons
    }

    /// Shows a setting: its tab, and what hides it.
    fn go_to(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = &self.device else {
            return;
        };
        let tab = path.split('.').next().unwrap_or_default().to_owned();
        self.reveal = Some(path.to_owned());
        if let Some(editor) = device.editors.get(path).cloned() {
            window.defer(cx, move |window, cx| {
                editor.update(cx, |e, cx| e.focus(window, cx));
            });
        }
        let route = Route::Device {
            id: self.id.clone(),
            tab: Some(tab),
        };
        self.state.navigate(route, cx);
        cx.notify();
    }

    fn ask_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = &self.device else {
            return;
        };
        let changes = self.changes(cx);
        let names: Vec<String> = (changes.iter())
            .map(|(path, _)| full_name(&device.descriptor, path))
            .collect();
        let title: SharedString = format!("Discard {}?", count(names.len(), "change")).into();
        let text: SharedString =
            format!("Not applied to the device yet: {}.", names.join(", ")).into();
        let this = cx.weak_entity();
        let discard = move |window: &mut Window, cx: &mut App| {
            _ = this.update(cx, |this, cx| this.discard(window, cx));
        };
        ask_discard(title, text, discard, window, cx);
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changes = self.changes(cx);
        let Some(device) = &self.device else {
            return;
        };
        let editors: Vec<_> = (changes.iter())
            .filter_map(|(path, _)| device.editors.get(path).cloned())
            .collect();
        for editor in editors {
            editor.update(cx, |e, cx| e.undo(window, cx));
        }
        self.refused.clear();
        (self.state.drafts).update(cx, |d, cx| d.discard(&self.id, cx));
    }

    // ---- the parts of the page

    fn tabs(&self, cx: &App) -> Vec<TabInfo> {
        let Some(device) = &self.device else {
            return Vec::new();
        };
        let changes = self.changes(cx);
        let groups = &device.descriptor.groups;
        let mut tabs: Vec<TabInfo> = (groups.iter())
            .map(|g| {
                let here = |path: &str| path.split('.').next() == Some(g.key.as_str());
                let changed = changes.iter().filter(|(path, _)| here(path));
                let wrong = |(path, wrong): &&(String, bool)| *wrong || self.refused.contains(path);
                TabInfo {
                    key: g.key.clone(),
                    label: g.label.to_string().into(),
                    changed: changed.clone().count(),
                    wrong: changed.filter(wrong).count(),
                }
            })
            .collect();
        let status = if groups.is_empty() {
            "Status"
        } else {
            "Status & actions"
        };
        tabs.push(TabInfo {
            key: Route::STATUS_TAB.into(),
            label: status.into(),
            changed: 0,
            wrong: 0,
        });
        tabs
    }

    /// The tab of the route, or the first.
    fn selected(&self, tabs: &[TabInfo], cx: &App) -> usize {
        let wanted = match self.state.store.read(cx).route() {
            Route::Device { id, tab } if *id == self.id => tab.as_deref(),
            _ => None,
        };
        tabs.iter()
            .position(|tab| Some(tab.key.as_str()) == wanted)
            .unwrap_or(0)
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let device = self.state.store.read(cx).device(&self.id).cloned();
        let name = (device.as_ref()).map_or_else(|| self.id.to_string(), |d| d.info.name.clone());
        let vendor = device.as_ref().map(|d| d.info.vendor.clone());
        let vendor = vendor.filter(|v| !v.is_empty());
        let about = match vendor {
            Some(vendor) => format!("{vendor} · {}", self.id),
            None => self.id.to_string(),
        };
        let has_advanced = (self.device.as_ref()).is_some_and(|d| {
            let mut settings = d.descriptor.settings().into_iter();
            settings.any(|(_, s)| s.hints.importance == Importance::Advanced)
        });
        let buttons = h_flex()
            .flex_wrap()
            .gap_2()
            .when(has_advanced, |this| {
                this.child(
                    div().pr_2().child(
                        Switch::new("advanced")
                            .label("Advanced")
                            .checked(self.advanced)
                            .tooltip("Show settings that are rarely needed")
                            .on_change(cx.listener(|this, on: &bool, _, cx| {
                                this.advanced = *on;
                                cx.notify();
                            })),
                    ),
                )
            })
            .children(device.map(|device| {
                let stop = device.clone();
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("pause")
                            .small()
                            .outline()
                            .label("Pause")
                            .tooltip("Release the device for now; its settings are kept")
                            .disabled(self.managing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.managing = true;
                                cx.notify();
                                let page = cx.weak_entity();
                                manage::pause(&this.state, &device, window, cx, move |_, cx| {
                                    _ = page.update(cx, |this, cx| {
                                        this.managing = false;
                                        cx.notify();
                                    });
                                });
                            })),
                    )
                    .child(
                        Button::new("stop-managing")
                            .small()
                            .ghost()
                            .label("Stop managing…")
                            .disabled(self.managing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                manage::ask_stop(&this.state, &stop, window, cx);
                            })),
                    )
            }));
        h_flex()
            .flex_wrap()
            .justify_between()
            .items_start()
            .gap_x_4()
            .gap_y_2()
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().text_2xl().font_semibold().child(cut(name)))
                    .child(muted(about, cx)),
            )
            .child(buttons)
    }

    fn tab_bar(
        &self,
        tabs: &[TabInfo],
        selected: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let keys: Vec<String> = tabs.iter().map(|tab| tab.key.clone()).collect();
        let theme = cx.theme();
        let tabs = tabs.iter().map(|tab| {
            let (color, state) = match tab {
                TabInfo { wrong: 1.., .. } => (theme.danger, ", needs correction"),
                TabInfo { changed: 1.., .. } => (theme.warning, ", not applied"),
                _ => return Tab::new().label(tab.label.clone()),
            };
            Tab::new()
                .label(tab.label.clone())
                .aria_label(format!("{}{state}", tab.label))
                .suffix(div().pl_1p5().child(dot(color)))
        });
        TabBar::new("device-tabs")
            .underline()
            .selected_index(selected)
            .track_scroll(&self.tab_scroll)
            .children(tabs)
            .on_click(cx.listener(move |this, i: &usize, _, cx| {
                let route = Route::Device {
                    id: this.id.clone(),
                    tab: keys.get(*i).cloned(),
                };
                this.state.navigate(route, cx);
            }))
    }

    /// Below the page, where nothing covers it, while there is something to apply.
    fn apply_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let changes = self.changes(cx);
        let descriptor = &self.device.as_ref()?.descriptor;
        if changes.is_empty() {
            return None;
        }
        let blocked = changes.iter().find(|(_, wrong)| *wrong);
        let refused = changes.iter().find(|(path, _)| self.refused.contains(path));
        let text: SharedString = count(changes.len(), "unapplied change").into();
        let problem = blocked.or(refused).map(|(path, _)| {
            let name = full_name(descriptor, path);
            let text = if blocked.is_some() {
                format!("{name} needs to be corrected first.")
            } else {
                format!("{name} was refused.")
            };
            (path.clone(), SharedString::from(text))
        });
        let theme = cx.theme();
        let problem = problem.map(|(path, text)| {
            h_flex()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .id("apply-problem")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(text.clone())
                        .min_w_0()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(text),
                )
                .child(
                    Button::new("show-problem")
                        .small()
                        .outline()
                        .label("Show")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.go_to(&path, window, cx);
                        })),
                )
        });
        let discard = Button::new("discard")
            .disabled(self.applying)
            .on_click(cx.listener(|this, _, window, cx| this.ask_discard(window, cx)));
        let apply = Button::new("apply")
            .loading(self.applying)
            .disabled(self.applying || blocked.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx)));
        let notes = problem.map(IntoElement::into_any_element);
        Some(apply_bar(
            text,
            notes.into_iter().collect(),
            discard,
            apply,
            cx,
        ))
    }

    fn content(
        &mut self,
        tab: Option<&TabInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if tab.is_none_or(|tab| tab.key != Route::STATUS_TAB) {
            self.status = None;
        }
        let (Some(device), Some(tab)) = (&self.device, tab) else {
            if self.error.is_some() {
                return div().into_any_element();
            }
            return v_flex()
                .id("device-loading")
                .test_support()
                .gap_3()
                .child(Skeleton::new().h_8().w(px(280.)))
                .child(Skeleton::new().h(px(200.)).w_full())
                .into_any_element();
        };
        if tab.key == Route::STATUS_TAB {
            let status = self.status.get_or_insert_with(|| {
                let descriptor = device.descriptor.clone();
                cx.new(|cx| StatusTab::new(self.id.clone(), descriptor, &self.state, window, cx))
            });
            return status.clone().into_any_element();
        }
        self.group_tab(&tab.key, cx)
    }

    /// Scrolls so that the setting drawn at `row` can be seen.
    fn scroll_to(&mut self, row: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.reveal = None;
        let view = self.scroll.bounds();
        let mut offset = self.scroll.offset();
        if row.top() < view.top() || row.bottom() > view.bottom() {
            offset.y = (offset.y + view.top() + px(24.) - row.top()).min(px(0.));
            self.scroll.set_offset(offset);
            cx.notify();
        }
    }
}

/// What a setting has if nothing says otherwise.
fn base(setting: &Setting, value: Option<&Value>) -> Value {
    (value.or(setting.default.as_ref()).cloned()).unwrap_or_else(|| empty_value(&setting.kind))
}

fn is_visible(setting: &Setting, values: &Values) -> bool {
    (setting.visible_if.as_ref()).is_none_or(|cond| cond.eval(values))
}

fn failures(report: &ApplyReport) -> BTreeMap<String, String> {
    (report.failed.iter())
        .map(|f| (f.path.clone(), f.reason.clone()))
        .collect()
}

/// "Color (Lighting, Logo)" for `lighting.logo.color`.
fn full_name(descriptor: &DeviceDescriptor, path: &str) -> String {
    let Some(setting) = descriptor.setting(path) else {
        return path.to_owned();
    };
    let mut groups = &descriptor.groups;
    let mut names = Vec::new();
    for key in path.split('.') {
        if let Some(group) = groups.iter().find(|g| g.key == key) {
            names.push(group.label.to_string());
            groups = &group.groups;
        }
    }
    format!("{} ({})", setting.label, names.join(", "))
}

impl Render for DevicePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs(cx);
        let selected = self.selected(&tabs, cx);
        let key = tabs.get(selected).map(|tab| tab.key.clone());
        if key != self.scrolled {
            self.scroll.set_offset(point(px(0.), px(0.)));
            self.scrolled = key;
            // The bar does this itself only for clicks.
            self.tab_scroll.scroll_to_item(selected);
        }
        // Keys need room to be read.
        let has_keys = (self.device.as_ref()).is_some_and(|d| {
            let mut settings = d.descriptor.settings().into_iter();
            settings.any(|(_, s)| matches!(s.kind, Kind::Layout { .. }))
        });
        let width = px(if has_keys { 1300. } else { 900. });
        let column = || div().w_full().max_w(width).mx_auto();

        let failed = (self.state.store.read(cx).device(&self.id)).and_then(|d| d.error.clone());
        let failed = failed.map(|e| SharedString::from(plain_text(&e)));
        let failed = failed.or_else(|| self.error.clone()).map(|e| {
            v_flex()
                .gap_2()
                .items_start()
                .child(Alert::error("device-error", e).title("This device does not work now"))
                .child(
                    Button::new("try-again")
                        .small()
                        .outline()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                )
        });
        let content = self.content(tabs.get(selected), window, cx);
        let content = column().child(v_flex().gap_4().children(failed).child(content));
        let head = v_flex()
            .gap_3()
            .child(self.header(cx))
            .when(!tabs.is_empty(), |this| {
                this.child(self.tab_bar(&tabs, selected, cx))
            });
        v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex_shrink_0()
                    .px_6()
                    .pt_6()
                    .child(column().child(head)),
            )
            .child(scroll_area(
                "device-page",
                &self.scroll,
                div().px_6().py_4().child(content),
            ))
            .children(self.apply_bar(cx))
    }
}
