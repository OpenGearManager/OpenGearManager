// SPDX-License-Identifier: MIT
//! A device of a channel in its panel: on or off, volume, effects. And the button that adds
//! one.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Role, SharedString, Subscription, TestSupportExt as _,
    Window, div, px,
};
use ogm_mixer_model::model::{Channel, Direction, Effect, Eq, Layout, Route, Surround};

use super::effects::EffectRows;
use super::parts::{
    LiveEvent, LiveInput, LiveSlider, Place, ask, device_name, error_line, field_error, percent,
};
use super::strips::{route_index, route_slider};
use crate::mixer_store::MixerStore;
use crate::model::eq::flat_eq;
use crate::model::mixer::{
    add_route, first_hrir, is_eq, is_surround, remove_route, set_layout, update_effects,
};
use crate::state::AppState;
use crate::ui::{cut, muted};

/// A flat equalizer first in the list, unless there is one.
pub fn add_eq(effects: &mut Vec<Effect>) {
    if !effects.iter().any(is_eq) {
        let eq: Eq = flat_eq();
        effects.insert(0, Effect::Eq(eq));
    }
}

pub struct RouteEditor {
    state: AppState,
    place: Place,
    device: String,
    volume: LiveSlider,
    effects: EffectRows,
    /// No file for surround was found, so the user is asked for one.
    file: Option<(Entity<LiveInput>, Subscription)>,
}

impl RouteEditor {
    pub fn new(
        channel: &Channel,
        route: &Route,
        state: &AppState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&state.mixer, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        })
        .detach();
        let device = route.device.clone();
        let place = Place {
            channel: channel.id.clone(),
            device: Some(device.clone()),
        };
        let on = state.mixer.read(cx).route_label(route).to_owned();
        let label = format!("Equalizer of {} on {on}", channel.name);
        let this = Self {
            volume: route_slider(channel.id.clone(), device.clone(), state, cx),
            effects: EffectRows::new(&state.mixer, place.clone(), label),
            state: state.clone(),
            place,
            device,
            file: None,
        };
        this.sync(window, cx);
        this
    }

    fn found<'a>(&self, mixer: &'a MixerStore) -> Option<(&'a Channel, usize, &'a Route)> {
        let index = route_index(mixer, &self.place.channel, &self.device)?;
        let channel = mixer.channel(&self.place.channel)?;
        Some((channel, index, &channel.routes[index]))
    }

    fn sync(&self, window: &mut Window, cx: &mut Context<Self>) {
        let volume = self.found(self.state.mixer.read(cx));
        if let Some(volume) = volume.map(|(_, _, r)| r.volume) {
            self.volume.show(volume * 100., window, cx);
        }
    }

    fn edit_effects(&self, change: impl Fn(&mut Vec<Effect>) + 'static, cx: &mut Context<Self>) {
        let place = self.place.clone();
        let edit = move |d: &mut _| {
            update_effects(d, &place.channel, place.device.as_deref(), &change);
        };
        (self.state.mixer)
            .update(cx, |m, cx| m.edit(edit, cx))
            .detach();
    }

    // ---- surround

    fn want_surround(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.found(self.state.mixer.read(cx));
        if found.is_none_or(|(c, _, _)| c.layout != Layout::Stereo) {
            return self.start_surround(window, cx);
        }
        let this = cx.weak_entity();
        ask(
            "Change this channel to 7.1?".into(),
            "Virtual surround places the speakers of a 5.1 or 7.1 channel around you, and this \
             channel is stereo. With 7.1 games can send their surround sound; some only notice \
             after a restart. The channel is created anew, so its sound stops for a moment."
                .into(),
            "Change and add",
            false,
            move |window, cx| {
                let _ = this.update(cx, |this, cx| this.start_surround(window, cx));
            },
            window,
            cx,
        );
    }

    fn start_surround(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = first_hrir(self.state.mixer.read(cx).hrirs()).map(str::to_owned);
        if let Some(file) = first {
            return self.add_surround(file, cx);
        }
        let input = cx.new(|cx| {
            LiveInput::new(
                "Surround file",
                "/usr/share/libmysofa/default.sofa",
                window,
                cx,
            )
            .mono()
        });
        let events = cx.subscribe(&input, |this, _, event, cx| {
            if let LiveEvent::Commit(path) = event
                && !path.trim().is_empty()
            {
                this.add_surround(path.trim().to_owned(), cx);
            }
        });
        let focus = input.clone();
        window.defer(cx, move |window, cx| {
            focus.update(cx, |input, cx| input.focus(window, cx));
        });
        self.file = Some((input, events));
        cx.notify();
    }

    /// Together with the layout it needs, if the channel does not have one.
    fn add_surround(&mut self, hrir: String, cx: &mut Context<Self>) {
        self.file = None;
        let place = self.place.clone();
        let edit = move |d: &mut _| {
            let d: &mut ogm_mixer_model::model::Document = d;
            let id = &place.channel;
            if d.channel(id).is_some_and(|c| c.layout == Layout::Stereo) {
                set_layout(d, id, Layout::Surround71);
            }
            update_effects(d, id, place.device.as_deref(), |list| {
                if !list.iter().any(is_surround) {
                    list.push(Effect::Surround(Surround {
                        enabled: true,
                        hrir: hrir.clone(),
                        gain_db: 0.,
                    }));
                }
            });
        };
        (self.state.mixer)
            .update(cx, |m, cx| m.edit(edit, cx))
            .detach();
        cx.notify();
    }

    fn head(&self, r: &Route, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mixer = self.state.mixer.read(cx);
        let label = SharedString::from(mixer.route_label(r).to_owned());
        let absent = mixer.route_device(r).is_none();
        let tuned = !r.effects.is_empty();
        h_flex()
            .gap_2p5()
            .child(
                Switch::new("route-on")
                    .checked(r.enabled)
                    .accessibility_label(format!("{label} on"))
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        let (on, id) = (*on, this.place.channel.clone());
                        (this.state.mixer)
                            .update(cx, |m, cx| m.set_route_enabled(&id, index, on, cx));
                    })),
            )
            .child(cut(label.clone()).flex_1().text_sm().font_medium())
            .when(absent, |this| {
                this.child(Tag::warning().outline().small().child("Not connected"))
            })
            .child(
                Button::new("remove-route")
                    .ghost()
                    .small()
                    .icon(IconName::Trash)
                    .accessibility_label(format!("Remove {label}"))
                    .tooltip("Remove from this channel")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let (id, device) = (this.place.channel.clone(), this.device.clone());
                        let mixer = this.state.mixer.clone();
                        let remove = move |_: &mut Window, cx: &mut App| {
                            let (id, device) = (id.clone(), device.clone());
                            let edit = move |d: &mut _| remove_route(d, &id, &device);
                            mixer.update(cx, |m, cx| m.edit(edit, cx)).detach();
                        };
                        // Without effects there is nothing to lose.
                        if !tuned {
                            return remove(window, cx);
                        }
                        let title = format!("Remove {label}?");
                        let text = "Its effects on this channel are removed too.".to_owned();
                        ask(title, text, "Remove", true, remove, window, cx);
                    })),
            )
    }

    fn add_buttons(&self, c: &Channel, r: &Route, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shared = c.effects.iter().any(is_surround);
        let surround =
            c.direction == Direction::Output && !shared && !r.effects.iter().any(is_surround);
        let eq = !r.effects.iter().any(is_eq);
        let surround = surround.then(|| {
            Button::new("add-surround")
                .outline()
                .small()
                .icon(IconName::Plus)
                .label("Virtual surround")
                .tooltip("For headphones: hear speakers around you")
                .on_click(cx.listener(|this, _, window, cx| this.want_surround(window, cx)))
        });
        let eq = eq.then(|| {
            Button::new("add-route-eq")
                .outline()
                .small()
                .icon(IconName::Plus)
                .label("Equalizer for this device")
                .on_click(cx.listener(|this, _, _, cx| this.edit_effects(add_eq, cx)))
        });
        (surround.is_some() || eq.is_some()).then(|| {
            h_flex()
                .flex_wrap()
                .gap_2()
                .children(surround)
                .children(eq)
                .into_any_element()
        })
    }
}

impl Render for RouteEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mixer = self.state.mixer.read(cx);
        let Some((c, index, r)) = self.found(mixer) else {
            return div().into_any_element();
        };
        let (c, r) = (c.clone(), r.clone());
        let label = SharedString::from(mixer.route_label(&r).to_owned());
        let error = mixer.route_error(&c.id, &r).map(super::parts::capital);
        let place = mixer
            .document()
            .and_then(|d| d.channels.iter().position(|x| x.id == c.id));
        let path = format!("channels[{}].routes[{index}]", place.unwrap_or_default());
        let refused = field_error(&path, mixer, cx);
        let effects = self.effects.show(|_| true, window, cx);
        let slider = self.volume.slider(format!("{} volume on {label}", c.name));
        let file = self.file.as_ref().map(|(input, _)| {
            v_flex().gap_1().child(input.clone()).child(
                muted(
                    "No surround file was found here. Give the full path of a .sofa or HeSuVi \
                     .wav file, then press Enter.",
                    cx,
                )
                .text_xs(),
            )
        });
        v_flex()
            .id(SharedString::from(format!("route-{}", self.device)))
            .test_support()
            .role(Role::Group)
            .aria_label(label)
            .gap_2p5()
            .p_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(self.head(&r, index, cx))
            .children(error.map(|text| error_line("route-error", text, cx)))
            .child(
                h_flex()
                    .gap_3()
                    .child(div().flex_1().min_w(px(96.)).px_2().child(slider))
                    .child(div().w_12().text_right().text_sm().child(percent(r.volume))),
            )
            .children(effects)
            .children(self.add_buttons(&c, &r, cx))
            .children(file)
            .children(refused)
            .into_any_element()
    }
}

/// A button with the devices the channel does not have yet. `listen`: outputs to hear an
/// input channel on. `None`: it has them all.
pub fn add_route_button(
    c: &Channel,
    listen: bool,
    state: &AppState,
    cx: &App,
) -> Option<AnyElement> {
    let mixer = state.mixer.read(cx);
    let direction = if listen {
        Direction::Output
    } else {
        c.direction
    };
    let free: Vec<_> = (mixer.devices(direction))
        .filter(|d| c.routes.iter().all(|r| r.device != d.name))
        .cloned()
        .collect();
    if free.is_empty() {
        return None;
    }
    let (id, label) = if listen {
        ("add-listen", "Listen on…")
    } else {
        ("add-route", "Add a device")
    };
    let (mixer, channel) = (state.mixer.clone(), c.id.clone());
    let button = Button::new(id)
        .outline()
        .icon(IconName::Plus)
        .label(label)
        .dropdown_menu(move |menu, _, _| {
            free.iter().fold(menu, |menu, device| {
                let name = if device.description.is_empty() {
                    &device.name
                } else {
                    &device.description
                };
                let (mixer, channel, name) = (mixer.clone(), channel.clone(), name.clone());
                let node = device.name.clone();
                menu.item(
                    PopupMenuItem::new(device_name(device)).on_click(move |_, _, cx| {
                        let (id, node, name) = (channel.clone(), node.clone(), name.clone());
                        let edit = move |d: &mut _| add_route(d, &id, &node, &name, listen);
                        mixer.update(cx, |m, cx| m.edit(edit, cx)).detach();
                    }),
                )
            })
        });
    Some(h_flex().child(button).into_any_element())
}
