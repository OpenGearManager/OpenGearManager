// SPDX-License-Identifier: MIT
//! A program that plays or records, to be sent to another channel: by dragging it there, or
//! with its menu.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Side, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, DismissEvent, Div, Entity, FocusHandle, Focusable as _, MouseButton,
    SharedString, StyleRefinement, Subscription, TestSupportExt as _, Window, div, px,
};
use ogm_mixer_model::model::{Channel, Direction, StreamStatus};

use super::parts::channel_icon;
use crate::mixer_store::MixerStore;
use crate::model::mixer::{rule_text, stream_name};
use crate::widgets::keys::DragLabel;

/// What is dragged.
#[derive(Clone)]
pub struct DraggedProgram(pub StreamStatus);

impl DraggedProgram {
    /// It could go to this channel.
    pub fn fits(&self, c: &Channel) -> bool {
        self.0.direction == c.direction && self.0.channel.as_deref() != Some(&c.id)
    }
}

/// What the places of programs share.
#[derive(Clone, Default)]
pub struct Moving {
    /// The program dragged last. Strips look here while [`App::has_active_drag`], to show
    /// where it can go.
    pub dragged: Rc<RefCell<Option<DraggedProgram>>>,
    /// By stream: a program keeps the focus when it moves to another place.
    focus: Rc<RefCell<HashMap<u64, FocusHandle>>>,
}

/// The first letter: the audio server does not know the program's icon.
pub fn letter(stream: &StreamStatus, cx: &App) -> Div {
    let first: String = stream_name(stream).chars().take(1).collect();
    div()
        .flex()
        .items_center()
        .justify_center()
        .size_4()
        .flex_shrink_0()
        .rounded(px(4.))
        .bg(cx.theme().foreground.opacity(0.1))
        .text_size(px(10.))
        .child(first.to_uppercase())
}

pub struct ProgramChip {
    mixer: Entity<MixerStore>,
    stream: StreamStatus,
    moving: Moving,
    focus: FocusHandle,
    menu: Option<(Entity<PopupMenu>, Subscription)>,
}

impl ProgramChip {
    fn new(
        stream: StreamStatus,
        mixer: Entity<MixerStore>,
        moving: Moving,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = (moving.focus.borrow_mut().entry(stream.id))
            .or_insert_with(|| cx.focus_handle())
            .clone();
        Self {
            mixer,
            stream,
            moving,
            focus,
            menu: None,
        }
    }

    fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mixer = self.mixer.read(cx);
        let channels = mixer.document().into_iter().flat_map(|d| &d.channels);
        let channels: Vec<Channel> = channels
            .filter(|c| c.direction == self.stream.direction)
            .cloned()
            .collect();
        let (mixer, stream) = (self.mixer.clone(), self.stream.clone());
        let title = match stream.direction {
            Direction::Output => "Play in",
            Direction::Input => "Record from",
        };
        // The channels; with `remember` choosing one makes a rule.
        let items = move |menu: PopupMenu, remember: bool| {
            channels.iter().fold(menu, |menu, c| {
                let (mixer, stream, id) = (mixer.clone(), stream.clone(), c.id.clone());
                menu.item(
                    PopupMenuItem::new(c.name.clone())
                        .icon(channel_icon(c))
                        .checked(!remember && stream.channel.as_ref() == Some(&c.id))
                        .on_click(move |_, _, cx| {
                            mixer.update(cx, |m, cx| m.move_program(&stream, &id, remember, cx));
                        }),
                )
            })
        };
        let name = stream_name(&self.stream);
        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
            let menu = menu
                .accessibility_label(name)
                .check_side(Side::Right)
                .label(title);
            let menu = items(menu, false).separator();
            menu.submenu("Always", window, cx, move |menu, _, _| items(menu, true))
        });
        let closed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.menu = None;
            this.focus.focus(window, cx);
            cx.notify();
        });
        menu.focus_handle(cx).focus(window, cx);
        self.menu = Some((menu, closed));
        cx.notify();
    }
}

impl Render for ProgramChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = SharedString::from(stream_name(&self.stream));
        let dragged = cx.has_active_drag()
            && (self.moving.dragged.borrow().as_ref()).is_some_and(|d| d.0.id == self.stream.id);
        let mut chip = Button::new(("program", self.stream.id))
            .xsmall()
            .w_full()
            .h_6()
            .bg(cx.theme().muted)
            .track_focus(&self.focus)
            .accessibility_label(format!("{name}: choose a channel"))
            .tooltip(format!(
                "{}\nDrag it to another channel, or press to choose one",
                rule_text(&self.stream.program)
            ))
            .when(dragged, |chip| chip.opacity(0.4))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(letter(&self.stream, cx))
                    .child(div().min_w_0().truncate().child(name.clone())),
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_menu(window, cx)));
        let last = self.moving.dragged.clone();
        let program = DraggedProgram(self.stream.clone());
        (chip.interactivity()).on_drag(program, move |program: &DraggedProgram, offset, _, cx| {
            *last.borrow_mut() = Some(program.clone());
            let label = DragLabel::new(name.clone()).at(offset);
            cx.new(|_| label)
        });
        let menu = self.menu.as_ref().map(|(menu, _)| menu.clone());
        let this = cx.weak_entity();
        div()
            .id(("chip", self.stream.id))
            .test_support()
            .w_full()
            .child(
                Popover::new("menu")
                    .appearance(false)
                    .overlay_closable(false)
                    // The left button also drags, so it opens the menu when released.
                    .mouse_button(MouseButton::Right)
                    .trigger_style(StyleRefinement::default().w_full())
                    .trigger(chip)
                    .open(menu.is_some())
                    .on_open_change(move |open, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            if !*open {
                                this.menu = None;
                                cx.notify();
                            } else if this.menu.is_none() {
                                this.open_menu(window, cx);
                            }
                        });
                    })
                    .content(move |_, _, _| div().children(menu.clone())),
            )
    }
}

/// The programs of one place, by stream.
pub struct Chips {
    mixer: Entity<MixerStore>,
    moving: Moving,
    chips: HashMap<u64, Entity<ProgramChip>>,
}

impl Chips {
    pub fn new(mixer: Entity<MixerStore>, moving: Moving) -> Self {
        Self {
            mixer,
            moving,
            chips: HashMap::new(),
        }
    }

    pub fn show<'a>(
        &mut self,
        streams: impl IntoIterator<Item = &'a StreamStatus>,
        cx: &mut App,
    ) -> Vec<Entity<ProgramChip>> {
        let mut old = std::mem::take(&mut self.chips);
        let mut list = Vec::new();
        for stream in streams {
            let chip = old.remove(&stream.id).unwrap_or_else(|| {
                let (mixer, moving) = (self.mixer.clone(), self.moving.clone());
                cx.new(|cx| ProgramChip::new(stream.clone(), mixer, moving, cx))
            });
            chip.update(cx, |chip, cx| {
                if chip.stream != *stream {
                    chip.stream = stream.clone();
                    cx.notify();
                }
            });
            self.chips.insert(stream.id, chip.clone());
            list.push(chip);
        }
        list
    }
}

/// How a place looks that takes programs.
pub fn drop_style(
    style: StyleRefinement,
    _: &DraggedProgram,
    _: &mut Window,
    cx: &mut App,
) -> StyleRefinement {
    style
        .bg(cx.theme().primary.opacity(0.1))
        .border_color(cx.theme().primary)
}
