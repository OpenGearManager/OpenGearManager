// SPDX-License-Identifier: MIT
//! The Mixer page (docs/MIXER.md of ogm-plugin-mixer §8): channels as strips, one channel in detail beside them,
//! programs and rules, settings. Every change is heard at once, there is no Apply. Document
//! and changes: [`crate::mixer_store`].

mod add;
mod effects;
mod eq;
mod panel;
mod parts;
mod program;
mod programs;
mod routes;
mod settings;
mod strips;

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, Focusable as _, KeyDownEvent, ScrollHandle,
    SharedString, StyleRefinement, TestSupportExt as _, Window, container_query, div, px,
};

use crate::mixer_store::{MixerEvent, MixerStore, Problem, Stage};
use crate::route::{MixerView, Route};
use crate::state::AppState;
use crate::ui::{Notice, muted, notify, scroll_area};
use panel::ChannelPanel;
use parts::{card, small_icon};
use programs::ProgramsView;
use settings::SettingsView;
use strips::{StripsView, with_meters};

/// In a narrower page the panel of a channel covers the strips.
const BESIDE: f32 = 860.;

const FEATURES: [(IconName, &str); 4] = [
    (
        IconName::SlidersHorizontal,
        "As many channels as you like, each with a volume, mute and equalizer",
    ),
    (
        IconName::Music,
        "Programs go to the channel you choose, once or always",
    ),
    (
        IconName::Headphones,
        "A channel plays on several devices at once, with virtual surround only where you want it",
    ),
    (
        IconName::Mic,
        "Input channels are microphones that programs can record from",
    ),
];

/// Opens the panel of a channel, or closes it.
pub fn show_channel(state: &AppState, channel: Option<String>, cx: &mut App) {
    let route = Route::Mixer {
        view: MixerView::Strips,
        channel,
    };
    state.navigate(route, cx);
}

enum View {
    Strips {
        strips: Entity<StripsView>,
        panel: Option<(String, Entity<ChannelPanel>)>,
    },
    Programs(Entity<ProgramsView>),
    Settings(Entity<SettingsView>),
}

pub struct MixerPage {
    state: AppState,
    /// Only the view that is open: the strips read the levels for as long as they exist.
    /// `None`: there is no document to show.
    view: Option<View>,
    /// Of the page without a view.
    scroll: ScrollHandle,
}

impl MixerPage {
    pub fn new(state: &AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // View and channel are in the route.
        cx.observe_in(&state.store, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        })
        .detach();
        cx.observe_in(&state.mixer, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        })
        .detach();
        cx.subscribe_in(&state.mixer, window, |this, _, event, window, cx| {
            this.tell(event, window, cx);
        })
        .detach();
        let mut this = Self {
            state: state.clone(),
            view: None,
            scroll: ScrollHandle::default(),
        };
        this.sync(window, cx);
        this
    }

    fn route(&self, cx: &App) -> (MixerView, Option<String>) {
        match self.state.store.read(cx).route() {
            Route::Mixer { view, channel } => (*view, channel.clone()),
            _ => Default::default(),
        }
    }

    /// Makes the views that the route asks for, and drops the others.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (view, channel) = self.route(cx);
        let state = self.state.clone();
        let mixer = state.mixer.read(cx);
        if mixer.stage() != Stage::On {
            self.view = None;
            return;
        }
        let channel = channel.filter(|id| mixer.channel(id).is_some());
        match (view, &mut self.view) {
            (MixerView::Strips, Some(View::Strips { strips, panel })) => {
                let open = panel.as_ref().map(|(id, _)| id.clone());
                if open == channel {
                    return;
                }
                match channel {
                    Some(id) => {
                        let new = cx.new(|cx| ChannelPanel::new(&id, &state, window, cx));
                        new.focus_handle(cx).focus(window, cx);
                        strips.update(cx, |strips, cx| strips.reveal(&id, window, cx));
                        *panel = Some((id, new));
                    }
                    None => {
                        // Back to where it was opened, if the focus was in the panel.
                        let inside = panel.as_ref().is_some_and(|(_, panel)| {
                            panel.focus_handle(cx).contains_focused(window, cx)
                        });
                        *panel = None;
                        if let (true, Some(id)) = (inside, open) {
                            let strips = strips.clone();
                            strips.update(cx, |strips, cx| strips.focus(&id, window, cx));
                        }
                    }
                }
            }
            (MixerView::Strips, _) => {
                let strips = cx.new(|cx| StripsView::new(&state, window, cx));
                let panel = channel.map(|id| {
                    let panel = cx.new(|cx| ChannelPanel::new(&id, &state, window, cx));
                    (id, panel)
                });
                if let Some((id, _)) = &panel {
                    strips.update(cx, |strips, cx| strips.reveal(id, window, cx));
                }
                self.view = Some(View::Strips { strips, panel });
            }
            (MixerView::Programs, Some(View::Programs(_)))
            | (MixerView::Settings, Some(View::Settings(_))) => {}
            (MixerView::Programs, _) => {
                let view = cx.new(|cx| ProgramsView::new(&state, window, cx));
                self.view = Some(View::Programs(view));
            }
            (MixerView::Settings, _) => {
                let view = cx.new(|cx| SettingsView::new(&state, window, cx));
                self.view = Some(View::Settings(view));
            }
        }
    }

    /// Where in the document errors are shown beside what caused them now, so that no message
    /// repeats them.
    fn shown_errors(&self, window: &mut Window, cx: &mut App) -> Vec<String> {
        let mixer = self.state.mixer.read(cx);
        let Some(d) = mixer.document().cloned() else {
            return Vec::new();
        };
        let mut list = Vec::new();
        match &self.view {
            Some(View::Strips { panel, .. }) => {
                let id = panel.as_ref().map(|(id, _)| id);
                let open = d.channels.iter().position(|c| Some(&c.id) == id);
                if let Some(n) = open {
                    let parts = panel::SHOWN.map(|part| format!("channels[{n}].{part}"));
                    list.extend(parts);
                    let routes = 0..d.channels[n].routes.len();
                    list.extend(routes.map(|r| format!("channels[{n}].routes[{r}]")));
                }
                // The dialog for a new channel.
                if window.has_active_dialog(cx) {
                    list.push(format!("channels[{}]", d.channels.len()));
                }
            }
            Some(View::Programs(_)) => {
                list.extend((0..=d.rules.len()).map(|n| format!("rules[{n}]")));
                list.extend(["default_output", "default_input"].map(str::to_owned));
            }
            Some(View::Settings(_)) => list.extend(["balance", "screen"].map(str::to_owned)),
            None => {}
        }
        list
    }

    fn tell(&mut self, event: &MixerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            MixerEvent::Failed(failure) => {
                let shown = self.shown_errors(window, cx);
                let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
                if let Some(text) = failure.text_without(&shown) {
                    let text = parts::capital(&text);
                    notify(Notice::error(text), cx);
                }
            }
            MixerEvent::Moved { text, always } => {
                let note = Notice::success(text.clone());
                let note = match always.clone() {
                    None => note,
                    Some((stream, channel)) => {
                        let mixer = self.state.mixer.clone();
                        note.action("Always", move |_, cx| {
                            mixer.update(cx, |m, cx| {
                                m.move_program(&stream, &channel, true, cx);
                            });
                        })
                    }
                };
                notify(note, cx);
            }
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let (view, _) = self.route(cx);
        let tabs = self.view.as_ref().map(|_| {
            let state = self.state.clone();
            TabBar::new("mixer-tabs")
                .segmented()
                .selected_index(MixerView::ALL.iter().position(|v| *v == view).unwrap_or(0))
                .children(MixerView::ALL.map(|v| Tab::new().label(v.label())))
                .on_click(move |i: &usize, _, cx| {
                    let route = Route::Mixer {
                        view: MixerView::ALL[*i],
                        channel: None,
                    };
                    state.navigate(route, cx);
                })
        });
        h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .justify_between()
            .gap_x_4()
            .gap_y_2()
            .px_6()
            .pt_6()
            .pb_4()
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().text_2xl().font_semibold().child("Mixer"))
                    .child(muted(
                        "Channels for your programs, with volume, equalizer and devices for each.",
                        cx,
                    )),
            )
            .children(tabs)
    }

    fn off(&self, cx: &App) -> Div {
        let mixer = self.state.mixer.clone();
        let switching = mixer.read(cx).is_switching();
        let about = "Turned on, it adds its channels as outputs and inputs of your system. Turned \
                     off, everything it added is gone again.";
        card("The mixer is off", Some(about), cx)
            .max_w(px(768.))
            .child(v_flex().gap_2().children(FEATURES.map(|(icon, text)| {
                h_flex()
                    .items_start()
                    .gap_2p5()
                    .text_sm()
                    .child(
                        small_icon(icon)
                            .mt_0p5()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(div().flex_1().min_w_0().child(text))
            })))
            .children(problems(mixer.read(cx), cx))
            .child(
                h_flex().child(
                    Button::new("turn-on")
                        .primary()
                        .icon(IconName::Power)
                        .label("Turn on")
                        .loading(switching)
                        .on_click(move |_, _, cx| mixer.update(cx, |m, cx| m.power(true, cx))),
                ),
            )
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let mixer = self.state.mixer.read(cx);
        let stage = mixer.stage();
        let content = match stage {
            Stage::Absent => muted(
                "The mixer plugin is not loaded, so there is nothing to set up here.",
                cx,
            ),
            Stage::Loading => div().child(Skeleton::new().w_full().h(px(384.))),
            Stage::Off => self.off(cx),
            Stage::Failed => {
                let mixer = self.state.mixer.clone();
                v_flex()
                    .max_w(px(768.))
                    .gap_3()
                    .children(problems(mixer.read(cx), cx))
                    .child(
                        h_flex().child(
                            Button::new("retry")
                                .outline()
                                .icon(IconName::RefreshCw)
                                .label("Try again")
                                .on_click(move |_, _, cx| mixer.update(cx, |m, cx| m.reload(cx))),
                        ),
                    )
            }
            Stage::On => {
                let view = match &self.view {
                    Some(View::Strips { strips, panel }) => {
                        beside(strips.clone(), panel.as_ref().map(|(_, p)| p.clone()))
                            .into_any_element()
                    }
                    Some(View::Programs(view)) => view.clone().into_any_element(),
                    Some(View::Settings(view)) => view.clone().into_any_element(),
                    None => return div().into_any_element(),
                };
                return div().flex_1().min_h_0().child(view).into_any_element();
            }
        };
        let content = div().px_6().pb_6().child(content);
        scroll_area("mixer-stage", &self.scroll, content).into_any_element()
    }
}

/// The strips with the open channel beside them, or instead of them where there is no room.
fn beside(strips: Entity<StripsView>, panel: Option<Entity<ChannelPanel>>) -> impl IntoElement {
    container_query(move |size, _, cx| {
        let Some(panel) = panel else {
            return div().size_full().child(with_meters(&strips, cx));
        };
        // Not drawn anew with every move of a meter.
        let panel = panel.cached(StyleRefinement::default().size_full());
        let wide = size.width >= px(BESIDE);
        let width = (size.width * 0.48).clamp(px(480.), px(640.));
        h_flex()
            .size_full()
            .items_stretch()
            .when(wide, |this| {
                let strips = with_meters(&strips, cx);
                this.child(div().flex_1().min_w_0().h_full().child(strips))
            })
            .child(
                div()
                    .h_full()
                    .pr_6()
                    .pb_6()
                    .map(|this| match wide {
                        true => this.w(width).flex_shrink_0(),
                        false => this.w_full().pl_6(),
                    })
                    .child(panel),
            )
    })
}

/// What is wrong now.
fn problems(mixer: &MixerStore, cx: &App) -> Vec<AnyElement> {
    let list = mixer.problems().into_iter().enumerate();
    list.map(|(i, problem)| problem_alert(i, problem, cx))
        .collect()
}

fn problem_alert(i: usize, problem: Problem, _: &App) -> AnyElement {
    let id = SharedString::from(format!("problem-{i}"));
    let text = match problem.details.as_slice() {
        [one] => parts::capital(one),
        many => {
            let lines = many
                .iter()
                .map(|line| format!("- {}", parts::capital(line)));
            lines.collect::<Vec<_>>().join("\n")
        }
    };
    let name = format!("{}: {}", problem.title, problem.details.join("; "));
    let alert_id = SharedString::from(format!("problem-{i}-text"));
    let alert = if problem.severe {
        Alert::error(alert_id, text)
    } else {
        Alert::warning(alert_id, text)
    };
    div()
        .id(id)
        .test_support()
        .role(gpui_kit::Role::Alert)
        .aria_label(name)
        .child(alert.title(problem.title))
        .into_any_element()
}

impl Render for MixerPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mixer = self.state.mixer.read(cx);
        let on = mixer.stage() == Stage::On;
        let problems = if on { problems(mixer, cx) } else { Vec::new() };
        v_flex()
            .id("mixer-page")
            .test_support()
            .flex_1()
            .w_full()
            .min_h_0()
            .capture_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && cx.stop_active_drag(window) {
                    cx.stop_propagation();
                }
            })
            .child(self.header(cx))
            .when(!problems.is_empty(), |this| {
                this.child(
                    v_flex()
                        .flex_shrink_0()
                        .px_6()
                        .pb_4()
                        .gap_2()
                        .children(problems),
                )
            })
            .child(self.body(cx))
    }
}
