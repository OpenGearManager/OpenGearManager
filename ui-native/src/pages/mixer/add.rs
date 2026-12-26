// SPDX-License-Identifier: MIT
//! The dialog for a new channel.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, SharedString, Task, TestSupportExt as _, Window, px};
use ogm_mixer_model::backend::Device;
use ogm_mixer_model::model::{Direction, Layout};

use super::parts::{Choice, capital, device_name, error_line, labelled};
use super::show_channel;
use crate::model::mixer::{LAYOUTS, add_channel, layout_label, new_channel, usual_device};
use crate::state::AppState;
use crate::ui::muted;

pub fn add_channel_dialog(
    state: &AppState,
    direction: Direction,
    window: &mut Window,
    cx: &mut App,
) {
    let form = cx.new(|cx| AddChannel::new(state, direction, window, cx));
    let title = match direction {
        Direction::Output => "Add an output channel",
        Direction::Input => "Add an input channel",
    };
    let name = form.read(cx).name.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title)
            .w(px(440.))
            // Enter adds, and the form closes when that worked.
            .on_ok(|_, _, _| false)
            .child(form.clone())
    });
    name.update(cx, |name, cx| name.focus(window, cx));
}

struct AddChannel {
    state: AppState,
    direction: Direction,
    name: Entity<InputState>,
    layout: Layout,
    /// `None`: the usual one; an empty name: none.
    device: Option<String>,
    /// Where the channel would be in the document: errors are about this place.
    path: Option<String>,
    adding: Option<Task<()>>,
}

impl AddChannel {
    fn new(
        state: &AppState,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let example = match direction {
            Direction::Output => "Movies",
            Direction::Input => "Stream microphone",
        };
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(example));
        cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.add(window, cx),
            InputEvent::Change => {
                this.path = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        cx.observe(&state.mixer, |_, _, cx| cx.notify()).detach();
        Self {
            state: state.clone(),
            direction,
            name,
            layout: Layout::Stereo,
            device: None,
            path: None,
            adding: None,
        }
    }

    fn devices(&self, cx: &App) -> Vec<Device> {
        let mixer = self.state.mixer.read(cx);
        mixer.devices(self.direction).cloned().collect()
    }

    fn device(&self, devices: &[Device], cx: &App) -> Option<Device> {
        match &self.device {
            Some(name) => devices.iter().find(|d| d.name == *name).cloned(),
            None => {
                let mixer = self.state.mixer.read(cx);
                usual_device(mixer.document()?, self.direction, devices).cloned()
            }
        }
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() || self.adding.is_some() {
            return;
        }
        let devices = self.devices(cx);
        let device = self.device(&devices, cx);
        let Some(d) = self.state.mixer.read(cx).document().cloned() else {
            return;
        };
        let channel = new_channel(&d, &name, self.direction, self.layout, device.as_ref());
        self.path = Some(format!("channels[{}]", d.channels.len()));
        let id = channel.id.clone();
        let done = self.state.mixer.update(cx, |m, cx| {
            m.edit(move |d| add_channel(d, channel.clone()), cx)
        });
        self.adding = Some(cx.spawn_in(window, async move |this, cx| {
            let added = done.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.adding = None;
                cx.notify();
                if added {
                    window.close_dialog(cx);
                    show_channel(&this.state, Some(id), cx);
                }
            });
        }));
        cx.notify();
    }
}

impl Render for AddChannel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let devices = self.devices(cx);
        let device = self.device(&devices, cx).map_or(String::new(), |d| d.name);
        let options: Vec<(String, SharedString)> = (devices.iter())
            .map(|d| (d.name.clone(), device_name(d).into()))
            .chain([(String::new(), "None for now".into())])
            .collect();
        let this = cx.weak_entity();
        let pick_device = move |name: String, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.device = Some(name);
                cx.notify();
            });
        };
        let this = cx.weak_entity();
        let pick_layout = move |layout: Layout, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.layout = layout;
                cx.notify();
            });
        };
        let error = self.path.as_ref().filter(|_| self.adding.is_none());
        let error = error.and_then(|path| self.state.mixer.read(cx).error_at(path));
        let error = error.map(capital);
        let empty = self.name.read(cx).value().trim().is_empty();
        let layouts = LAYOUTS.map(|l| (l, layout_label(l).into())).to_vec();
        let (on, about) = match self.direction {
            Direction::Output => (
                "Plays on",
                "Programs see it as an output device. More devices, an equalizer and the rest \
                 can be set afterwards.",
            ),
            Direction::Input => (
                "Records",
                "Programs see it as a microphone. The rest can be set afterwards.",
            ),
        };
        v_flex()
            .id("add-channel")
            .test_support()
            .gap_3()
            .child(muted(about, cx))
            .child(labelled(
                "Name",
                Input::new(&self.name).id("channel-name").aria_label("Name"),
                cx,
            ))
            .children(error.map(|text| error_line("add-error", text, cx)))
            .child(labelled(
                "Layout",
                Choice::new(
                    "new-layout",
                    "Layout",
                    Some(self.layout),
                    layouts,
                    pick_layout,
                ),
                cx,
            ))
            .child(labelled(
                on,
                Choice::new("new-device", on, Some(device), options, pick_device),
                cx,
            ))
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-add")
                            .outline()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("add")
                            .primary()
                            .label("Add")
                            .disabled(empty)
                            .loading(self.adding.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            )
    }
}
