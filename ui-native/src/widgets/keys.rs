// SPDX-License-Identifier: MIT
//! The keys of a device as it looks (`DeviceLayout`), as wide as there is room: the keyboard
//! whose keys get colors, and the board on which actions are placed.
//!
//! [`KeysState`] is an entity with the layout, the selection and the key the arrow keys are
//! at. [`Keys`] is the element; its owner says with a [`KeyFace`] what each key shows.
//!
//! ```ignore
//! let keys = cx.new(|cx| KeysState::new(layout, Selection::Many, cx));
//! cx.subscribe(&keys, |this, keys, event: &KeysEvent, cx| …).detach();
//! // in render:
//! Keys::new(&self.keys, "Keyboard").face(|key, _| match colors.get(&key.id) {
//!     Some(color) => KeyFace::new().fill(*color),
//!     None => KeyFace::new(),
//! })
//! ```
//!
//! The board also takes and gives what is dragged ([`Keys::on_drop`], [`Keys::on_drag`]). The
//! way without dragging: with [`Keys::armed`] the keys look like places to put something, and
//! [`KeysEvent::Press`] says which one was chosen.
//!
//! Keys: Tab goes to the board, arrows, Home and End go over the keys. Enter and Space press a
//! key. With [`Selection::Many`], they add it to the selection or take it out; Shift and arrows
//! select a block, Ctrl+A all. Escape selects nothing.

mod face;
mod geometry;

use std::any::Any;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Context, Div, ElementId, Entity, EventEmitter, FocusHandle, Hsla,
    KeyDownEvent, Modifiers, Pixels, Point, Role, SharedString, Stateful, TestSupportExt as _,
    TextRun, Window, container_query, div, px, size,
};
use ogm_plugin_api::schema::{DeviceLayout, LayoutKey};

pub use face::{KeyFace, KeyShape, text_on};
use geometry::Direction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// One key, or none.
    One,
    /// Any number: Ctrl and Shift add to it.
    Many,
}

/// What the user did. [`KeysState`] has changed already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeysEvent {
    /// Other keys are selected.
    Select,
    /// A click, Enter or Space on this key, after the selection changed.
    Press(String),
}

pub struct KeysState {
    layout: Rc<DeviceLayout>,
    selection: Selection,
    /// In the order they were selected.
    selected: Vec<String>,
    /// Keys that are only drawn.
    inert: HashSet<String>,
    /// Where the arrow keys are.
    cursor: Option<usize>,
    /// Where a block starts.
    anchor: Option<usize>,
    focus: FocusHandle,
}

impl EventEmitter<KeysEvent> for KeysState {}

impl KeysState {
    pub fn new(layout: DeviceLayout, selection: Selection, cx: &mut Context<Self>) -> Self {
        Self {
            layout: Rc::new(layout),
            selection,
            selected: Vec::new(),
            inert: HashSet::new(),
            cursor: None,
            anchor: None,
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    pub fn layout(&self) -> &DeviceLayout {
        &self.layout
    }

    /// Shows other keys. Those selected stay so, if they are there.
    pub fn set_layout(&mut self, layout: DeviceLayout, cx: &mut Context<Self>) {
        if *self.layout == layout {
            return;
        }
        self.layout = Rc::new(layout);
        let keys = &self.layout.keys;
        self.selected
            .retain(|id| keys.iter().any(|key| key.id == *id));
        (self.cursor, self.anchor) = (None, None);
        cx.notify();
    }

    /// Keys that cannot be used, as those without a control.
    pub fn set_inert(&mut self, ids: impl IntoIterator<Item = String>, cx: &mut Context<Self>) {
        let ids: HashSet<_> = ids.into_iter().collect();
        if ids != self.inert {
            self.selected.retain(|id| !ids.contains(id));
            self.inert = ids;
            cx.notify();
        }
    }

    /// The ids of the selected keys, the first selected first.
    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selected.iter().any(|s| s == id)
    }

    /// Sends no event.
    pub fn set_selected(&mut self, ids: impl IntoIterator<Item = String>, cx: &mut Context<Self>) {
        self.selected = ids.into_iter().collect();
        cx.notify();
    }

    /// For a button, as Ctrl+A.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let all = (0..self.layout.keys.len()).collect();
        self.select(all, cx);
    }

    /// For a button, as Escape.
    pub fn select_none(&mut self, cx: &mut Context<Self>) {
        self.select(Vec::new(), cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    fn usable(&self, index: usize) -> bool {
        !self.inert.contains(&self.layout.keys[index].id)
    }

    fn index(&self, id: &str) -> Option<usize> {
        self.layout.keys.iter().position(|key| key.id == id)
    }

    /// The key the arrow keys are at; at first the selected one, or the first.
    fn cursor(&self) -> Option<usize> {
        let selected = || self.selected.first().and_then(|id| self.index(id));
        let mut all = 0..self.layout.keys.len();
        (self.cursor.or_else(selected))
            .filter(|i| self.usable(*i))
            .or_else(|| all.find(|i| self.usable(*i)))
    }

    fn select(&mut self, keys: Vec<usize>, cx: &mut Context<Self>) {
        let ids: Vec<String> = (keys.into_iter())
            .filter(|i| self.usable(*i))
            .map(|i| self.layout.keys[i].id.clone())
            .collect();
        if ids != self.selected {
            self.selected = ids;
            cx.emit(KeysEvent::Select);
        }
        cx.notify();
    }

    /// A click, or Enter or Space (`by_key`).
    fn press(&mut self, index: usize, m: Modifiers, by_key: bool, cx: &mut Context<Self>) {
        let many = self.selection == Selection::Many;
        let id = self.layout.keys[index].id.clone();
        if many && m.shift {
            self.block_to(index, cx);
        } else {
            self.anchor = Some(index);
            if many && (by_key || m.control || m.platform) {
                let mut keys: Vec<_> = self.selected.iter().filter_map(|s| self.index(s)).collect();
                if self.is_selected(&id) {
                    keys.retain(|i| *i != index);
                } else {
                    keys.push(index);
                }
                self.select(keys, cx);
            } else {
                self.select(vec![index], cx);
            }
        }
        self.cursor = Some(index);
        cx.emit(KeysEvent::Press(id));
    }

    /// Selects from where the selection started to here.
    fn block_to(&mut self, index: usize, cx: &mut Context<Self>) {
        let anchor = *self.anchor.get_or_insert(index);
        let mut keys = geometry::block(&self.layout.keys, anchor, index);
        // The value shown for several keys is the one of the first.
        if let Some(at) = keys.iter().position(|i| *i == anchor) {
            keys[..=at].rotate_right(1);
        }
        self.select(keys, cx);
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (e.keystroke.key.as_str(), e.keystroke.modifiers);
        let many = self.selection == Selection::Many;
        if key == "escape" {
            // Nothing to give up: it may close what the board is in.
            if cx.stop_active_drag(window) {
                cx.stop_propagation();
            } else if !self.selected.is_empty() {
                self.select_none(cx);
                cx.stop_propagation();
            }
            return;
        }
        if key == "a" && m.secondary(cx) && many {
            self.select_all(cx);
            cx.stop_propagation();
            return;
        }
        let Some(at) = self.cursor() else {
            return;
        };
        if m.control || m.alt || m.platform {
            return;
        }
        let keys = &self.layout.keys;
        let usable = |i| self.usable(i);
        let go = |direction| geometry::next(keys, at, direction, usable);
        let to = match key {
            "left" => go(Direction::Left),
            "right" => go(Direction::Right),
            "up" => go(Direction::Up),
            "down" => go(Direction::Down),
            "home" => Some(geometry::row_end(keys, at, false, usable)),
            "end" => Some(geometry::row_end(keys, at, true, usable)),
            "enter" | "space" => {
                if !e.is_held {
                    self.press(at, Modifiers::none(), true, cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        // At the edge the page must not scroll instead.
        cx.stop_propagation();
        let to = to.unwrap_or(at);
        if many && m.shift {
            self.anchor.get_or_insert(at);
            self.block_to(to, cx);
        } else {
            self.anchor = Some(to);
        }
        self.cursor = Some(to);
        cx.notify();
    }
}

type Face = Box<dyn Fn(&LayoutKey, &App) -> KeyFace>;
/// Adds to the element of a key what its owner wants from it.
type Extra = Box<dyn Fn(&LayoutKey, Stateful<Div>, &mut App) -> Stateful<Div>>;

#[derive(IntoElement)]
pub struct Keys {
    state: Entity<KeysState>,
    label: SharedString,
    face: Face,
    extras: Vec<Extra>,
    unit: (Pixels, Pixels),
    armed: bool,
}

impl Keys {
    /// `label` says what the keys are of, for screen readers.
    pub fn new(state: &Entity<KeysState>, label: impl Into<SharedString>) -> Self {
        Self {
            state: state.clone(),
            label: label.into(),
            face: Box::new(|_, _| KeyFace::new()),
            extras: Vec::new(),
            unit: (px(30.), px(64.)),
            armed: false,
        }
    }

    /// What a key shows.
    pub fn face(mut self, face: impl Fn(&LayoutKey, &App) -> KeyFace + 'static) -> Self {
        self.face = Box::new(face);
        self
    }

    /// How large a key of size 1 may be. Within this the keys take the whole width; if that is
    /// too little for the smallest, they scroll sideways. 30 to 64 pixels at first, which is
    /// for a keyboard; keys with titles need about 68 to 104 ([`Self::for_titles`]).
    pub fn unit(mut self, least: Pixels, most: Pixels) -> Self {
        self.unit = (least, most);
        self
    }

    /// Large enough to read the names of actions.
    pub fn for_titles(self) -> Self {
        self.unit(px(68.), px(104.))
    }

    /// Something waits to be placed: every key shows that it is a place for it.
    pub fn armed(mut self, armed: bool) -> Self {
        self.armed = armed;
        self
    }

    /// Lets a `T` be dropped on the keys for which `can` is true.
    pub fn on_drop<T: 'static>(
        mut self,
        can: impl Fn(&str, &T, &App) -> bool + 'static,
        drop: impl Fn(&str, &T, &mut Window, &mut App) + 'static,
    ) -> Self {
        let (can, drop) = (Rc::new(can), Rc::new(drop));
        self.extras.push(Box::new(move |key, element, _| {
            let id: SharedString = key.id.clone().into();
            let (can, drop) = (can.clone(), drop.clone());
            let (over, target) = ((can.clone(), id.clone()), id.clone());
            element
                .drag_over::<T>(move |style, value, _, cx| {
                    if !over.0(&over.1, value, cx) {
                        return style;
                    }
                    let theme = cx.theme();
                    style
                        .border_dashed()
                        .border_color(theme.primary)
                        .bg(theme.primary.opacity(0.2))
                })
                .can_drop(move |value: &dyn Any, _, cx| {
                    (value.downcast_ref::<T>()).is_some_and(|value| can(&target, value, cx))
                })
                .on_drop(move |value: &T, window, cx| drop(&id, value, window, cx))
        }));
        self
    }

    /// Lets keys be dragged: `value` gives what is dragged and the text at the pointer, `None`
    /// for a key that has nothing.
    pub fn on_drag<T: 'static>(
        mut self,
        value: impl Fn(&LayoutKey, &App) -> Option<(T, SharedString)> + 'static,
    ) -> Self {
        self.extras
            .push(Box::new(move |key, element, cx| match value(key, cx) {
                Some((value, text)) => element.on_drag(value, move |_, offset, _, cx| {
                    let label = DragLabel::new(text.clone()).at(offset);
                    cx.new(|_| label)
                }),
                None => element,
            }));
        self
    }
}

impl RenderOnce for Keys {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.read(cx);
        let focused = state.focus.is_focused(window) && window.last_input_was_keyboard();
        let (focus, layout) = (state.focus.clone(), state.layout.clone());
        let cursor = focused.then(|| state.cursor()).flatten();
        let looks: Vec<Look> = (layout.keys.iter().enumerate())
            .map(|(i, key)| Look {
                face: (self.face)(key, cx),
                usable: state.usable(i),
                selected: state.is_selected(&key.id),
                cursor: cursor == Some(i),
                armed: self.armed,
            })
            .collect();
        let (width, height) = (layout.width.max(0.1), layout.height.max(0.1));
        let (least, most) = self.unit;
        let (state, extras) = (self.state.clone(), self.extras);
        let board = container_query(move |size, window, cx| {
            let unit = size.width / width;
            let keys: Vec<_> = (looks.into_iter().enumerate())
                .map(|(i, look)| {
                    let key = &layout.keys[i];
                    let element = key_cap(i, key, look, unit, &state, window, cx);
                    let extras = extras.iter();
                    extras
                        .fold(element, |e, extra| extra(key, e, cx))
                        .test_support()
                })
                .collect();
            div().relative().size_full().children(keys)
        });
        let id = ElementId::from(("keys", self.state.entity_id()));
        div()
            .id(id)
            .test_support()
            .role(Role::ListBox)
            .aria_label(self.label)
            .track_focus(&focus)
            .on_key_down(window.listener_for(&self.state, |this, e, window, cx| {
                this.key(e, window, cx);
            }))
            .w_full()
            .p_1p5()
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted.opacity(0.5))
            // The wheel still scrolls the page.
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .child(
                div()
                    .w_full()
                    .min_w(least * width)
                    .max_w(most * width)
                    .mx_auto()
                    .aspect_ratio(width / height)
                    .child(board),
            )
            // Tells the page where it is, which scrolls to what gets the focus.
            .a11y_disabled(false)
    }
}

struct Look {
    face: KeyFace,
    usable: bool,
    selected: bool,
    cursor: bool,
    armed: bool,
}

fn key_cap(
    index: usize,
    key: &LayoutKey,
    look: Look,
    unit: Pixels,
    state: &Entity<KeysState>,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let face = &look.face;
    let gap = (unit * 0.08).clamp(px(2.), px(6.));
    let (width, height) = (unit * key.w - gap, unit * key.h - gap);
    let content = face.has_content();
    let text = match face.fill {
        Some(color) => text_on(color),
        None if content => theme.foreground,
        None => theme.muted_foreground,
    };
    let border = if face.problem {
        theme.danger
    } else if look.selected || face.marked || (look.armed && look.usable) {
        theme.primary
    } else if content || face.fill.is_some() {
        theme.muted_foreground.opacity(0.6)
    } else {
        theme.border
    };
    let back = match face.fill {
        Some(color) => color,
        None if face.marked => theme.primary.opacity(0.15),
        None if content => theme.background,
        None => theme.secondary.opacity(0.4),
    };
    let radius = match face.shape {
        KeyShape::Key => (unit * 0.12).clamp(px(3.), px(8.)),
        KeyShape::Dial => height / 2.,
        KeyShape::Strip => px(3.),
    };
    let label = face::label(key);
    let name = face.name.clone().unwrap_or_else(|| match &face.title {
        Some(title) => format!("{label}: {title}").into(),
        None => label.clone(),
    });
    let room = (width - px(2.), height - px(2.)); // without the border
    let (inside, fits) = face::draw(key, face, room, text, window, cx);
    let tooltip = (face.tooltip.clone()).or_else(|| (!fits).then(|| name.clone()));
    let element = div()
        .id(SharedString::from(format!("key-{}", key.id)))
        .role(Role::ListBoxOption)
        .aria_label(name)
        .aria_selected(look.selected)
        .aria_position_in_set(index + 1)
        .absolute()
        .left(unit * key.x + gap / 2.)
        .top(unit * key.y + gap / 2.)
        .w(width)
        .h(height)
        .rounded(radius)
        .border_1()
        .border_color(border)
        .bg(back)
        .child(inside)
        .when(look.armed && look.usable && !look.selected, |this| {
            this.border_dashed()
        })
        .when(look.selected, |this| {
            this.child(ring(px(1.), px(2.), radius, theme.primary))
        })
        .when(look.cursor, |this| {
            this.child(ring(px(4.), px(2.), radius, theme.ring))
        })
        .when_some(tooltip, |this, text| {
            this.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        });
    if !look.usable {
        return element.opacity(0.5);
    }
    let hover = theme.foreground.opacity(0.7);
    let state = state.clone();
    element
        .cursor_pointer()
        .when(!look.selected && !face.problem, |this| {
            this.hover(move |style| style.border_color(hover))
        })
        .on_click(move |e: &ClickEvent, _, cx| {
            let m = e.modifiers();
            state.update(cx, |this, cx| this.press(index, m, false, cx));
        })
}

/// A frame around a key, `out` pixels away from its edge.
fn ring(out: Pixels, width: Pixels, radius: Pixels, color: Hsla) -> Div {
    // From inside the border.
    let out = -(out + width);
    div()
        .absolute()
        .top(out)
        .left(out)
        .right(out)
        .bottom(out)
        .rounded(radius - out)
        .border_2()
        .border_color(color)
}

/// What is at the pointer during a drag: one line of text that is never squeezed.
pub struct DragLabel {
    text: SharedString,
    icon: Option<IconName>,
    offset: Point<Pixels>,
}

impl DragLabel {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            icon: None,
            offset: Point::default(),
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Where in the dragged element it was taken: what `on_drag` gives. The label is then
    /// beside the pointer and not at the element's corner.
    pub fn at(mut self, offset: Point<Pixels>) -> Self {
        self.offset = offset;
        self
    }

    fn text_width(&self, window: &Window) -> Pixels {
        let run = TextRun {
            len: self.text.len(),
            font: window.text_style().font(),
            color: gpui_kit::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let size = window.rem_size() * 0.875; // `text_sm`
        let line = window
            .text_system()
            .shape_line(self.text.clone(), size, &[run], None);
        line.width()
    }
}

impl Render for DragLabel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Below and right of the pointer, or on the other side where the window ends.
        let icon = if self.icon.is_some() { px(22.) } else { px(0.) };
        let size = size(self.text_width(window) + px(17.) + icon, px(30.));
        let (at, window_size) = (window.mouse_position(), window.viewport_size());
        let beside = |at: Pixels, size: Pixels, end: Pixels| {
            let (after, before) = (px(12.), -px(4.) - size);
            if at + after + size > end {
                before
            } else {
                after
            }
        };
        let theme = cx.theme();
        let label = h_flex()
            .flex_none()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .bg(theme.primary)
            .text_color(theme.primary_foreground)
            .text_sm()
            .whitespace_nowrap()
            .shadow_md()
            .children(self.icon.map(Icon::new))
            .child(self.text.clone());
        div()
            .flex()
            .ml(self.offset.x + beside(at.x, size.width, window_size.width))
            .mt(self.offset.y + beside(at.y, size.height, window_size.height))
            .child(label)
    }
}
