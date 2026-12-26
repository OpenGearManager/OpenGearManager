// SPDX-License-Identifier: MIT
//! The mixer view: a strip per channel, outputs then inputs, and the programs that play
//! outside of them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Context, Entity, FocusHandle, Hsla, Pixels, Role,
    ScrollHandle, SharedString, StyleRefinement, Subscription, TestSupportExt as _, Window, canvas,
    div, point, px,
};
use ogm_mixer_model::model::{Channel, Direction, Layout, Route as DeviceRoute, StreamStatus};

use super::add::add_channel_dialog;
use super::parts::{LiveSlider, ask, channel_icon, percent, small_icon};
use super::program::{Chips, DraggedProgram, Moving, drop_style};
use super::show_channel;
use crate::mixer_store::{MixerLevels, MixerStore};
use crate::model::mixer::{Step, delete_channel, move_channel};
use crate::route::Route;
use crate::state::AppState;
use crate::ui::{dot, muted, scroll_area};
use crate::widgets::meter::Meter;

/// `#rrggbb`.
pub fn parse_color(text: &str) -> Option<Hsla> {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6)?;
    let number = u32::from_str_radix(digits, 16).ok()?;
    Some(gpui_kit::rgb(number).into())
}

pub fn color_of(c: &Channel) -> Option<Hsla> {
    parse_color(c.color.as_deref()?)
}

pub struct StripsView {
    state: AppState,
    /// Keeps the meters running for as long as this view is there.
    levels: Entity<MixerLevels>,
    _visibility: Subscription,
    strips: HashMap<String, Entity<Strip>>,
    /// Programs outside the mixer.
    loose: Chips,
    scroll: ScrollHandle,
    moving: Moving,
    meters: MeterPlaces,
}

/// Where the strips have room for their meters, and how much is seen of each.
type MeterPlaces = Rc<RefCell<Vec<(Entity<Meter>, Bounds<Pixels>, f32)>>>;

/// The strips with their meters. These change 30 times a second, so they are drawn above
/// the strips, which then stay as they are.
pub fn with_meters(strips: &Entity<StripsView>, cx: &App) -> impl IntoElement {
    let places = strips.read(cx).meters.clone();
    let mask = |bounds| Some(ContentMask { bounds });
    let meters = canvas(
        move |area, window, cx| {
            let places = places.borrow().clone();
            window.with_content_mask(mask(area), |window| {
                let meters = places.into_iter().map(|(meter, place, opacity)| {
                    let meter = div().size_full().opacity(opacity).child(meter);
                    let mut meter = meter.into_any_element();
                    meter.prepaint_as_root(place.origin, place.size.into(), window, cx);
                    meter
                });
                meters.collect::<Vec<_>>()
            })
        },
        move |area, meters, window, cx| {
            window.with_content_mask(mask(area), |window| {
                for mut meter in meters {
                    meter.paint(window, cx);
                }
            });
        },
    );
    let whole = StyleRefinement::default().size_full();
    div()
        .relative()
        .size_full()
        .child(strips.clone().cached(whole))
        .child(meters.absolute().top_0().left_0().size_full())
}

impl StripsView {
    pub fn new(state: &AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&state.mixer, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        })
        .detach();
        let moving = Moving::default();
        let levels = state.mixer.update(cx, |mixer, cx| mixer.levels(cx));
        levels.update(cx, |levels, cx| levels.seen(window.is_visible(), cx));
        let shown = levels.downgrade();
        let visibility = window.observe_window_visibility(move |visibility, _, cx| {
            let seen = visibility.is_visible();
            _ = shown.update(cx, |levels, cx| levels.seen(seen, cx));
        });
        let mut this = Self {
            state: state.clone(),
            levels,
            _visibility: visibility,
            strips: HashMap::new(),
            loose: Chips::new(state.mixer.clone(), moving.clone()),
            moving,
            scroll: ScrollHandle::default(),
            meters: MeterPlaces::default(),
        };
        this.sync(window, cx);
        this
    }

    /// One strip for each channel.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mixer = self.state.mixer.read(cx);
        let ids = mixer.document().into_iter().flat_map(|d| &d.channels);
        let ids: Vec<_> = ids.map(|c| c.id.clone()).collect();
        self.strips.retain(|id, _| ids.contains(id));
        for id in ids {
            if !self.strips.contains_key(&id) {
                let (state, levels) = (&self.state, &self.levels);
                let (moving, meters) = (self.moving.clone(), self.meters.clone());
                let strip = cx.new(|cx| {
                    let mut strip = Strip::new(id.clone(), state, levels, moving, window, cx);
                    strip.meters = meters;
                    strip
                });
                self.strips.insert(id, strip);
            }
        }
    }

    /// Scrolls to the strip whose panel was opened, which may have moved to make room.
    pub fn reveal(&self, channel: &str, window: &mut Window, cx: &mut App) {
        let Some(strip) = self.strips.get(channel) else {
            return;
        };
        let (place, scroll) = (strip.read(cx).place.clone(), self.scroll.clone());
        // Where it is with the panel beside it is known after that is drawn.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, _| {
                let (strip, area) = (place.get(), scroll.bounds());
                let by = if strip.top() < area.top() {
                    area.top() - strip.top()
                } else if strip.bottom() > area.bottom() {
                    // Its top, if it does not fit.
                    (area.bottom() - strip.bottom()).max(area.top() - strip.top())
                } else {
                    return;
                };
                let offset = scroll.offset();
                scroll.set_offset(point(offset.x, offset.y + by));
                window.refresh();
            });
        });
    }

    /// Back to the strip whose panel was closed.
    pub fn focus(&self, channel: &str, window: &mut Window, cx: &mut App) {
        if let Some(strip) = self.strips.get(channel) {
            strip.read(cx).name_focus.clone().focus(window, cx);
        }
    }

    fn group(&self, direction: Direction, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (id, title, none) = match direction {
            Direction::Output => ("outputs", "Output channels", "No output channels yet."),
            Direction::Input => ("inputs", "Input channels", "No input channels yet."),
        };
        let mixer = self.state.mixer.read(cx);
        let channels = mixer.document().into_iter().flat_map(|d| &d.channels);
        let strips: Vec<_> = channels
            .filter(|c| c.direction == direction)
            .filter_map(|c| self.strips.get(&c.id).cloned())
            .collect();
        let state = self.state.clone();
        let add = Button::new(SharedString::from(format!("add-{id}")))
            .outline()
            .small()
            .icon(IconName::Plus)
            .label("Add")
            .accessibility_label(match direction {
                Direction::Output => "Add output channel",
                Direction::Input => "Add input channel",
            })
            .on_click(move |_, window, cx| add_channel_dialog(&state, direction, window, cx));
        v_flex()
            .id(id)
            .role(Role::Group)
            .aria_label(title)
            .min_w_0()
            .gap_2()
            .child(h_flex().gap_3().child(muted(title, cx)).child(add))
            .when(strips.is_empty(), |this| this.child(muted(none, cx)))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_stretch()
                    .gap_3()
                    .children(strips),
            )
    }

    fn loose(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let streams = self.state.mixer.read(cx).streams();
        let streams: Vec<StreamStatus> = (streams.iter().filter(|s| s.channel.is_none()))
            .cloned()
            .collect();
        let chips = self.loose.show(&streams, cx);
        let text = "Not in the mixer: these programs use their own device. Drag them onto a \
                    channel, or press one to choose.";
        (!chips.is_empty()).then(|| {
            v_flex()
                .id("loose-programs")
                .test_support()
                .w_full()
                .gap_2()
                .p_3()
                .border_1()
                .border_dashed()
                .border_color(cx.theme().border)
                .rounded(cx.theme().radius_lg)
                .child(muted(text, cx).text_xs())
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .children(chips.into_iter().map(|chip| div().w(px(144.)).child(chip))),
                )
        })
    }
}

impl Render for StripsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The strips say it anew while they are laid out.
        self.meters.borrow_mut().clear();
        let loose = self.loose(cx);
        v_flex().size_full().child(scroll_area(
            "mixer-strips",
            &self.scroll,
            v_flex()
                .gap_4()
                .px_6()
                .pb_6()
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_start()
                        .gap_x_8()
                        .gap_y_4()
                        .child(self.group(Direction::Output, cx))
                        .child(self.group(Direction::Input, cx)),
                )
                .children(loose),
        ))
    }
}

/// One channel.
struct Strip {
    state: AppState,
    id: String,
    fader: LiveSlider,
    meter: Entity<Meter>,
    meters: MeterPlaces,
    layout: Layout,
    /// Volumes on the devices, by device.
    routes: HashMap<String, LiveSlider>,
    programs: Chips,
    moving: Moving,
    name_focus: FocusHandle,
    /// Where it was drawn last.
    place: Rc<Cell<Bounds<Pixels>>>,
}

impl Strip {
    fn new(
        id: String,
        state: &AppState,
        levels: &Entity<MixerLevels>,
        moving: Moving,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&state.mixer, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        })
        .detach();
        // Only the meter changes with these.
        cx.observe(levels, |this, levels, cx| {
            let levels = levels.read(cx).of(&this.id).to_vec();
            this.meter.update(cx, |meter, cx| meter.set(&levels, cx));
        })
        .detach();
        let layout = (state.mixer.read(cx).channel(&id)).map_or(Layout::Stereo, |c| c.layout);
        let fader = LiveSlider::volume(
            |this: &mut Self, value, cx| {
                let id = this.id.clone();
                this.state
                    .mixer
                    .update(cx, |m, cx| m.set_volume(&id, value, cx));
            },
            cx,
        );
        let mut this = Self {
            state: state.clone(),
            id,
            fader,
            meter: cx.new(|cx| Meter::new(layout.positions(), cx)),
            meters: MeterPlaces::default(),
            layout,
            routes: HashMap::new(),
            programs: Chips::new(state.mixer.clone(), moving.clone()),
            moving,
            name_focus: cx.focus_handle(),
            place: Rc::default(),
        };
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.state.mixer.read(cx).channel(&self.id).cloned() else {
            return;
        };
        self.fader.show(c.volume * 100., window, cx);
        if self.layout != c.layout {
            self.layout = c.layout;
            self.meter = cx.new(|cx| Meter::new(c.layout.positions(), cx));
        }
        self.routes
            .retain(|device, _| c.routes.iter().any(|r| r.device == *device));
        for r in &c.routes {
            if !self.routes.contains_key(&r.device) {
                let slider = route_slider(self.id.clone(), r.device.clone(), &self.state, cx);
                self.routes.insert(r.device.clone(), slider);
            }
            self.routes[&r.device].show(r.volume * 100., window, cx);
        }
    }

    fn menu(
        &self,
        c: &Channel,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mixer = self.state.mixer.read(cx);
        let same = mixer.document().into_iter().flat_map(|d| &d.channels);
        let same: Vec<_> = same.filter(|x| x.direction == c.direction).collect();
        let first = same.first().is_some_and(|x| x.id == c.id);
        let last = same.last().is_some_and(|x| x.id == c.id);
        let (state, id) = (self.state.clone(), c.id.clone());
        let step = move |menu: PopupMenu, label: &'static str, icon, by: Step, off: bool| {
            let (mixer, id) = (state.mixer.clone(), id.clone());
            menu.item(PopupMenuItem::new(label).icon(icon).disabled(off).on_click(
                move |_, _, cx| {
                    let id = id.clone();
                    let edit = move |d: &mut _| move_channel(d, &id, by);
                    mixer.update(cx, |m, cx| m.edit(edit, cx)).detach();
                },
            ))
        };
        let (state, c) = (self.state.clone(), c.clone());
        Button::new("menu")
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .accessibility_label(format!("More for {}", c.name))
            .dropdown_menu(move |menu, _, _| {
                let (open, id) = (state.clone(), c.id.clone());
                let edit = PopupMenuItem::new("Edit")
                    .icon(IconName::SlidersHorizontal)
                    .on_click(move |_, _, cx| show_channel(&open, Some(id.clone()), cx));
                let menu = menu.item(edit);
                let menu = step(menu, "Move left", IconName::ArrowLeft, Step::Earlier, first);
                let menu = step(menu, "Move right", IconName::ArrowRight, Step::Later, last);
                let (state, c) = (state.clone(), c.clone());
                menu.separator().item(
                    PopupMenuItem::new("Delete…")
                        .icon(IconName::Trash)
                        .danger()
                        .on_click(move |_, window, cx| {
                            ask_delete(&state, &c, selected, window, cx);
                        }),
                )
            })
    }

    fn mute(&self, c: &Channel) -> impl IntoElement + use<> {
        let (mixer, id, mute) = (self.state.mixer.clone(), c.id.clone(), c.mute);
        Button::new("mute")
            .map(|this| if mute { this.danger() } else { this.outline() })
            .icon(if mute {
                IconName::VolumeX
            } else {
                IconName::Volume2
            })
            .toggled(mute)
            .accessibility_label(format!("Mute {}", c.name))
            .tooltip(if mute { "Unmute" } else { "Mute" })
            .on_click(move |_, _, cx| mixer.update(cx, |m, cx| m.set_mute(&id, !mute, cx)))
    }

    /// A device: pressing it turns it on or off, its volume is behind the number.
    fn route(&self, c: &Channel, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let r = &c.routes[index];
        let mixer = self.state.mixer.read(cx);
        let label = SharedString::from(mixer.route_label(r).to_owned());
        let error = mixer.route_error(&c.id, r).map(str::to_owned);
        let absent = mixer.route_device(r).is_none();
        let theme = cx.theme();
        let state = match (&error, absent, r.enabled) {
            (Some(error), ..) => format!("Problem: {error}"),
            (_, true, _) => "This device is not connected".into(),
            (_, _, true) => "On: press to turn it off".into(),
            _ => "Off: press to turn it on".into(),
        };
        let mark = if error.is_some() {
            small_icon(IconName::TriangleAlert)
                .xsmall()
                .text_color(theme.danger)
                .into_any_element()
        } else if absent {
            small_icon(IconName::Unplug)
                .xsmall()
                .text_color(theme.warning)
                .into_any_element()
        } else if r.enabled {
            dot(theme.success).into_any_element()
        } else {
            dot(theme.muted_foreground.opacity(0.4)).into_any_element()
        };
        let toggle = {
            let (mixer, id, device) = (self.state.mixer.clone(), c.id.clone(), r.device.clone());
            let on = r.enabled;
            Button::new(SharedString::from(format!("route-{}", r.device)))
                .outline()
                .xsmall()
                .h_6()
                .w_full()
                .toggled(on)
                .accessibility_label(format!(
                    "{}{label}{}",
                    if r.listen { "Listen on " } else { "" },
                    if absent { ", not connected" } else { "" }
                ))
                .tooltip(format!(
                    "{}{label}\n{state}",
                    if r.listen { "You hear it on " } else { "" }
                ))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .when(!on || absent, |this| {
                            this.text_color(theme.muted_foreground)
                        })
                        .child(mark)
                        .when(r.listen, |this| {
                            this.child(small_icon(IconName::Headphones).xsmall())
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(!on, |this| this.line_through())
                                .child(label.clone()),
                        ),
                )
                .on_click(move |_, _, cx| {
                    mixer.update(cx, |m, cx| {
                        if let Some(route) = route_index(m, &id, &device) {
                            m.set_route_enabled(&id, route, !on, cx);
                        }
                    });
                })
        };
        // One device at full volume is the usual case and needs no number.
        let volume = (c.routes.len() > 1 || r.volume != 1.).then(|| self.route_volume(r, &label));
        h_flex()
            .w_full()
            .gap_1()
            .child(div().flex_1().min_w_0().child(toggle))
            .children(volume)
            .into_any_element()
    }

    fn route_volume(&self, r: &DeviceRoute, label: &SharedString) -> AnyElement {
        let name = format!("Volume on {label}");
        let (text, label) = (percent(r.volume), label.clone());
        let this = self.routes.get(&r.device).cloned();
        Popover::new(SharedString::from(format!("volume-{}", r.device)))
            .trigger(
                Button::new(SharedString::from(format!("volume-{}", r.device)))
                    .ghost()
                    .xsmall()
                    .h_6()
                    .label(text.clone())
                    .accessibility_label(format!("{name}: {text}")),
            )
            .content(move |_, _, cx| {
                v_flex()
                    .w(px(220.))
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                            .children(this.as_ref().map(|s| muted(format!("{} %", s.now(cx)), cx))),
                    )
                    .children(
                        this.as_ref()
                            .map(|s| div().px_2().child(s.slider(name.clone()))),
                    )
            })
            .into_any_element()
    }
}

/// A slider for the volume of a channel on one device.
pub fn route_slider<V: 'static>(
    channel: String,
    device: String,
    state: &AppState,
    cx: &mut Context<V>,
) -> LiveSlider {
    let mixer = state.mixer.clone();
    LiveSlider::volume(
        move |_, value, cx| {
            mixer.update(cx, |m, cx| {
                if let Some(route) = route_index(m, &channel, &device) {
                    m.set_route_volume(&channel, route, value, cx);
                }
            });
        },
        cx,
    )
}

pub fn route_index(mixer: &MixerStore, channel: &str, device: &str) -> Option<usize> {
    let routes = &mixer.channel(channel)?.routes;
    routes.iter().position(|r| r.device == device)
}

pub fn ask_delete(
    state: &AppState,
    c: &Channel,
    selected: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let rules = state.mixer.read(cx).document().into_iter();
    let rules = rules.flat_map(|d| &d.rules).filter(|r| r.channel == c.id);
    let rules = match rules.count() {
        0 => " are".into(),
        1 => " and the rule that points to it are".into(),
        n => format!(" and the {n} rules that point to it are"),
    };
    let after = match c.direction {
        Direction::Output => "Programs that play in it move to the default channel.",
        Direction::Input => "Programs that record from it go back to their own microphone.",
    };
    let text = format!("Its settings{rules} deleted too. {after}");
    let (state, id) = (state.clone(), c.id.clone());
    let done = move |_: &mut Window, cx: &mut App| {
        if selected {
            show_channel(&state, None, cx);
        }
        let id = id.clone();
        let edit = move |d: &mut _| delete_channel(d, &id);
        state.mixer.update(cx, |m, cx| m.edit(edit, cx)).detach();
    };
    ask(
        format!("Delete {}?", c.name),
        text,
        "Delete",
        true,
        done,
        window,
        cx,
    );
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mixer = self.state.mixer.read(cx);
        let Some(c) = mixer.channel(&self.id).cloned() else {
            return div().into_any_element();
        };
        let programs = mixer.streams().iter();
        let programs: Vec<StreamStatus> = programs
            .filter(|s| s.channel.as_ref() == Some(&c.id))
            .cloned()
            .collect();
        let selected = matches!(self.state.store.read(cx).route(),
            Route::Mixer { channel: Some(id), .. } if *id == c.id);
        let can_take = cx.has_active_drag()
            && (self.moving.dragged.borrow().as_ref()).is_some_and(|d| d.fits(&c));
        let chips = self.programs.show(&programs, cx);
        let color = color_of(&c);
        let routes: Vec<_> = (0..c.routes.len()).map(|i| self.route(&c, i, cx)).collect();
        let menu = self.menu(&c, selected, cx);
        let theme = cx.theme();
        let border = if selected {
            theme.primary
        } else if can_take {
            theme.primary.opacity(0.5)
        } else {
            theme.border
        };
        let name = {
            let (state, id) = (self.state.clone(), c.id.clone());
            Button::new(SharedString::from(format!("open-{}", c.id)))
                .ghost()
                .flex_1()
                .min_w_0()
                .px_1()
                .track_focus(&self.name_focus)
                .selected(selected)
                .aria_expanded(selected)
                .accessibility_label(c.name.clone())
                .tooltip(format!("{}: devices, equalizer and more", c.name))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(small_icon(channel_icon(&c)))
                        .child(div().min_w_0().truncate().child(c.name.clone())),
                )
                .on_click(move |_, _, cx| {
                    show_channel(&state, (!selected).then(|| id.clone()), cx);
                })
        };
        let fader = self.fader.slider(format!("{} volume", c.name)).vertical();
        let fader = fader.h_full().when_some(color, |s, color| s.bg(color));
        let none = match c.direction {
            Direction::Output => "Nothing plays here",
            Direction::Input => "Nobody records",
        };
        let (takes, target) = (c.clone(), c.id.clone());
        let mixer = self.state.mixer.clone();
        let place = self.place.clone();
        let (meter, meters) = (self.meter.clone(), self.meters.clone());
        let width = meter.read(cx).width();
        let opacity = if c.mute { 0.5 } else { 1. };
        let room = canvas(
            move |bounds, _, _| meters.borrow_mut().push((meter, bounds, opacity)),
            |_, (), _, _| {},
        );
        let room = room.h_full().w(width).flex_shrink_0();
        v_flex()
            .id(SharedString::from(format!("strip-{}", c.id)))
            .test_support()
            .role(Role::Group)
            .aria_label(c.name.clone())
            .relative()
            .w(px(160.))
            .flex_shrink_0()
            .gap_2p5()
            .p_2p5()
            .border_1()
            .border_color(border)
            .rounded(theme.radius_lg)
            .can_drop(move |dragged, _, _| {
                (dragged.downcast_ref::<DraggedProgram>()).is_some_and(|d| d.fits(&takes))
            })
            .drag_over::<DraggedProgram>(drop_style)
            .on_drop(move |dragged: &DraggedProgram, _, cx| {
                mixer.update(cx, |m, cx| m.move_program(&dragged.0, &target, false, cx));
            })
            .child(
                canvas(move |bounds, _, _| place.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .size_full()
                    .top_0()
                    .left_0(),
            )
            // Not the frame itself: a color of its own must not look like a selection.
            .children(color.map(|color| {
                div()
                    .absolute()
                    .top_0()
                    .left_3()
                    .right_3()
                    .h(px(3.))
                    .rounded_b(px(3.))
                    .bg(color)
            }))
            .child(h_flex().gap_0p5().child(name).child(menu))
            .child(
                h_flex()
                    .h(px(176.))
                    .items_stretch()
                    .justify_center()
                    .gap_4()
                    .when(c.mute, |this| this.opacity(0.5))
                    .child(room)
                    .child(div().h_full().py_2().child(fader)),
            )
            .child(
                h_flex()
                    .justify_between()
                    .px_1()
                    .child(div().text_sm().child(percent(c.volume)))
                    .child(self.mute(&c)),
            )
            .child(if routes.is_empty() {
                let (state, id) = (self.state.clone(), c.id.clone());
                Button::new("no-device")
                    .outline()
                    .xsmall()
                    .h_6()
                    .label("Add a device")
                    .icon(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
                    .tooltip("This channel has no device yet, so nothing is heard")
                    .on_click(move |_, _, cx| show_channel(&state, Some(id.clone()), cx))
                    .into_any_element()
            } else {
                v_flex().gap_1().children(routes).into_any_element()
            })
            .child(
                v_flex()
                    .flex_1()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .when(chips.is_empty(), |this| {
                        this.child(muted(none, cx).text_xs().px_1())
                    })
                    .children(chips),
            )
            .into_any_element()
    }
}
