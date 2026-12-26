// SPDX-License-Identifier: MIT
//! Points on a plane, to drag: the curve of a fan, and the bands of the mixer's equalizer.
//!
//! [`Curve`] is a view that keeps its points. It changes them itself and says so with
//! [`CurveEvent`]; its owner reads [`Curve::points`] and may answer with
//! [`Curve::set_points`], also during a drag (rounded or refused values).
//!
//! - **A setting** of the kind `curve`: [`Curve::of_kind`], [`Curve::set_value`] and
//!   [`Curve::value`]. The points stay in order and a line connects them.
//! - **An equalizer:** [`Curve::free`] for points in any order and without a line. The owner
//!   calculates the response at [`Axis::samples`] and draws it with [`Curve::set_lines`]. A
//!   third value ([`Curve::third`]), the Q, changes with the wheel, Shift and dragging, and
//!   Page up and down.
//!
//! Keys, on a point: arrows move it (with Shift a little), Delete removes it, Insert adds one
//! after it. Tab goes to the next point, Escape gives up a drag.

mod axis;
mod paint;

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Bounds, Context, CursorStyle, DispatchPhase, EventEmitter, FocusHandle, KeyDownEvent,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role,
    ScrollEvent, SharedString, Subscription, TestSupportExt as _, Window, canvas, div, px,
    relative,
};
use ogm_plugin_api::schema::{Kind, Value};

pub use axis::Axis;

use crate::ui::muted;
use paint::Picture;

/// Dragging by this much goes from one end of the third value to the other.
const THIRD_TRAVEL: f64 = 300.;
/// Part of the third value's range for one key press or notch of the wheel.
const THIRD_STEP: f64 = 1. / 50.;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CurvePoint {
    pub x: f64,
    pub y: f64,
    /// The third value; means nothing without [`Curve::third`].
    pub z: f64,
    /// Moves only sideways, as a band without a gain.
    pub fixed_y: bool,
    /// Written in the point: a number, a letter.
    pub mark: Option<SharedString>,
    /// Its name; "Point 1" without one.
    pub name: Option<SharedString>,
    /// Its values in words, if the axes do not say it all.
    pub text: Option<SharedString>,
}

impl CurvePoint {
    pub fn new(x: f64, y: f64) -> Self {
        Self {
            x,
            y,
            ..Self::default()
        }
    }

    pub fn z(mut self, z: f64) -> Self {
        self.z = z;
        self
    }

    pub fn fixed_y(mut self, fixed: bool) -> Self {
        self.fixed_y = fixed;
        self
    }

    pub fn mark(mut self, mark: impl Into<SharedString>) -> Self {
        self.mark = Some(mark.into());
        self
    }

    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }
}

/// A line to look at, through any values. What is outside the axes is drawn at the edge.
#[derive(Debug, Clone, PartialEq)]
pub struct CurveLine {
    points: Vec<(f64, f64)>,
    dashed: bool,
    fill_to: Option<f64>,
}

impl CurveLine {
    pub fn new(points: impl IntoIterator<Item = (f64, f64)>) -> Self {
        Self {
            points: points.into_iter().collect(),
            dashed: false,
            fill_to: None,
        }
    }

    /// Thin and pale: beside the main line.
    pub fn dashed(mut self) -> Self {
        self.dashed = true;
        self
    }

    /// Fills the room between the line and this value.
    pub fn fill_to(mut self, y: f64) -> Self {
        self.fill_to = Some(y);
        self
    }
}

/// What the user did. The curve has changed already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveEvent {
    /// Another point is selected, or none.
    Select(Option<usize>),
    /// This point moved, or its third value changed. Many of them during a drag.
    Change(usize),
    /// A point was added at this place in [`Curve::points`]. It has only its values.
    Add(usize),
    /// The point at this place was removed.
    Remove(usize),
    /// The end of a drag.
    Release,
}

struct Drag {
    index: usize,
    last: Point<Pixels>,
    /// The three values as positions on their axes, before they are limited and rounded.
    raw: [f64; 3],
    /// To give up the drag.
    start: CurvePoint,
}

pub struct Curve {
    label: SharedString,
    x: Axis,
    y: Axis,
    z: Option<Axis>,
    points: Vec<CurvePoint>,
    lines: Vec<CurveLine>,
    /// The points are in order of x, and a line connects them.
    ordered: bool,
    min_points: usize,
    max_points: usize,
    height: Pixels,
    controls: bool,
    disabled: bool,
    selected: Option<usize>,
    hovered: Option<usize>,
    drag: Option<Drag>,
    /// Where the plot was drawn.
    plot: Rc<Cell<Bounds<Pixels>>>,
    /// One per point, by place.
    handles: Vec<(FocusHandle, Subscription)>,
}

impl EventEmitter<CurveEvent> for Curve {}

impl Curve {
    /// Points in order of x with a line through them. `label` says what the curve is, for
    /// screen readers.
    pub fn new(label: impl Into<SharedString>, x: Axis, y: Axis) -> Self {
        Self {
            label: label.into(),
            x,
            y,
            z: None,
            points: Vec::new(),
            lines: Vec::new(),
            ordered: true,
            min_points: 0,
            max_points: usize::MAX,
            height: px(260.),
            controls: false,
            disabled: false,
            selected: None,
            hovered: None,
            drag: None,
            plot: Rc::default(),
            handles: Vec::new(),
        }
    }

    /// The editor of a setting, with buttons and a hint. `None`: not a curve.
    pub fn of_kind(label: impl Into<SharedString>, kind: &Kind) -> Option<Self> {
        let Kind::Curve {
            x,
            y,
            min_points,
            max_points,
        } = kind
        else {
            return None;
        };
        let curve = Self::new(label, x.into(), y.into());
        Some(curve.limits(*min_points, *max_points).controls())
    }

    /// Points in any order, with no line of their own.
    pub fn free(mut self) -> Self {
        self.ordered = false;
        self
    }

    /// Every point has a third value on this axis, which is not drawn.
    pub fn third(mut self, axis: Axis) -> Self {
        self.z = Some(axis);
        self
    }

    /// How many points there must be, and can be.
    pub fn limits(mut self, min: usize, max: usize) -> Self {
        (self.min_points, self.max_points) = (min, max);
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    /// Buttons to add and remove a point, and a hint, below the curve.
    pub fn controls(mut self) -> Self {
        self.controls = true;
        self
    }

    // ---- for the owner -------------------------------------------------------------------

    pub fn points(&self) -> &[CurvePoint] {
        &self.points
    }

    /// Shows other points. The selection stays at its place; a drag goes on, unless there are
    /// more or fewer points now. Sends no event.
    pub fn set_points(&mut self, points: Vec<CurvePoint>, cx: &mut Context<Self>) {
        if points == self.points {
            return;
        }
        if points.len() != self.points.len() {
            self.drag = None;
            self.hovered = None;
        }
        self.points = points;
        self.selected = self.selected.filter(|i| *i < self.points.len());
        cx.notify();
    }

    /// The points as the value of a setting.
    pub fn value(&self) -> Value {
        // Whole numbers without a fraction, so that they equal what a config file has.
        let number = |v: f64| {
            if v.fract() == 0. && v.abs() < 1e15 {
                Value::from(v as i64)
            } else {
                Value::from(v)
            }
        };
        (self.points.iter())
            .map(|p| Value::from(vec![number(p.x), number(p.y)]))
            .collect()
    }

    /// Shows the value of a setting. What is not a point is left out.
    pub fn set_value(&mut self, value: &Value, cx: &mut Context<Self>) {
        let point = |v: &Value| Some(CurvePoint::new(v.get(0)?.as_f64()?, v.get(1)?.as_f64()?));
        let points = value.as_array().into_iter().flatten().filter_map(point);
        self.set_points(points.collect(), cx);
    }

    /// Lines under the points, the first at the bottom.
    pub fn set_lines(&mut self, lines: Vec<CurveLine>, cx: &mut Context<Self>) {
        if lines != self.lines {
            self.lines = lines;
            cx.notify();
        }
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if disabled != self.disabled {
            self.disabled = disabled;
            self.drag = None;
            cx.notify();
        }
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn x_axis(&self) -> &Axis {
        &self.x
    }

    /// Selects a point without moving the focus to it, as when its row in a list is used.
    /// Sends no event.
    pub fn set_selected(&mut self, selected: Option<usize>, cx: &mut Context<Self>) {
        let selected = selected.filter(|i| *i < self.points.len());
        if selected != self.selected {
            self.selected = selected;
            cx.notify();
        }
    }

    /// The y of the line at `x`: straight between the points, level beyond them.
    pub fn y_at(&self, x: f64) -> Option<f64> {
        let after = self.points.iter().position(|p| p.x >= x);
        Some(match after {
            None => self.points.last()?.y,
            Some(0) => self.points[0].y,
            Some(i) => {
                let (a, b) = (&self.points[i - 1], &self.points[i]);
                a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x)
            }
        })
    }

    /// Adds a point after the selected one, or where there is the most room. For a button.
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Between these, as positions: the ends of the axis and the points.
        let mut stops: Vec<f64> = self.points.iter().map(|p| self.x.position(p.x)).collect();
        stops.sort_by(f64::total_cmp);
        stops.insert(0, 0.);
        stops.push(1.);
        let room = |i: usize| stops[i + 1] - stops[i];
        let after = self
            .selected
            .filter(|_| self.ordered)
            .map(|i| i + 1)
            .filter(|i| room(*i) >= 0.05);
        let widest = || (0..stops.len() - 1).max_by(|a, b| room(*a).total_cmp(&room(*b)));
        let Some(gap) = after.or_else(widest) else {
            return;
        };
        let x = self.x.value_at((stops[gap] + stops[gap + 1]) / 2.);
        let middle = (self.y.min() + self.y.max()) / 2.;
        let y = if self.ordered {
            self.y_at(x).unwrap_or(middle)
        } else {
            middle
        };
        self.add_at(x, y, window, cx);
    }

    /// Adds a point and moves the focus there, if there may be one more and there is room.
    pub fn add_at(&mut self, x: f64, y: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.points.len() >= self.max_points {
            return;
        }
        let mut x = self.x.round(x).clamp(self.x.min(), self.x.max());
        let y = self.y.round(y).clamp(self.y.min(), self.y.max());
        let index = if self.ordered {
            let index = self.points.partition_point(|p| p.x < x);
            let (low, high) = self.between(index, index);
            if low > high {
                return;
            }
            x = x.clamp(low, high);
            index
        } else {
            self.points.len()
        };
        self.points.insert(index, CurvePoint::new(x, y));
        self.hovered = None;
        self.drag = None;
        cx.emit(CurveEvent::Add(index));
        self.focus_point(index, window, cx);
    }

    /// Removes a point, unless as many must stay.
    pub fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || !self.can_remove() || index >= self.points.len() {
            return;
        }
        self.points.remove(index);
        self.hovered = None;
        self.drag = None;
        cx.emit(CurveEvent::Remove(index));
        if self.points.is_empty() {
            self.select(None, cx);
        } else {
            self.focus_point(index.min(self.points.len() - 1), window, cx);
        }
    }

    fn can_remove(&self) -> bool {
        self.points.len() > self.min_points
    }

    fn focus_point(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_handles(window, cx);
        self.select(Some(index), cx);
        if let Some((handle, _)) = self.handles.get(index) {
            handle.focus(window, cx);
        }
        cx.notify();
    }

    fn select(&mut self, selected: Option<usize>, cx: &mut Context<Self>) {
        if selected != self.selected {
            self.selected = selected;
            cx.emit(CurveEvent::Select(selected));
            cx.notify();
        }
    }

    fn sync_handles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.handles.truncate(self.points.len());
        for i in self.handles.len()..self.points.len() {
            let handle = cx.focus_handle().tab_index(i as isize).tab_stop(true);
            // Tab selects as a click does.
            let focused = cx.on_focus(&handle, window, move |this, _, cx| {
                this.select(Some(i), cx);
            });
            self.handles.push((handle, focused));
        }
    }

    // ---- moving --------------------------------------------------------------------------

    /// Where x may be between the points before `before` and from `after` on.
    fn between(&self, before: usize, after: usize) -> (f64, f64) {
        let gap = self.x.gap();
        let low = before.checked_sub(1).map(|i| self.points[i].x + gap);
        let high = self.points.get(after).map(|p| p.x - gap);
        (
            low.unwrap_or(self.x.min()).max(self.x.min()),
            high.unwrap_or(self.x.max()).min(self.x.max()),
        )
    }

    /// Moves a point as far as it may go.
    fn place(&mut self, index: usize, [x, y, z]: [f64; 3], cx: &mut Context<Self>) {
        let Some(old) = self.points.get(index).cloned() else {
            return;
        };
        // A point outside the axes, as a band that the preamp moved there, stays where it is
        // until it is moved back in.
        let limit = |v: f64, old: f64, low: f64, high: f64| v.max(low.min(old)).min(high.max(old));
        let (low, high) = if self.ordered {
            self.between(index, index + 1)
        } else {
            (self.x.min(), self.x.max())
        };
        let mut new = old.clone();
        if x != old.x {
            new.x = limit(self.x.round(x), old.x, low, high);
        }
        if y != old.y && !old.fixed_y {
            new.y = limit(self.y.round(y), old.y, self.y.min(), self.y.max());
        }
        if let Some(axis) = &self.z
            && z != old.z
        {
            new.z = axis.round(z).clamp(axis.min(), axis.max());
        }
        if new != old {
            self.points[index] = new;
            cx.emit(CurveEvent::Change(index));
            cx.notify();
        }
    }

    /// Changes the third value by a part of its range.
    fn turn(&mut self, index: usize, by: f64, cx: &mut Context<Self>) {
        let (Some(axis), Some(p)) = (&self.z, self.points.get(index)) else {
            return;
        };
        let z = axis.value_at((axis.position(p.z) + by).clamp(0., 1.));
        let to = [p.x, p.y, z];
        self.place(index, to, cx);
    }

    fn start_drag(&mut self, index: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(p) = self.points.get(index) else {
            return;
        };
        let z = self.z.as_ref().map_or(0., |axis| axis.position(p.z));
        self.drag = Some(Drag {
            index,
            last: at,
            raw: [self.x.position(p.x), self.y.position(p.y), z],
            start: p.clone(),
        });
        cx.notify();
    }

    fn drag_to(&mut self, at: Point<Pixels>, modifiers: Modifiers, cx: &mut Context<Self>) {
        let plot = self.plot.get().size;
        let Some(drag) = &mut self.drag else {
            return;
        };
        let by = at - drag.last;
        drag.last = at;
        let Some(p) = self.points.get(drag.index) else {
            return;
        };
        // An axis along which the pointer did not move keeps its value as it is, not rounded.
        let mut to = [p.x, p.y, p.z];
        match &self.z {
            Some(axis) if modifiers.shift || modifiers.alt => {
                let moved = -f64::from(f32::from(by.y)) / THIRD_TRAVEL;
                drag.raw[2] = (drag.raw[2] + moved).clamp(0., 1.);
                if moved != 0. {
                    to[2] = axis.value_at(drag.raw[2]);
                }
            }
            _ => {
                let (dx, dy) = (by.x / plot.width, by.y / plot.height);
                drag.raw[0] += f64::from(dx);
                drag.raw[1] -= f64::from(dy);
                if dx != 0. {
                    to[0] = self.x.value_at(drag.raw[0]);
                }
                if dy != 0. {
                    to[1] = self.y.value_at(drag.raw[1]);
                }
            }
        }
        let index = drag.index;
        self.place(index, to, cx);
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.emit(CurveEvent::Release);
            cx.notify();
        }
    }

    /// Escape: back to where the point was.
    fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(Drag { index, start, .. }) = self.drag.take() {
            if let Some(p) = self.points.get_mut(index) {
                (p.x, p.y, p.z, p.text) = (start.x, start.y, start.z, start.text);
                cx.emit(CurveEvent::Change(index));
            }
            cx.emit(CurveEvent::Release);
            cx.notify();
        }
    }

    fn key(&mut self, e: &KeyDownEvent, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (e.keystroke.key.as_str(), e.keystroke.modifiers);
        if self.disabled || m.control || m.alt || m.platform {
            return;
        }
        let Some(p) = self.points.get(index) else {
            return;
        };
        let x = |by| [self.x.stepped(p.x, by, m.shift), p.y, p.z];
        let y = |by| [p.x, self.y.stepped(p.y, by, m.shift), p.z];
        match key {
            "left" => self.place(index, x(-1.), cx),
            "right" => self.place(index, x(1.), cx),
            "up" => self.place(index, y(1.), cx),
            "down" => self.place(index, y(-1.), cx),
            "pageup" if self.z.is_some() => self.turn(index, THIRD_STEP, cx),
            "pagedown" if self.z.is_some() => self.turn(index, -THIRD_STEP, cx),
            "delete" | "backspace" => self.remove(index, window, cx),
            "insert" => self.add(window, cx),
            "escape" if self.drag.is_some() => self.cancel_drag(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn wheel(&mut self, e: &ScrollEvent, index: usize, cx: &mut Context<Self>) {
        // Only on the selected point: it must not catch the page on its way.
        if self.disabled || self.z.is_none() || self.selected != Some(index) {
            return;
        }
        let notches = f64::from(e.delta.pixel_delta(px(20.)).y / px(20.)).clamp(-1., 1.);
        self.turn(index, notches * THIRD_STEP, cx);
        // A drag goes on from here.
        if let (Some(drag), Some(axis), Some(p)) = (&mut self.drag, &self.z, self.points.get(index))
        {
            drag.raw[2] = axis.position(p.z);
        }
        cx.stop_propagation();
    }

    // ---- drawing -------------------------------------------------------------------------

    /// What a point says, in words.
    fn text(&self, p: &CurvePoint) -> SharedString {
        (p.text.clone())
            .unwrap_or_else(|| format!("{}, {}", self.x.text(p.x), self.y.text(p.y)).into())
    }

    /// The lines of the owner, then the one through the points.
    fn all_lines(&self) -> Vec<CurveLine> {
        let mut lines = self.lines.clone();
        if let ([first, ..], true) = (self.points.as_slice(), self.ordered) {
            let last = &self.points[self.points.len() - 1];
            // Beyond the points the value stays.
            let ends = [
                [(self.x.min(), first.y), (first.x, first.y)],
                [(last.x, last.y), (self.x.max(), last.y)],
            ];
            lines.extend(ends.map(|end| CurveLine::new(end).dashed()));
            lines.push(CurveLine::new(self.points.iter().map(|p| (p.x, p.y))));
        }
        lines
    }

    fn background(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picture = Picture {
            x: self.x.clone(),
            y: self.y.clone(),
            lines: self.all_lines(),
        };
        let padding = paint::padding(&self.x, &self.y);
        let (cell, dragging, this) = (self.plot.clone(), self.drag.is_some(), cx.entity());
        canvas(
            move |bounds, _, _| cell.set(paint::plot(bounds, &padding)),
            move |bounds, (), window, cx| {
                picture.paint(bounds, window, cx);
                if !dragging {
                    return;
                }
                // The pointer may leave the curve and come back.
                window.set_window_cursor_style(CursorStyle::ClosedHand);
                let moved = this.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    moved.update(cx, |this, cx| match e.pressed_button {
                        Some(MouseButton::Left) => this.drag_to(e.position, e.modifiers, cx),
                        // It was released where we were not told.
                        _ => this.end_drag(cx),
                    });
                    cx.stop_propagation();
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        this.update(cx, |this, cx| this.end_drag(cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn handle(
        &self,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let p = &self.points[index];
        let handle = &self.handles[index].0;
        let selected = self.selected == Some(index);
        let ring = handle.is_focused(window) && window.last_input_was_keyboard();
        let name = (p.name.clone()).unwrap_or_else(|| format!("Point {}", index + 1).into());
        let dot = div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(if p.mark.is_some() { 20. } else { 14. }))
            .rounded_full()
            .border_2()
            .border_color(theme.primary)
            .text_xs()
            .map(|dot| {
                if selected {
                    dot.bg(theme.primary).text_color(theme.primary_foreground)
                } else {
                    dot.bg(theme.background).text_color(theme.foreground)
                }
            })
            .children(p.mark.clone());
        let (left, top) = self.fractions(p);
        div()
            .id(("curve-point", index))
            .test_support()
            .role(Role::Slider)
            .aria_label(name)
            .aria_value(self.text(p))
            .aria_numeric_value(p.y)
            .aria_min_numeric_value(self.y.min())
            .aria_max_numeric_value(self.y.max())
            .track_focus(handle)
            .absolute()
            .left(relative(left))
            .top(relative(top))
            // Larger than what is drawn, to be easy to hit.
            .size(px(28.))
            .ml(px(-14.))
            .mt(px(-14.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_2()
            .border_color(if ring {
                theme.ring
            } else {
                theme.ring.opacity(0.)
            })
            .when(!self.disabled, |this| this.cursor_grab())
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.hovered = Some(index);
                } else if this.hovered == Some(index) {
                    this.hovered = None;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.focus_point(index, window, cx);
                    if !this.disabled {
                        this.start_drag(index, e.position, cx);
                    }
                    // Not to the plot, where a double-click adds a point.
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.remove(index, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .on_scroll(cx.listener(move |this, e, _, cx| this.wheel(e, index, cx)))
            .on_key_down(cx.listener(move |this, e, window, cx| this.key(e, index, window, cx)))
            .child(dot)
            // Tells the page where it is, which scrolls to what gets the focus.
            .a11y_disabled(self.disabled)
    }

    /// A place in the plot from the left and the top, in its size.
    fn fractions(&self, p: &CurvePoint) -> (f32, f32) {
        let x = self.x.position(p.x).clamp(0., 1.);
        let y = self.y.position(p.y).clamp(0., 1.);
        (x as f32, 1. - y as f32)
    }

    /// The values of the point in use, beside it.
    fn readout(&self, window: &Window, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let by_keyboard = || {
            let focused = |(h, _): &(FocusHandle, _)| h.is_focused(window);
            let index = self.handles.iter().position(focused);
            index.filter(|_| window.last_input_was_keyboard())
        };
        let dragged = self.drag.as_ref().map(|d| d.index);
        let index = dragged.or_else(by_keyboard).or(self.hovered)?;
        let p = self.points.get(index)?;
        let (left, top) = self.fractions(p);
        let theme = cx.theme();
        let text = div()
            .flex_none()
            .whitespace_nowrap()
            .px_2()
            .py_0p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_xs()
            .shadow_md()
            .child(self.text(p));
        Some(
            div()
                .id("curve-readout")
                .test_support()
                .absolute()
                .left(relative(left))
                .top(relative(top))
                .mt(px(if top < 0.25 { 16. } else { -40. }))
                .w(px(0.))
                .flex()
                .map(|this| match left {
                    0.0..0.15 => this.justify_start(),
                    0.15..0.85 => this.justify_center(),
                    _ => this.justify_end(),
                })
                .child(text),
        )
    }

    fn below(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hint = "Drag a point, or use the arrow keys. Double-click to add one, right-click \
                    or Delete to remove it.";
        let full = self.points.len() >= self.max_points;
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("curve-add")
                    .label("Add point")
                    .outline()
                    .small()
                    .disabled(self.disabled || full)
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
            )
            .child(
                Button::new("curve-remove")
                    .label("Remove point")
                    .outline()
                    .small()
                    .disabled(self.disabled || !self.can_remove() || self.selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(index) = this.selected {
                            this.remove(index, window, cx);
                        }
                    })),
            )
            .child(muted(hint, cx).text_xs().flex_1().min_w(px(200.)))
    }
}

impl Render for Curve {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_handles(window, cx);
        let padding = paint::padding(&self.x, &self.y);
        // The selected point is over the others, so that it can be moved off another one.
        let mut order: Vec<usize> = (0..self.points.len()).collect();
        order.sort_by_key(|i| self.selected == Some(*i));
        let points = order.into_iter().map(|i| self.handle(i, window, cx));
        let plot = div()
            .tab_group()
            .absolute()
            .left(padding.left)
            .right(padding.right)
            .top(padding.top)
            .bottom(padding.bottom)
            .children(points.collect::<Vec<_>>())
            .children(self.readout(window, cx));
        let area = div()
            .id("curve-plot")
            .test_support()
            .role(Role::Group)
            .aria_label(self.label.clone())
            .relative()
            .w_full()
            .h(self.height)
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted.opacity(0.5))
            .when(self.disabled, |this| this.opacity(0.6))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    let plot = this.plot.get();
                    if e.click_count != 2 || !plot.contains(&e.position) {
                        return;
                    }
                    let at = e.position - plot.origin;
                    let x = this.x.value_at((at.x / plot.size.width).into());
                    let y = this.y.value_at(1. - f64::from(at.y / plot.size.height));
                    this.add_at(x, y, window, cx);
                    // The focus stays on the new point.
                    window.prevent_default();
                }),
            )
            .child(self.background(cx))
            .child(plot);
        v_flex()
            .id(("curve", cx.entity_id()))
            .w_full()
            .gap_2()
            .child(area)
            .when(self.controls, |this| this.child(self.below(cx)))
    }
}
