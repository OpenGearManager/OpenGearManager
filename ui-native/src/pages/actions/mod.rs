// SPDX-License-Identifier: MIT
//! The Actions page: the controls of a device with what is on them, the library of actions,
//! the editor of the one selected, and all actions, pages and times below. Everything changes
//! the draft in [`crate::actions`]; "Apply" sends it.
//!
//! The page has a frame of its own: the board scrolls while the library or the editor stays
//! beside it (below it in a small window), and what is not applied is at the bottom.
//!
//! Something is put on a key by dragging it there, or by choosing it and then the key:
//! [`Placing`] is what is dragged or chosen.

mod board;
mod choice;
mod library;
mod link_form;
mod notices;
mod overview;
mod panel;
mod picker;

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, KeyDownEvent, Pixels, Role, ScrollHandle, SharedString,
    TestSupportExt as _, Window, div, point, px, relative,
};
use ogm_plugin_api::{DeviceDescriptor, DeviceId};
use ogm_protocol::actions::{ActionType, AutolinkRequest, Link, PartKind, PortKind, SlotRef};
use serde_json::json;

use crate::actions::edit::{
    add_instance, instance_mut, pages_of, remove_instance, remove_link, swap_controls,
};
use crate::actions::names::{part_caps, part_label, type_name};
use crate::pages::device::plain_text;
use crate::pages::plugins::parts::choice as menu;
use crate::route::Route;
use crate::state::AppState;
use crate::ui::{loading, muted, notify_error, pressable, scroll_area};
use crate::widgets::value::{Changed, EditorContext, ValueEditor};
use board::Board;
use link_form::milliseconds_of;
use overview::{Filter, Renaming};
use panel::InstancePanel;

/// From this width on the library and the editor are both there, left and right of the board.
const WIDE: Pixels = px(1560.);
/// Below this the panel is under the board and not beside it.
const NARROW: Pixels = px(1140.);

/// What waits for a key, or is dragged to one.
#[derive(Debug, Clone, PartialEq)]
pub enum Placing {
    /// A new action of this type.
    New { action: String },
    /// One there is already, or one slot of it, on one more key.
    Existing {
        instance: String,
        slot: Option<SlotRef>,
    },
    /// Everything on this control; what is on the other one comes here.
    Move { control: String },
}

/// What the side panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Library,
    Edit,
}

pub struct ActionsPage {
    state: AppState,
    /// The device on the board.
    device: Option<DeviceId>,
    descriptor: Option<Rc<DeviceDescriptor>>,
    boards: Vec<Board>,
    /// The page on the board per device, `None`: only what is on every page. Not the one the
    /// device shows: that may change while the user is at work here.
    pages: BTreeMap<DeviceId, Option<String>>,
    selected_control: Option<String>,
    /// The action in the editor.
    selected: Option<String>,
    panel: Option<Entity<InstancePanel>>,
    placing: Option<Placing>,
    /// What came of the last placing, and whether it is a warning.
    notice: Option<(bool, String)>,
    side: Side,
    search: Entity<InputState>,
    filter: Filter,
    new_page: Entity<InputState>,
    renaming: Option<Renaming>,
    /// How long a hold takes, and the time between two presses.
    timing: [Entity<ValueEditor>; 2],
    pictures: board::Pictures,
    scroll: Scroll,
}

#[derive(Default)]
struct Scroll {
    board: ScrollHandle,
    library: ScrollHandle,
    editor: ScrollHandle,
}

impl ActionsPage {
    pub fn new(state: &AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&state.actions, window, |this, _, window, cx| {
            this.sync(window, cx);
        })
        .detach();
        cx.observe_in(&state.store, window, |this, _, window, cx| {
            this.sync(window, cx);
        })
        .detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search…"));
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.choose_first(window, cx),
                _ => {}
            },
        )
        .detach();
        let new_page = cx.new(|cx| InputState::new(window, cx).placeholder("Name of a new page"));
        cx.subscribe_in(
            &new_page,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.add_page(window, cx),
                _ => {}
            },
        )
        .detach();
        let mut time = |key: &str, label: &str, description: &str| {
            let mut field = link_form::milliseconds(key, label);
            field.description = Some(description.into());
            let context = EditorContext::default();
            cx.new(|cx| ValueEditor::new(field, None, &context, window, cx))
        };
        let timing = [
            time("all-hold-ms", "Hold", "A press this long is a hold."),
            time(
                "all-double-ms",
                "Double press",
                "Two presses within this time are a double press.",
            ),
        ];
        for editor in &timing {
            cx.subscribe(editor, |this, _, _: &Changed, cx| this.set_timing(cx))
                .detach();
        }
        let mut this = Self {
            state: state.clone(),
            device: None,
            descriptor: None,
            boards: Vec::new(),
            pages: BTreeMap::new(),
            selected_control: None,
            selected: None,
            panel: None,
            placing: None,
            notice: None,
            side: Side::Library,
            search,
            filter: Filter::All,
            new_page,
            renaming: None,
            timing,
            pictures: board::Pictures::new(),
            scroll: Scroll::default(),
        };
        this.sync(window, cx);
        this
    }

    // ---- what is shown

    /// The devices that have controls, in the order of the device list.
    fn devices(&self, cx: &App) -> Vec<(DeviceId, SharedString)> {
        let store = self.state.actions.read(cx);
        let devices = self.state.store.read(cx).devices().iter();
        devices
            .filter(|d| {
                let descriptor = store.descriptors().get(&d.info.id);
                descriptor.is_some_and(|d| !d.controls.is_empty())
            })
            .map(|d| (d.info.id.clone(), d.info.name.clone().into()))
            .collect()
    }

    fn device_name(&self, cx: &App) -> String {
        let store = self.state.actions.read(cx);
        let device = self.device.as_ref();
        device.map_or_else(String::new, |d| store.names(cx).device(d))
    }

    /// Brings the page in line with the devices, the route and the draft.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let wanted = match self.state.store.read(cx).route() {
            Route::Actions { device } => device.clone(),
            _ => None,
        };
        let devices = self.devices(cx);
        let there = |d: &DeviceId| devices.iter().any(|(id, _)| id == d);
        let before = self.device.clone();
        let device = (wanted.filter(there))
            .or_else(|| before.clone().filter(there))
            .or_else(|| devices.first().map(|(id, _)| id.clone()));
        if device != before {
            self.device = device;
            self.selected_control = None;
            self.renaming = None;
            if matches!(self.placing, Some(Placing::Move { .. })) {
                self.placing = None;
            }
        }
        self.sync_boards(window, cx);
        let store = self.state.actions.read(cx);
        if let Some(device) = &self.device {
            let doc = store.draft();
            let pages = pages_of(doc, device);
            let known = match self.pages.get(device) {
                Some(Some(page)) => pages.contains(page),
                Some(None) => !pages.is_empty(),
                None => false,
            };
            if !known {
                let current = doc.current_page(device).map(str::to_owned);
                match current {
                    Some(page) => self.pages.insert(device.clone(), Some(page)),
                    None => self.pages.remove(device),
                };
            }
        }
        // What was selected may be gone with the draft.
        let gone = |id: &String| store.draft().instance(id).is_none();
        if self.selected.as_ref().is_some_and(gone) {
            self.selected = None;
        }
        let placing_gone = match &self.placing {
            Some(Placing::Existing { instance, .. }) => gone(instance),
            Some(Placing::New { action }) => store.type_of(action).is_none(),
            _ => false,
        };
        if placing_gone {
            self.placing = None;
        }
        let gestures = store.draft().gestures;
        let saved = store.saved().gestures;
        let times = [
            (gestures.hold_ms, saved.hold_ms),
            (gestures.double_ms, saved.double_ms),
        ];
        for (editor, (now, saved)) in self.timing.iter().zip(times) {
            editor.update(cx, |editor, cx| {
                editor.set_value(Some(&json!(now)), window, cx);
                if editor.saved() != Some(&json!(saved)) {
                    editor.set_saved(Some(&json!(saved)), cx);
                }
            });
        }
        self.sync_panel(window, cx);
    }

    fn sync_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.panel.as_ref().map(|panel| panel.read(cx).id.clone());
        if shown != self.selected {
            let (state, page) = (self.state.clone(), cx.weak_entity());
            self.panel = self
                .selected
                .clone()
                .map(|id| cx.new(|cx| InstancePanel::new(id, page, &state, window, cx)));
        }
    }

    fn set_timing(&mut self, cx: &mut Context<Self>) {
        let ms = |editor: &Entity<ValueEditor>| milliseconds_of(editor, cx);
        let (hold, double) = (ms(&self.timing[0]), ms(&self.timing[1]));
        self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| {
                // Nothing that is no number can be in the document; the field says so.
                doc.gestures.hold_ms = hold.unwrap_or(doc.gestures.hold_ms);
                doc.gestures.double_ms = double.unwrap_or(doc.gestures.double_ms);
            });
        });
    }

    fn has_pages(&self, cx: &App) -> bool {
        let doc = self.state.actions.read(cx).draft();
        let device = self.device.as_ref();
        device.is_some_and(|d| !pages_of(doc, d).is_empty())
    }

    /// The page on the board. `None`: there are none, or only what is on every page.
    fn page(&self) -> Option<String> {
        self.pages.get(self.device.as_ref()?)?.clone()
    }

    // ---- selecting

    fn control_selected(&mut self, control: Option<String>, cx: &mut Context<Self>) {
        for board in &self.boards {
            board.keys.update(cx, |keys, cx| {
                let here = control.as_ref().filter(|id| {
                    let all = &keys.layout().keys;
                    all.iter().any(|key| key.id == **id)
                });
                let here: Vec<String> = here.cloned().into_iter().collect();
                if keys.selected() != here {
                    keys.set_selected(here, cx);
                }
            });
        }
        self.selected_control = control;
        cx.notify();
    }

    fn control_pressed(&mut self, control: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(placing) = self.placing.take() {
            return self.put(placing, control, window, cx);
        }
        self.notice = None;
        let links = self.links_on(control, cx);
        let on_it = |id: &String| links.iter().any(|l| l.instance == *id);
        if !self.selected.as_ref().is_some_and(on_it) {
            self.selected = links.first().map(|l| l.instance.clone());
        }
        self.side = if links.is_empty() {
            Side::Library
        } else {
            Side::Edit
        };
        self.sync_panel(window, cx);
        cx.notify();
    }

    /// Opens an action in the editor; the board shows a key it is on, if there is one here.
    fn select_instance(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id.to_owned());
        self.side = Side::Edit;
        self.placing = None;
        self.notice = None;
        let control = self.selected_control.take().filter(|control| {
            let links = self.links_on(control, cx);
            links.iter().any(|l| l.instance == id)
        });
        self.control_selected(control, cx);
        self.sync_panel(window, cx);
    }

    fn delete_instance(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| remove_instance(doc, id));
        });
        self.side = Side::Library;
    }

    // ---- placing

    /// The name of the selected control if nothing is on it: what is chosen goes there.
    fn empty_target(&self, cx: &App) -> Option<String> {
        let control = self.selected_control.as_ref()?;
        let empty = self.links_on(control, cx).is_empty();
        let label = || self.control(control).map(|c| c.label.to_string());
        empty.then(label).flatten()
    }

    /// An entry of the library was chosen: it goes on the empty key that is selected, or
    /// waits for a key. Again: it does not wait any more.
    fn choose(&mut self, action: String, window: &mut Window, cx: &mut Context<Self>) {
        let placing = Placing::New { action };
        if self.placing.as_ref() == Some(&placing) {
            self.placing = None;
            cx.notify();
        } else if let Some(control) = self.selected_control.clone()
            && self.empty_target(cx).is_some()
        {
            self.put(placing, &control, window, cx);
        } else {
            self.arm(placing, window, cx);
        }
    }

    /// Lets the user choose the key: with the mouse, or with the arrow keys and Enter.
    fn arm(&mut self, placing: Placing, window: &mut Window, cx: &mut Context<Self>) {
        // From the list or the pages below, the board may be out of view.
        if !matches!(placing, Placing::Move { .. }) {
            self.scroll.board.set_offset(point(px(0.), px(0.)));
        }
        self.placing = Some(placing);
        self.notice = None;
        if let Some(board) = self.boards.first() {
            let keys = board.keys.clone();
            keys.update(cx, |keys, cx| keys.focus(window, cx));
        }
        cx.notify();
    }

    fn disarm(&mut self, cx: &mut Context<Self>) {
        self.placing = None;
        self.notice = None;
        cx.notify();
    }

    /// Over the board: a message of the window would lie on the tabs of the side panel.
    fn say(&mut self, warning: bool, text: String, cx: &mut Context<Self>) {
        self.notice = Some((warning, text));
        cx.notify();
    }

    fn put(
        &mut self,
        placing: Placing,
        control: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.placing = None;
        self.notice = None;
        cx.notify();
        let Some(device) = self.device.clone() else {
            return;
        };
        let (action, instance, slot) = match placing {
            Placing::Move { control: from } => return self.swap(&from, control, window, cx),
            Placing::New { action } => (action, None, None),
            Placing::Existing { instance, slot } => {
                let doc = self.state.actions.read(cx).draft();
                let Some(action) = doc.instance(&instance).map(|i| i.action.clone()) else {
                    return;
                };
                (action, Some(instance), slot)
            }
        };
        let before = self.links_on(control, cx);
        let request = AutolinkRequest {
            action,
            device,
            control: control.to_owned(),
            instance,
            slot,
            page: self.page(),
        };
        let label = self
            .control(control)
            .map_or_else(|| control.to_owned(), |c| c.label.to_string());
        let placed = self
            .state
            .actions
            .update(cx, |store, cx| store.place(&request, cx));
        let proposal = match placed {
            Ok(proposal) => proposal,
            Err(e) => return self.say(true, e, cx),
        };
        let store = self.state.actions.read(cx);
        let ty = store.type_of(&request.action);
        if proposal.links.is_empty() {
            let name = type_name(&request.action, ty);
            let needs = ty.map(needs).unwrap_or_default();
            return self.say(true, format!("{name} does not fit on {label}. {needs}"), cx);
        }
        // Two actions on the same press both run, which is rarely meant.
        let names = store.names(cx);
        let mut others: Vec<String> = Vec::new();
        for old in &before {
            let same = |new: &Link| {
                new.part == old.part && new.effective_gesture() == old.effective_gesture()
            };
            let both = old.part.is_input()
                && old.instance != proposal.instance.id
                && proposal.links.iter().any(same);
            let name = names.instance(&old.instance);
            if both && !others.contains(&name) {
                others.push(name);
            }
        }
        if !others.is_empty() {
            let text = format!(
                "{label} now does both: {} and {}. Take off the one you do not want in the panel.",
                others.join(", "),
                names.instance(&proposal.instance.id)
            );
            self.say(false, text, cx);
        }
        self.selected = Some(proposal.instance.id);
        self.side = Side::Edit;
        self.control_selected(Some(control.to_owned()), cx);
        self.sync_panel(window, cx);
    }

    fn swap(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(device), Some(a), Some(b)) = (
            self.device.clone(),
            self.control(from).cloned(),
            self.control(to).cloned(),
        ) else {
            return;
        };
        if from == to {
            return;
        }
        let page = self.page();
        let moved = self.state.actions.update(cx, |store, cx| {
            let types = store.types().clone();
            store.edit(cx, |doc| {
                swap_controls(doc, &types, &device, page.as_deref(), &a, &b)
            })
        });
        if let Err(link) = moved {
            let store = self.state.actions.read(cx);
            let names = store.names(cx);
            let other = if link.control == from { &b } else { &a };
            let text = format!(
                "Nothing was moved: “{}” of {} does not go with {}, which {}.",
                names.port(&link),
                names.instance(&link.instance),
                other.label,
                match (other.get(link.part), link.part) {
                    (None, PartKind::Press) => "cannot be pressed".to_owned(),
                    (None, PartKind::Turn) => "cannot be turned".to_owned(),
                    (None, PartKind::Touch) => "cannot be touched".to_owned(),
                    (None, part) => format!("has no {}", part_label(part).to_lowercase()),
                    (Some(_), part) => format!("has another {}", part_label(part).to_lowercase()),
                }
            );
            self.say(true, text, cx);
            return;
        }
        self.control_selected(Some(to.to_owned()), cx);
        self.control_pressed(to, window, cx);
    }

    /// Makes the action that waits, on no key.
    fn add_unplaced(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Placing::New { action }) = self.placing.take() else {
            return;
        };
        let id = self.state.actions.update(cx, |store, cx| {
            let ty = store.type_of(&action).cloned();
            store.edit(cx, |doc| add_instance(doc, &action, ty.as_ref()))
        });
        self.select_instance(&id, window, cx);
    }

    /// Takes one action off a key; the action stays if it is linked elsewhere.
    fn take_off(&mut self, control: &str, instance: &str, cx: &mut Context<Self>) {
        self.notice = None;
        let links = self.links_on(control, cx);
        self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| {
                for link in links.iter().filter(|l| l.instance == instance) {
                    remove_link(doc, link);
                }
                // Without a name or settings there is nothing to keep.
                let used = doc.links_of(instance).next().is_some();
                let bare = instance_mut(doc, instance)
                    .is_some_and(|i| i.name.is_none() && i.settings.is_null());
                if !used && bare {
                    remove_instance(doc, instance);
                }
            });
        });
    }

    fn show_on_device(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let call = self.state.client(cx).actions_page(device, page);
        cx.spawn_in(window, async move |_, cx| {
            if let Err(e) = call.await {
                let _ = cx.update(|_, cx| notify_error(&e, cx));
            }
        })
        .detach();
    }

    // ---- drawing

    fn render_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let devices = self.devices(cx);
        let this = cx.weak_entity();
        let state = self.state.clone();
        let device = menu(
            "actions-device",
            "Device",
            &self.device,
            devices.into_iter().map(|(id, n)| (Some(id), n)).collect(),
            false,
            move |device, _, cx| state.navigate(Route::Actions { device }, cx),
        );
        let store = self.state.actions.read(cx);
        let id = self.device.as_ref();
        let pages = id.map_or(&[][..], |d| pages_of(store.draft(), d));
        let shown = id.and_then(|d| store.saved().current_page(d));
        let page = self.page();
        let can_show = page.as_ref().is_some_and(|page| {
            let saved = id.map_or(&[][..], |d| pages_of(store.saved(), d));
            Some(page.as_str()) != shown && saved.contains(page)
        });
        let mut options: Vec<(Option<String>, SharedString)> = Vec::new();
        for name in pages {
            let label = if Some(name.as_str()) == shown {
                format!("{name} (shown now)").into()
            } else {
                name.clone().into()
            };
            options.push((Some(name.clone()), label));
        }
        options.push((None, "Only what is on every page".into()));
        let picker = (!pages.is_empty()).then(|| {
            menu(
                "actions-page-choice",
                "Page",
                &page,
                options,
                false,
                move |page, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(device) = this.device.clone() {
                            this.pages.insert(device, page);
                        }
                        if matches!(this.placing, Some(Placing::Move { .. })) {
                            this.placing = None;
                        }
                        cx.notify();
                    });
                },
            )
        });
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(device)
            .children(picker)
            .when(can_show, |this| {
                let page = page.unwrap_or_default();
                this.child(
                    Button::new("show-page")
                        .ghost()
                        .small()
                        .icon(IconName::Eye)
                        .label("Show on device")
                        .tooltip("The device goes to this page now")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_on_device(&page, window, cx);
                        })),
                )
            })
    }

    /// What came of placing or moving something, until the next thing is done.
    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (warning, text) = self.notice.clone()?;
        let theme = cx.theme();
        let (icon, color) = match warning {
            true => (IconName::TriangleAlert, theme.warning),
            false => (IconName::Info, theme.info),
        };
        let notice = h_flex()
            .id("notice")
            .test_support()
            .role(Role::Status)
            .aria_label(text.clone())
            .gap_2()
            .px_4()
            .py_1p5()
            .bg(color.opacity(0.1))
            .border_b_1()
            .border_color(color)
            .child(Icon::new(icon).size_4().flex_shrink_0().text_color(color))
            .child(div().flex_1().min_w_0().text_sm().child(text))
            .child(
                Button::new("notice-close")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("Close")
                    .accessibility_label("Close the message")
                    .on_click(cx.listener(|this, _, _, cx| this.disarm(cx))),
            );
        Some(notice.into_any_element())
    }

    /// Over the board while something waits for a key.
    fn render_placing(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.state.actions.read(cx);
        let names = store.names(cx);
        let placing = self.placing.as_ref()?;
        let text = match placing {
            Placing::New { action } => {
                let name = type_name(action, store.type_of(action));
                format!("Choose a key for “{name}”.")
            }
            Placing::Existing { instance, .. } => {
                format!("Choose a key for “{}”.", names.instance(instance))
            }
            Placing::Move { control } => {
                let label = self.control(control).map(|c| c.label.to_string());
                format!(
                    "Choose where {} goes. What is there comes here.",
                    label.unwrap_or_default()
                )
            }
        };
        let is_new = matches!(placing, Placing::New { .. });
        let theme = cx.theme();
        let banner = h_flex()
            .id("placing")
            .test_support()
            .role(Role::Status)
            .aria_label(text.clone())
            .gap_2()
            .px_4()
            .py_1p5()
            .bg(theme.primary.opacity(0.15))
            .border_b_1()
            .border_color(theme.primary)
            .child(div().flex_1().min_w_0().text_sm().child(text))
            .when(is_new, |this| {
                this.child(
                    Button::new("add-unplaced")
                        .ghost()
                        .small()
                        .label("Add it without a key")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_unplaced(window, cx);
                        })),
                )
            })
            .child(
                Button::new("placing-cancel")
                    .outline()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.disarm(cx))),
            );
        Some(banner.into_any_element())
    }

    /// The selected key: what it can do, and what is on it.
    fn render_control(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let control = self.control(self.selected_control.as_ref()?)?;
        let parts: Vec<String> = (control.parts.iter())
            .map(|part| {
                let label = part_label(part.kind());
                match part_caps(part) {
                    caps if caps.is_empty() => label.to_owned(),
                    caps => format!("{label} ({caps})"),
                }
            })
            .collect();
        let links = self.links_on(&control.id, cx);
        let store = self.state.actions.read(cx);
        let names = store.names(cx);
        let mut on_it: Vec<(String, String, Vec<String>)> = Vec::new();
        for link in &links {
            let how = names.gesture(link);
            match on_it.iter_mut().find(|(id, ..)| *id == link.instance) {
                Some((_, _, hows)) if hows.contains(&how) => {}
                Some((_, _, hows)) => hows.push(how),
                None => {
                    let name = names.instance(&link.instance);
                    on_it.push((link.instance.clone(), name, vec![how]));
                }
            }
        }
        let id = control.id.clone();
        let theme = cx.theme();
        let marked = theme.primary.opacity(0.15);
        let rows: Vec<_> = on_it
            .into_iter()
            .enumerate()
            .map(|(i, (instance, name, hows))| {
                let selected = self.selected.as_ref() == Some(&instance);
                let (open, off, control) = (instance.clone(), instance, id.clone());
                h_flex()
                    .gap_1()
                    .rounded(cx.theme().radius)
                    .when(selected, |this| this.bg(marked))
                    .child(pressable(
                        div()
                            .id(("on-key", i))
                            .test_support()
                            .cursor_pointer()
                            .aria_label(format!("Edit {name}"))
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .rounded(cx.theme().radius)
                            .border_1()
                            .border_color(gpui_kit::transparent_black())
                            .text_sm()
                            .truncate()
                            .child(name.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_instance(&open, window, cx);
                            })),
                        cx,
                    ))
                    .child(muted(hows.join(", "), cx).text_xs())
                    .child(
                        Button::new(("take-off", i))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Take it off this key")
                            .accessibility_label(format!("Take {name} off this key"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.take_off(&control, &off, cx);
                            })),
                    )
            })
            .collect();
        let empty = rows.is_empty();
        let from = control.id.clone();
        let label = control.label.to_string();
        Some(
            v_flex()
                .id("control-panel")
                .test_support()
                .role(Role::Group)
                .aria_label(label.clone())
                .gap_1()
                .pb_3()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().font_semibold().child(label))
                        .when(!empty, |this| {
                            this.child(
                                Button::new("control-move")
                                    .outline()
                                    .xsmall()
                                    .label("Move")
                                    .tooltip("Choose the key it goes to, or drag it there")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let control = from.clone();
                                        this.arm(Placing::Move { control }, window, cx);
                                    })),
                            )
                        }),
                )
                .child(muted(parts.join(", "), cx).text_xs())
                .children(rows)
                .when(empty, |this| {
                    this.child(muted(
                        "Nothing is on it. Choose an action in the library.",
                        cx,
                    ))
                })
                .into_any_element(),
        )
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> Div {
        let nothing = self.panel.is_none() && self.selected_control.is_none();
        v_flex()
            .gap_3()
            .children(self.render_control(cx))
            .children(self.panel.clone())
            .when(nothing, |this| {
                let text = "Choose a key with an action on it, or an action from the list.";
                this.child(
                    div()
                        .id("editor-empty")
                        .test_support()
                        .child(muted(text, cx)),
                )
            })
    }

    /// The library or the editor, with tabs to change between them.
    fn render_side(&mut self, cx: &mut Context<Self>) -> Div {
        let content = match self.side {
            Side::Library => self.render_library(cx).into_any_element(),
            Side::Edit => self.render_editor(cx).into_any_element(),
        };
        let tabs = TabBar::new("side-tabs")
            .segmented()
            .small()
            .selected_index(self.side as usize)
            .child(Tab::new().label("Library"))
            .child(Tab::new().label("Edit"))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                this.side = if *i == 0 { Side::Library } else { Side::Edit };
                cx.notify();
            }));
        let id = match self.side {
            Side::Library => "library-scroll",
            Side::Edit => "editor-scroll",
        };
        let handle = match self.side {
            Side::Library => &self.scroll.library,
            Side::Edit => &self.scroll.editor,
        };
        v_flex()
            .size_full()
            .min_h_0()
            .child(div().px_3().pt_3().pb_2().child(tabs))
            .child(scroll_area(id, handle, div().px_3().pb_6().child(content)))
    }

    fn render_board_area(&mut self, cx: &mut Context<Self>) -> Div {
        let toolbar = self.render_toolbar(cx);
        let route = self.state.store.read(cx).route().clone();
        let missing = match route {
            Route::Actions { device: Some(id) } if Some(&id) != self.device.as_ref() => {
                let store = self.state.actions.read(cx);
                let name = store.names(cx).device(&id);
                Some(format!(
                    "{name} has no keys for actions, or is not in use now. This is another device."
                ))
            }
            _ => None,
        };
        let boards = self.render_boards(cx);
        let overview = self.render_overview(cx);
        let pages = self.render_pages(cx);
        let timing = self.render_timing(cx);
        let none = self.device.is_none().then(|| {
            let text = "No device in use has keys or dials for actions. Connect one, and choose \
                        “Manage” on its page.";
            div()
                .id("no-controls")
                .test_support()
                .child(muted(text, cx))
        });
        let some = self.device.is_some();
        let content = v_flex()
            .gap_4()
            .p_6()
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_x_4()
                    .gap_y_2()
                    .child(div().text_2xl().font_semibold().child("Actions"))
                    .when(some, |this| this.child(toolbar)),
            )
            .when(some, |this| {
                this.children(missing.map(|text| muted(text, cx)))
                    .child(boards)
            })
            .children(none)
            .child(overview)
            .children(pages)
            .child(timing);
        scroll_area("actions-page", &self.scroll.board, content)
    }
}

/// What an action needs of a key, as a sentence.
fn needs(ty: &ActionType) -> String {
    let groups = ty.slot_groups.iter().flat_map(|g| &g.ports);
    let ports: Vec<_> = ty.ports.iter().chain(groups).collect();
    let needed = |kind| ports.iter().any(|p| p.kind == kind && !p.optional);
    match (needed(PortKind::Input), needed(PortKind::Screen)) {
        (true, _) => {
            let turns = |p: &&&ogm_protocol::actions::Port| {
                let of = |a: &String| a.starts_with("dial:");
                p.kind == PortKind::Input && !p.optional && p.attrs.iter().all(of)
            };
            if ports.iter().any(|p| turns(&p)) {
                "It needs a dial.".into()
            } else {
                "It needs something to press.".into()
            }
        }
        (false, true) => {
            let mut sizes = ports.iter().filter_map(|p| p.min_size());
            match sizes.next() {
                Some((w, h)) => format!("It needs a screen of at least {w} × {h}."),
                None => "It needs a screen.".into(),
            }
        }
        _ => "It needs a light.".into(),
    }
}

impl Render for ActionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.state.actions.read(cx);
        if !store.is_ready() {
            let content = match store.load_error() {
                Some(e) => v_flex()
                    .id("actions-error")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(e.to_owned())
                    .gap_3()
                    .items_start()
                    .child(div().child("The actions could not be read."))
                    .child(muted(plain_text(e), cx))
                    .child(
                        Button::new("actions-retry")
                            .outline()
                            .label("Try again")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.actions.update(cx, |store, cx| store.load(cx));
                            })),
                    )
                    .into_any_element(),
                None => loading("actions-loading").into_any_element(),
            };
            return div().size_full().p_6().child(content).into_any_element();
        }
        let width = window.viewport_size().width;
        let border = cx.theme().border;
        let placing = (self.render_placing(cx)).or_else(|| self.render_notice(cx));
        let board = self.render_board_area(cx);
        let center = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .children(placing)
            .child(board);
        let middle = div().flex().flex_1().w_full().min_h_0();
        let middle = if width >= WIDE {
            let library = self.render_library(cx).into_any_element();
            let editor = self.render_editor(cx);
            let column = |id, handle: &ScrollHandle, content: AnyElement| {
                let content = div().p_4().child(content);
                v_flex()
                    .h_full()
                    .flex_none()
                    .border_color(border)
                    .child(scroll_area(id, handle, content))
            };
            middle
                .child(
                    column("library-scroll", &self.scroll.library, library)
                        .w(px(310.))
                        .border_r_1(),
                )
                .child(center)
                .child(
                    column(
                        "editor-scroll",
                        &self.scroll.editor,
                        editor.into_any_element(),
                    )
                    .w(px(400.))
                    .border_l_1(),
                )
        } else if width >= NARROW {
            let side = self.render_side(cx);
            let side = side
                .w(px(350.))
                .flex_none()
                .border_l_1()
                .border_color(border);
            middle.child(center).child(side)
        } else {
            let side = self.render_side(cx);
            let side = side
                .h(relative(0.44))
                .flex_none()
                .border_t_1()
                .border_color(border);
            middle.flex_col().child(center).child(side)
        };
        v_flex()
            .id("actions")
            .size_full()
            .min_h_0()
            // Before the board, which would give up its selection.
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape"
                    && (this.placing.is_some() || this.notice.is_some())
                    && !cx.has_active_drag()
                {
                    this.disarm(cx);
                    cx.stop_propagation();
                }
            }))
            .child(middle)
            .children(self.render_notices(cx))
            .into_any_element()
    }
}
