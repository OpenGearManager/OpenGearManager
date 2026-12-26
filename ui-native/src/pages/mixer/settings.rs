// SPDX-License-Identifier: MIT
//! Settings of the mixer as a whole: the balance between two groups of channels, the screen
//! of a base station, the audio server, and the switch to turn it all off.

use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Role, ScrollHandle, SharedString, TestSupportExt as _, Window, div, px,
    relative,
};
use ogm_mixer_model::model::{Channel, Direction, Document};
use ogm_plugin_api::DeviceId;

use super::parts::{Choice, ask, card, channel_icon, error_line, field_error, small_icon};
use crate::mixer_store::NamedDevice;
use crate::model::balance::{Side, dial_position, set_side, side_of};
use crate::state::AppState;
use crate::ui::{cut, muted, scroll_area};

pub struct SettingsView {
    state: AppState,
    scroll: ScrollHandle,
}

impl SettingsView {
    pub fn new(state: &AppState, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state.mixer, |_, _, cx| cx.notify()).detach();
        state
            .mixer
            .update(cx, |mixer, cx| mixer.look_for_accessories(cx));
        Self {
            state: state.clone(),
            scroll: ScrollHandle::default(),
        }
    }

    fn edit(&self, change: impl Fn(&mut Document) + 'static, cx: &mut App) {
        (self.state.mixer)
            .update(cx, |m, cx| m.edit(change, cx))
            .detach();
    }

    /// A choice that calls [`Self::edit`].
    fn choice<T: Clone + PartialEq + 'static>(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        current: T,
        options: Vec<(T, SharedString)>,
        change: impl Fn(&mut Document, &T) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Choice<T> {
        let this = cx.weak_entity();
        Choice::new(id, label, Some(current), options, move |value, _, cx| {
            let change = change.clone();
            let _ = this.update(cx, |this, cx| this.edit(move |d| change(d, &value), cx));
        })
    }

    fn balance(&self, d: &Document, cx: &mut Context<Self>) -> Div {
        let about = "The ChatMix dial of a headset, or the action “Game / chat balance”, makes \
                     one side quieter than the other.";
        let on = d.balance.enabled;
        let card = card("Balance", Some(about), cx).child(
            Switch::new("balance-on")
                .checked(on)
                .label("Balance channels")
                .on_change(cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.edit(move |d| d.balance.enabled = on, cx);
                })),
        );
        if !on {
            return card;
        }
        let mixer = self.state.mixer.read(cx);
        let devices = device_options(mixer.dials(), &d.balance.device, "Any headset with a dial");
        let dial = self.choice(
            "dial",
            "Device with the dial",
            d.balance.device.clone(),
            devices,
            |d, id| d.balance.device.clone_from(id),
            cx,
        );
        let channels = d.channels.iter();
        let channels: Vec<_> = channels
            .filter(|c| c.direction == Direction::Output)
            .map(|c| self.side(d, c, cx))
            .collect();
        card.child(row(muted("Dial", cx), dial))
            .child(
                v_flex()
                    .id("sides")
                    .role(Role::Group)
                    .aria_label("Sides")
                    .gap_2()
                    .when(channels.is_empty(), |this| {
                        this.child(muted("There are no output channels.", cx))
                    })
                    .children(channels),
            )
            .children(field_error("balance", self.state.mixer.read(cx), cx))
            .child(self.dial_now(cx))
    }

    fn side(&self, d: &Document, c: &Channel, cx: &mut Context<Self>) -> Div {
        let sides = vec![
            (Some(Side::Game), "Game side".into()),
            (None, "Neither".into()),
            (Some(Side::Chat), "Chat side".into()),
        ];
        let id = c.id.clone();
        let choice = self.choice(
            format!("side-{id}"),
            format!("Side of {}", c.name),
            side_of(d, &id),
            sides,
            move |d, side| set_side(d, &id, *side),
            cx,
        );
        let name = h_flex()
            .min_w_0()
            .gap_2()
            .text_sm()
            .child(small_icon(channel_icon(c)))
            .child(cut(c.name.clone()));
        row(name, choice)
    }

    /// Where the dial stands now.
    fn dial_now(&self, cx: &App) -> Div {
        let status = self.state.mixer.read(cx).status();
        let Some(b) = status.and_then(|s| s.balance) else {
            return muted("Nobody has turned a dial yet.", cx).text_xs();
        };
        let theme = cx.theme();
        let side = |name: &str, value: u8| {
            div()
                .w_24()
                .flex_shrink_0()
                .text_sm()
                .whitespace_nowrap()
                .child(format!("{name} {value} %"))
        };
        let track = div()
            .relative()
            .flex_1()
            .h(px(6.))
            .rounded_full()
            .bg(theme.muted)
            .child(
                div()
                    .absolute()
                    .left(relative(0.5))
                    .top_0()
                    .bottom_0()
                    .w(px(1.))
                    .bg(theme.foreground.opacity(0.4)),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(dial_position(b) as f32))
                    .top(px(-3.))
                    .ml(px(-6.))
                    .size_3()
                    .rounded_full()
                    .bg(theme.primary),
            );
        div().child(
            h_flex()
                .id("dial-now")
                .test_support()
                .role(Role::Image)
                .aria_label(format!(
                    "Now: game side {} %, chat side {} %",
                    b.game, b.chat
                ))
                .max_w(px(440.))
                .gap_3()
                .child(side("Game", b.game).text_right())
                .child(track)
                .child(side("Chat", b.chat)),
        )
    }

    fn screen(&self, d: &Document, cx: &mut Context<Self>) -> Div {
        let about = "The base station of an Arctis Nova Pro Wireless can show the balance and the \
                     volume of each channel.";
        let mixer = self.state.mixer.read(cx);
        let problem = (mixer.status().and_then(|s| s.screen.as_ref()))
            .and_then(|s| s.error.as_ref())
            .map(|e| format!("Not shown: {}.", e.trim_end_matches('.')));
        let (device, always) = (d.screen.device.clone(), d.screen.always);
        let none = device.is_empty() && mixer.screens().is_empty();
        let devices = device_options(mixer.screens(), &device, "None");
        let chosen = !device.is_empty();
        let choice = self.choice(
            "screen",
            "Device with the screen",
            device,
            devices,
            |d, id| {
                d.screen.device.clone_from(id);
                if id.is_empty() {
                    d.screen.always = false;
                }
            },
            cx,
        );
        let card = card("Screen", Some(about), cx)
            .child(row(muted("Show on", cx), choice))
            .when(none, |this| {
                let text = "No device in use has a screen the mixer can draw on.";
                this.child(muted(text, cx).text_xs())
            });
        let card = if chosen {
            let text = if always {
                "The base station keeps only its status strip at the top."
            } else {
                "Shown for two seconds when the dial, a volume or a mute changes. After that the \
                 base station shows its own screen."
            };
            card.child(
                Switch::new("screen-always")
                    .checked(always)
                    .label("Show all the time")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(move |d| d.screen.always = on, cx);
                    })),
            )
            .child(muted(text, cx).text_xs())
            .children(problem.map(|text| error_line("screen-error", text, cx)))
        } else {
            card
        };
        card.children(field_error("screen", self.state.mixer.read(cx), cx))
    }

    fn server(&self, cx: &App) -> Div {
        let probe = self.state.mixer.read(cx).probe();
        let has = |part: bool, without: &'static str| if part { "Available" } else { without };
        let rows: [(&str, SharedString); 3] = [
            (
                "Server",
                probe
                    .and_then(|p| p.server.clone())
                    .map_or("Not connected".into(), Into::into),
            ),
            (
                "Equalizer and HeSuVi surround",
                has(
                    probe.is_some_and(|p| p.convolver),
                    "PipeWire's built-in filter plugin is missing",
                )
                .into(),
            ),
            (
                "Surround from SOFA files",
                has(
                    probe.is_some_and(|p| p.sofa),
                    "PipeWire's SOFA filter plugin is missing",
                )
                .into(),
            ),
        ];
        card("Audio server", None, cx).children(rows.map(|(name, value)| {
            h_flex()
                .items_start()
                .gap_4()
                .text_sm()
                .child(muted(name.to_owned(), cx).w(px(220.)).flex_shrink_0())
                .child(div().flex_1().min_w_0().child(value))
        }))
    }

    fn turn_off(&self, cx: &App) -> Div {
        let mixer = self.state.mixer.clone();
        let switching = mixer.read(cx).is_switching();
        card("Turn off", Some("Your channels and rules are kept."), cx).child(
            h_flex().child(
                Button::new("turn-off")
                    .outline()
                    .label("Turn off the mixer")
                    .loading(switching)
                    .on_click(move |_, window, cx| {
                        let mixer = mixer.clone();
                        ask(
                            "Turn off the mixer?".into(),
                            "The channels disappear and programs play on the system's default \
                             device again. Your setup comes back when you turn it on."
                                .into(),
                            "Turn off",
                            false,
                            move |_, cx| mixer.update(cx, |m, cx| m.power(false, cx)),
                            window,
                            cx,
                        );
                    }),
            ),
        )
    }
}

/// The devices there are, and the chosen one also if it is not connected.
fn device_options(
    devices: &[NamedDevice],
    chosen: &str,
    none: &'static str,
) -> Vec<(String, SharedString)> {
    let mut list: Vec<(String, SharedString)> = vec![(String::new(), none.into())];
    let id = |id: &DeviceId| id.to_string();
    list.extend(devices.iter().map(|d| (id(&d.id), d.name.clone().into())));
    if list.iter().all(|(id, _)| id != chosen) {
        list.push((chosen.into(), format!("{chosen} (not connected)").into()));
    }
    list
}

/// Name and control, all controls below each other.
fn row(name: impl IntoElement, control: impl IntoElement) -> Div {
    h_flex()
        .gap_3()
        .child(div().w(px(120.)).flex_shrink_0().child(name))
        .child(div().flex_1().min_w_0().max_w(px(320.)).child(control))
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(d) = self.state.mixer.read(cx).document().cloned() else {
            return div().into_any_element();
        };
        v_flex()
            .size_full()
            .child(scroll_area(
                "mixer-settings",
                &self.scroll,
                v_flex()
                    .max_w(px(768.))
                    .gap_4()
                    .px_6()
                    .pb_6()
                    .child(self.balance(&d, cx))
                    .child(self.screen(&d, cx))
                    .child(self.server(cx))
                    .child(self.turn_off(cx)),
            ))
            .into_any_element()
    }
}
