// SPDX-License-Identifier: MIT
//! One channel beside the strips: its devices with their effects, its equalizer, name and
//! look, and the rules that point to it.

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Role, ScrollHandle,
    SharedString, TestSupportExt as _, Window, div, px,
};
use ogm_mixer_model::model::{Channel, Direction, Document, Layout};

use super::effects::EffectRows;
use super::eq::EqEditor;
use super::parts::{
    Choice, LiveEvent, LiveInput, Place, ask, channel_icon, field_error, icon_name, labelled,
    section, small_icon,
};
use super::routes::{RouteEditor, add_eq, add_route_button};
use super::show_channel;
use super::strips::color_of;
use crate::assets::named_icon;
use crate::model::mixer::{
    LAYOUTS, has_surround, is_eq, layout_label, rule_text, set_layout, update_channel,
    update_effects,
};
use crate::route::{MixerView, Route};
use crate::state::AppState;
use crate::ui::{cut, muted, scroll_area};

const ICONS: [&str; 10] = [
    "speaker",
    "gamepad",
    "chat",
    "music",
    "microphone",
    "globe",
    "headset",
    "bell",
    "play",
    "screen",
];

const COLORS: [(&str, &str); 8] = [
    ("Red", "#ef4444"),
    ("Orange", "#f59e0b"),
    ("Green", "#84cc16"),
    ("Emerald", "#10b981"),
    ("Cyan", "#06b6d4"),
    ("Blue", "#3b82f6"),
    ("Purple", "#8b5cf6"),
    ("Pink", "#ec4899"),
];

/// The parts of a channel whose errors are shown here, below `channels[n]`.
pub const SHOWN: [&str; 4] = ["name", "color", "layout", "effects"];

pub struct ChannelPanel {
    state: AppState,
    id: String,
    focus: FocusHandle,
    scroll: ScrollHandle,
    name: Entity<LiveInput>,
    color: Entity<LiveInput>,
    eq: Option<Entity<EqEditor>>,
    /// Effects of the whole channel other than the equalizer.
    effects: EffectRows,
    routes: HashMap<String, Entity<RouteEditor>>,
}

impl Focusable for ChannelPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChannelPanel {
    pub fn new(id: &str, state: &AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&state.mixer, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        })
        .detach();
        state.mixer.update(cx, |mixer, cx| mixer.load_hrirs(cx));
        let name = cx.new(|cx| LiveInput::new("Name", "", window, cx));
        cx.subscribe(&name, |this, _, event, cx| {
            if let LiveEvent::Commit(name) = event {
                let name = name.trim().to_owned();
                this.change(cx, move |c| c.name.clone_from(&name));
            }
        })
        .detach();
        let color = cx.new(|cx| LiveInput::new("Color as #rrggbb", "#rrggbb", window, cx).mono());
        cx.subscribe(&color, |this, _, event, cx| {
            if let LiveEvent::Commit(color) = event {
                let color = Some(color.trim().to_owned()).filter(|c| !c.is_empty());
                this.change(cx, move |c| c.color.clone_from(&color));
            }
        })
        .detach();
        let place = Place {
            channel: id.to_owned(),
            device: None,
        };
        let mut this = Self {
            state: state.clone(),
            id: id.to_owned(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::default(),
            name,
            color,
            eq: None,
            effects: EffectRows::new(&state.mixer, place, String::new()),
            routes: HashMap::new(),
        };
        this.sync(window, cx);
        this
    }

    /// `channels[n]`.
    fn path(&self, d: &Document) -> String {
        let n = d.channels.iter().position(|c| c.id == self.id);
        format!("channels[{}]", n.unwrap_or(d.channels.len()))
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mixer = self.state.mixer.read(cx);
        let Some(d) = mixer.document().cloned() else {
            return;
        };
        let Some(c) = d.channel(&self.id) else {
            return;
        };
        let path = self.path(&d);
        let error = |part: &str| mixer.error_at(&format!("{path}.{part}")).map(str::to_owned);
        let (name_error, color_error) = (error("name"), error("color"));
        self.name.update(cx, |input, cx| {
            input.show(c.name.clone(), name_error.as_deref(), window, cx);
        });
        self.color.update(cx, |input, cx| {
            let color = c.color.clone().unwrap_or_default();
            input.show(color, color_error.as_deref(), window, cx);
        });
        if !c.effects.iter().any(is_eq) {
            self.eq = None;
        } else if self.eq.is_none() {
            let place = Place {
                channel: self.id.clone(),
                device: None,
            };
            let label = format!("Equalizer of {}", c.name);
            let mixer = &self.state.mixer;
            self.eq = Some(cx.new(|cx| EqEditor::new(label, place, mixer, window, cx)));
        }
        self.routes
            .retain(|device, _| c.routes.iter().any(|r| r.device == *device));
        for route in &c.routes {
            if !self.routes.contains_key(&route.device) {
                let editor = cx.new(|cx| RouteEditor::new(c, route, &self.state, window, cx));
                self.routes.insert(route.device.clone(), editor);
            }
        }
    }

    fn edit(&self, change: impl Fn(&mut Document) + 'static, cx: &mut App) {
        (self.state.mixer)
            .update(cx, |m, cx| m.edit(change, cx))
            .detach();
    }

    fn change(&self, cx: &mut App, change: impl Fn(&mut Channel) + 'static) {
        let id = self.id.clone();
        self.edit(move |d| update_channel(d, &id, &change), cx);
    }

    fn close(&self, cx: &mut App) {
        show_channel(&self.state, None, cx);
    }

    fn devices(&self, c: &Channel, listen: bool, cx: &App) -> impl IntoElement + use<> {
        let routes = c.routes.iter().filter(|r| r.listen == listen);
        let routes: Vec<_> = routes
            .filter_map(|r| self.routes.get(&r.device).cloned())
            .collect();
        let (title, about) = match (c.direction, listen) {
            (_, true) => (
                "Listen",
                "Hear the channel yourself, as programs record it. Use headphones: through \
                 speakers the microphone hears itself, which howls.",
            ),
            (Direction::Output, _) => (
                "Plays on",
                "Every device that is on plays the channel at the same time, each with its own \
                 volume and effects.",
            ),
            (Direction::Input, _) => (
                "Records from",
                "Every microphone that is on is mixed into the channel.",
            ),
        };
        let none = match c.direction {
            Direction::Output => "No device yet, so nothing is heard.",
            Direction::Input => "No device yet, so it is silent.",
        };
        section(title, Some(about), cx)
            .when(routes.is_empty() && !listen, |this| {
                this.child(muted(none, cx))
            })
            .children(routes)
            .children(add_route_button(c, listen, &self.state, cx))
    }

    fn equalizer(
        &mut self,
        c: &Channel,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let about = match c.direction {
            Direction::Output => "For the whole channel, on all its devices.",
            Direction::Input => "For the whole channel: what programs record.",
        };
        let others = self.effects.show(|e| !is_eq(e), window, cx);
        let error = field_error(&format!("{path}.effects"), self.state.mixer.read(cx), cx);
        let content = match &self.eq {
            Some(eq) => eq.clone().into_any_element(),
            None => h_flex()
                .child(
                    Button::new("add-eq")
                        .outline()
                        .icon(IconName::Plus)
                        .label("Add equalizer")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let id = this.id.clone();
                            this.edit(move |d| update_effects(d, &id, None, add_eq), cx);
                        })),
                )
                .into_any_element(),
        };
        section("Equalizer", Some(about), cx)
            .child(content)
            .children(others)
            .children(error)
    }

    fn icons(&self, c: &Channel, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let now = icon_name(c).to_owned();
        // One set in the file stays to choose.
        let own = (!ICONS.contains(&&*now)).then(|| now.clone());
        let icons = own.into_iter().chain(ICONS.map(str::to_owned));
        let buttons: Vec<_> = icons
            .map(|name| {
                let selected = name == now;
                let icon = named_icon(&name).unwrap_or(IconName::Volume2);
                Button::new(SharedString::from(format!("icon-{name}")))
                    .ghost()
                    .icon(icon)
                    .selected(selected)
                    .toggled(selected)
                    .accessibility_label(format!("Icon: {name}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let name = name.clone();
                        this.change(cx, move |c| c.icon = Some(name.clone()));
                    }))
            })
            .collect();
        h_flex().flex_wrap().gap_1().children(buttons)
    }

    fn colors(&self, c: &Channel, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let now = c.color.as_ref().map(|c| c.to_ascii_lowercase());
        let own = color_of(c);
        let choices = std::iter::once(("No color", None));
        let choices = choices.chain(COLORS.map(|(name, color)| (name, Some(color))));
        let ring = cx.theme().foreground;
        let buttons: Vec<_> = choices
            .map(|(name, color)| {
                let selected = now.as_deref() == color;
                let shown = color.and_then(super::strips::parse_color);
                div()
                    .p(px(2.))
                    .rounded_full()
                    .border_2()
                    .border_color(if selected { ring } else { ring.opacity(0.) })
                    .child(
                        Button::new(SharedString::from(format!("color-{name}")))
                            .outline()
                            .size_5()
                            .p_0()
                            .rounded(px(10.))
                            .toggled(selected)
                            .accessibility_label(name)
                            .tooltip(name)
                            .map(|this| match shown {
                                Some(shown) => {
                                    this.bg(shown).border_color(shown).child(div().size_1())
                                }
                                None => this.child(small_icon(IconName::Close).size_3()),
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(cx, move |c| c.color = color.map(str::to_owned));
                            })),
                    )
            })
            .collect();
        v_flex()
            .gap_2()
            .child(h_flex().h_8().flex_wrap().gap_1().children(buttons))
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(div().w(px(150.)).child(self.color.clone()))
                    .children(own.map(|color| {
                        div()
                            .size_8()
                            .rounded(cx.theme().radius)
                            .bg(color)
                            .flex_shrink_0()
                    })),
            )
    }

    fn pick_layout(&self, layout: Layout, window: &mut Window, cx: &mut Context<Self>) {
        let mixer = self.state.mixer.read(cx);
        let Some(c) = mixer.channel(&self.id).filter(|c| c.layout != layout) else {
            return;
        };
        let mut text = "The channel is created anew: its sound stops for a moment, and some \
                        programs only notice the new layout after a restart."
            .to_owned();
        if layout == Layout::Stereo && has_surround(c) {
            text += " Virtual surround needs 5.1 or 7.1, so it is removed from this channel.";
        }
        let this = cx.weak_entity();
        ask(
            format!("Change to {}?", layout_label(layout)),
            text,
            "Change",
            false,
            move |_, cx| {
                let _ = this.update(cx, |this, cx| {
                    let id = this.id.clone();
                    this.edit(move |d| set_layout(d, &id, layout), cx);
                });
            },
            window,
            cx,
        );
    }

    fn look(&self, c: &Channel, path: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let layout_error = field_error(&format!("{path}.layout"), self.state.mixer.read(cx), cx);
        let layouts = LAYOUTS.map(|l| (l, layout_label(l).into())).to_vec();
        let this = cx.weak_entity();
        let pick = move |layout: Layout, window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.pick_layout(layout, window, cx));
        };
        let layout = v_flex()
            .gap_1()
            .child(Choice::new(
                "layout",
                "Layout",
                Some(c.layout),
                layouts,
                pick,
            ))
            .children(layout_error)
            .when(c.direction == Direction::Output, |this| {
                this.child(
                    muted(
                        "What programs see: surround for games that mix for speakers around \
                         you, stereo for the rest.",
                        cx,
                    )
                    .text_xs(),
                )
            });
        section("Name and look", None, cx)
            .child(labelled("Name", self.name.clone(), cx))
            .child(labelled("Icon", self.icons(c, cx), cx))
            .child(labelled("Color", self.colors(c, cx), cx))
            .child(labelled("Layout", layout, cx))
    }

    fn rules(&self, d: &Document, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rules = d.rules.iter().enumerate();
        let rules: Vec<AnyElement> = rules
            .filter(|(_, r)| r.channel == self.id)
            .map(|(n, r)| {
                h_flex()
                    .items_baseline()
                    .gap_2()
                    .text_sm()
                    .child(muted((n + 1).to_string(), cx).text_xs())
                    .child(div().min_w_0().child(rule_text(&r.program)))
                    .into_any_element()
            })
            .collect();
        let default = [&d.default_output, &d.default_input].contains(&&self.id);
        let state = self.state.clone();
        section("Rules", Some("Programs that always go here."), cx)
            .when(rules.is_empty(), |this| {
                let text = "None. Choose “Always” when you move a program here.";
                this.child(muted(text, cx))
            })
            .children(rules)
            .when(default, |this| {
                this.child(muted("Also every program that no rule matches.", cx))
            })
            .child(
                h_flex().child(
                    Button::new("edit-rules")
                        .outline()
                        .label("Edit rules")
                        .on_click(move |_, _, cx| {
                            let route = Route::Mixer {
                                view: MixerView::Programs,
                                channel: None,
                            };
                            state.navigate(route, cx);
                        }),
                ),
            )
    }
}

impl Render for ChannelPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let document = self.state.mixer.read(cx).document().cloned();
        let Some((d, c)) = document.and_then(|d| {
            let c = d.channel(&self.id)?.clone();
            Some((d, c))
        }) else {
            return div().into_any_element();
        };
        let path = self.path(&d);
        let scroll = self.scroll.clone();
        let line = cx.theme().border;
        let rule = || div().h(px(1.)).mx_4().bg(line);
        let head = h_flex()
            .flex_shrink_0()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(small_icon(channel_icon(&c)))
            .child(cut(c.name.clone()).flex_1().font_semibold())
            .child(
                Button::new("close-channel")
                    .ghost()
                    .icon(IconName::Close)
                    .accessibility_label("Close")
                    .tooltip("Close (Escape)")
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            );
        v_flex()
            .id("channel-panel")
            .test_support()
            .role(Role::Region)
            .aria_label(format!("Channel {}", c.name))
            .track_focus(&self.focus)
            .size_full()
            .overflow_hidden()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !cx.has_active_drag() {
                    cx.stop_propagation();
                    this.close(cx);
                }
            }))
            .child(head)
            .child(scroll_area(
                "channel-scroll",
                &scroll,
                v_flex()
                    .child(self.devices(&c, false, cx))
                    .when(c.direction == Direction::Input, |this| {
                        this.child(rule()).child(self.devices(&c, true, cx))
                    })
                    .child(rule())
                    .child(self.equalizer(&c, &path, window, cx))
                    .child(rule())
                    .child(self.look(&c, &path, cx))
                    .child(rule())
                    .child(self.rules(&d, cx)),
            ))
            .into_any_element()
    }
}
