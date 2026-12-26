// SPDX-License-Identifier: MIT
//! What is under the points of a [`Curve`](super::Curve): grid, texts and lines.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Bounds, Edges, Hsla, PathBuilder, Pixels, Point, SharedString, TextAlign, TextRun, Window,
    fill, point, px, size,
};

use super::{Axis, CurveLine};

/// Room around the plot for the texts.
pub(super) fn padding(x: &Axis, y: &Axis) -> Edges<Pixels> {
    Edges {
        left: px(40.),
        right: px(20.),
        top: px(if y.heading().is_some() { 32. } else { 14. }),
        bottom: px(if x.heading().is_some() { 42. } else { 26. }),
    }
}

/// The part of `outer` that has the values.
pub(super) fn plot(outer: Bounds<Pixels>, padding: &Edges<Pixels>) -> Bounds<Pixels> {
    let origin = outer.origin + point(padding.left, padding.top);
    let width = outer.size.width - padding.left - padding.right;
    let height = outer.size.height - padding.top - padding.bottom;
    Bounds::new(origin, size(width.max(px(1.)), height.max(px(1.))))
}

pub(super) struct Picture {
    pub x: Axis,
    pub y: Axis,
    pub lines: Vec<CurveLine>,
}

impl Picture {
    /// Where a value is; what is beyond the axes is at the edge.
    fn at(&self, plot: Bounds<Pixels>, (x, y): (f64, f64)) -> Point<Pixels> {
        let x = self.x.position(x).clamp(0., 1.) as f32;
        let y = self.y.position(y).clamp(0., 1.) as f32;
        plot.origin + point(plot.size.width * x, plot.size.height * (1. - y))
    }

    pub fn paint(&self, outer: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let plot = plot(outer, &padding(&self.x, &self.y));
        let theme = cx.theme();
        let (grid, zero) = (theme.border, theme.muted_foreground.opacity(0.6));
        let (text, line) = (theme.muted_foreground, theme.primary);
        let font = window.rem_size() * 0.6875;
        let row = window.rem_size();
        let one = px(1.);

        // Texts that would run into the one before are left out.
        let mut free_from = Pixels::MIN;
        for (v, label) in self.x.grid() {
            let x = self.at(plot, (*v, self.y.min())).x;
            let bounds = Bounds::new(point(x, plot.top()), size(one, plot.size.height));
            window.paint_quad(fill(window.pixel_snap_bounds(bounds), grid));
            let half = width(label, font, window) / 2.;
            if x - half >= free_from {
                let at = point(x, plot.bottom() + px(6.));
                write(label, at, TextAlign::Center, font, row, text, window, cx);
                free_from = x + half + px(6.);
            }
        }
        for (v, label) in self.y.grid() {
            let y = self.at(plot, (self.x.min(), *v)).y;
            let bounds = Bounds::new(point(plot.left(), y), size(plot.size.width, one));
            // The zero line of an axis that goes below it.
            let strong = *v == 0. && self.y.min() < 0.;
            let color = if strong { zero } else { grid };
            window.paint_quad(fill(window.pixel_snap_bounds(bounds), color));
            let at = point(plot.left() - px(8.), y - row / 2.);
            write(label, at, TextAlign::Right, font, row, text, window, cx);
        }
        if let Some(title) = self.y.heading() {
            let at = outer.origin + point(px(10.), px(6.));
            write(title, at, TextAlign::Left, font, row, text, window, cx);
        }
        if let Some(title) = self.x.heading() {
            let at = point(plot.right(), outer.bottom() - row - px(4.));
            write(title, at, TextAlign::Right, font, row, text, window, cx);
        }
        for shape in &self.lines {
            self.paint_line(shape, plot, line, window);
        }
    }

    fn paint_line(&self, line: &CurveLine, plot: Bounds<Pixels>, color: Hsla, window: &mut Window) {
        let mut points = line.points.iter().map(|p| self.at(plot, *p));
        let (Some(first), Some(last)) = (points.next(), points.next_back()) else {
            return;
        };
        let trace = |mut path: PathBuilder| {
            path.move_to(first);
            for p in line.points[1..].iter().map(|p| self.at(plot, *p)) {
                path.line_to(p);
            }
            path
        };
        if let Some(base) = line.fill_to {
            let base = self.at(plot, (self.x.min(), base)).y;
            let mut path = trace(PathBuilder::fill());
            path.line_to(point(last.x, base));
            path.line_to(point(first.x, base));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, color.opacity(0.1));
            }
        }
        let path = if line.dashed {
            PathBuilder::stroke(px(1.5)).dash_array(&[px(4.), px(3.)])
        } else {
            PathBuilder::stroke(px(2.))
        };
        if let Ok(path) = trace(path).build() {
            window.paint_path(path, color.opacity(if line.dashed { 0.5 } else { 1. }));
        }
    }
}

fn width(text: &SharedString, font_size: Pixels, window: &Window) -> Pixels {
    let run = window.text_style().to_run(text.len());
    let system = window.text_system();
    let line = system.shape_line(text.clone(), font_size, &[run], None);
    line.width()
}

/// One line of text; `at` is its top, at the side or center that `align` says.
#[allow(clippy::too_many_arguments)]
fn write(
    text: &SharedString,
    at: Point<Pixels>,
    align: TextAlign,
    font_size: Pixels,
    line_height: Pixels,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let system = window.text_system().clone();
    let line = system.shape_line(text.clone(), font_size, &[run], None);
    let left = match align {
        TextAlign::Center => at.x - line.width() / 2.,
        TextAlign::Right => at.x - line.width(),
        _ => at.x,
    };
    let origin = point(left, at.y);
    // Fails only without a font.
    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
}
