// SPDX-License-Identifier: MIT
//! A level meter: one bar per audio channel, −60 to 0 dB, with a mark that holds the peak.
//!
//! [`Meter`] is a view of its own. Its owner gives it the measured levels with
//! [`Meter::set`], as often as they come; between them the bars fall by the time that passed,
//! so that late timers make them coarser but not slower. A meter at rest draws nothing.
//!
//! In GPUI a view that changes also renders the views it is in. What stands beside meters and
//! is expensive goes into views used with `.cached(…)`, which are not rendered then.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Context, Global, Hsla, Pixels, Point, SharedString, TestSupportExt as _,
    WeakEntity, Window, canvas, div, fill, point, px, size,
};

/// The quietest level a meter shows, in dB.
pub const FLOOR: f32 = -60.;
/// How fast a bar falls, in dB per second.
const RELEASE: f32 = 40.;
/// How long the mark stays before it falls too.
const HOLD: Duration = Duration::from_millis(1200);
/// Time between two pictures of a falling bar. All meters use the same points in time, so
/// that many of them cost one redraw.
const FRAME: Duration = Duration::from_millis(33);
/// From these levels on (dB) a bar is yellow, and red.
const ZONES: [f32; 2] = [-18., -6.];

/// Height 0–1 of a linear level (1 is full scale); even in dB.
pub fn height(level: f32) -> f32 {
    // `NaN` is no level either.
    if level > 0. {
        height_of_db(20. * level.log10())
    } else {
        0.
    }
}

fn height_of_db(db: f32) -> f32 {
    (1. - db / FLOOR).clamp(0., 1.)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Bar {
    /// The level measured last, as a height; the bar falls to it.
    target: f32,
    height: f32,
    peak: f32,
    /// When the peak was reached.
    peak_at: Duration,
}

impl Bar {
    /// Rises at once and falls slowly; the mark stays a moment, then falls too.
    fn step(&mut self, passed: Duration, now: Duration) {
        let fall = passed.as_secs_f32() * RELEASE / -FLOOR;
        self.height = self.target.max(self.height - fall);
        if self.height >= self.peak {
            self.peak = self.height;
            self.peak_at = now;
            return;
        }
        // Only the time after the hold counts.
        let falling = now.saturating_sub(self.peak_at + HOLD).min(passed);
        let fall = falling.as_secs_f32() * RELEASE / -FLOOR;
        self.peak = self.height.max(self.peak - fall);
    }

    /// When it looks different, if nothing is measured until then.
    fn changes_in(&self, now: Duration) -> Option<Duration> {
        if self.height > self.target {
            Some(Duration::ZERO)
        } else if self.peak > self.height {
            Some((self.peak_at + HOLD).saturating_sub(now))
        } else {
            None
        }
    }
}

/// The time since the first meter was made; every meter has the same.
#[derive(Clone)]
struct Clock(Rc<dyn Fn(&App) -> Duration>);

impl Global for Clock {}

impl Clock {
    fn get(cx: &mut App) -> Self {
        if let Some(clock) = cx.try_global::<Self>() {
            return clock.clone();
        }
        // The executor's time: works in the browser, and stands still in tests.
        let start = cx.background_executor().now();
        let clock = Self(Rc::new(move |cx| cx.background_executor().now() - start));
        cx.set_global(clock.clone());
        clock
    }

    fn now(&self, cx: &App) -> Duration {
        (self.0)(cx)
    }
}

/// Who waits for which point in time. One timer wakes all of them: in the browser timers
/// cost more than the drawing.
#[derive(Default)]
struct Ticks(HashMap<u128, Vec<WeakEntity<Meter>>>);

impl Global for Ticks {}

impl Ticks {
    fn wait(frame: u128, now: Duration, cx: &mut Context<Meter>) {
        let meter = cx.weak_entity();
        let waiting = cx.default_global::<Self>().0.entry(frame).or_default();
        waiting.push(meter);
        if waiting.len() > 1 {
            return;
        }
        let wait = Duration::from_nanos((frame * FRAME.as_nanos() - now.as_nanos()) as u64);
        let app: &App = cx;
        app.spawn(async move |cx| {
            cx.background_executor().timer(wait).await;
            cx.update(|cx| {
                let waiting = cx.default_global::<Self>().0.remove(&frame);
                for meter in waiting.into_iter().flatten() {
                    // Gone with its page, maybe, or waiting for something else by now.
                    _ = meter.update(cx, |meter, cx| {
                        if meter.wake == Some(frame) {
                            meter.wake = None;
                            cx.notify();
                        }
                    });
                }
            });
        })
        .detach();
    }
}

pub struct Meter {
    bars: Vec<Bar>,
    /// Names of the audio channels: "FL FR".
    names: SharedString,
    clock: Clock,
    /// Until when the bars are calculated.
    now: Duration,
    /// The point in time it waits for, counted in [`FRAME`]s.
    wake: Option<u128>,
}

impl Meter {
    /// One bar per name of an audio channel. As high as its container.
    pub fn new(channels: &[impl AsRef<str>], cx: &mut Context<Self>) -> Self {
        let clock = Clock::get(cx);
        let now = clock.now(cx);
        let names: Vec<_> = channels.iter().map(AsRef::as_ref).collect();
        Self {
            bars: vec![Bar::default(); channels.len()],
            names: names.join(" ").into(),
            clock,
            now,
            wake: None,
        }
    }

    /// The linear levels measured now, one per audio channel; one that is missing is silent.
    pub fn set(&mut self, levels: &[f32], cx: &mut Context<Self>) {
        self.advance(cx);
        let before = self.bars.clone();
        let now = self.now;
        for (i, bar) in self.bars.iter_mut().enumerate() {
            bar.target = levels.get(i).copied().map_or(0., height);
            bar.step(Duration::ZERO, now);
        }
        if before != self.bars {
            cx.notify();
        }
    }

    /// The bars as drawn: height and peak, 0–1.
    pub fn bars(&self) -> impl Iterator<Item = (f32, f32)> {
        self.bars.iter().map(|bar| (bar.height, bar.peak))
    }

    /// How wide the meter is.
    pub fn width(&self) -> Pixels {
        let count = self.bars.len() as f32;
        self.bar_width() * count + GAP * (count - 1.).max(0.)
    }

    fn bar_width(&self) -> Pixels {
        px(if self.bars.len() > 2 { 4. } else { 8. })
    }

    fn advance(&mut self, cx: &App) {
        let now = self.clock.now(cx);
        let passed = now.saturating_sub(self.now);
        for bar in &mut self.bars {
            bar.step(passed, now);
        }
        self.now = now;
    }

    /// Comes back when a bar or mark has something to do. Asked for while drawing, so a meter
    /// that is not shown does nothing.
    fn wake_up(&mut self, cx: &mut Context<Self>) {
        let now = self.now;
        let next = self.bars.iter().filter_map(|b| b.changes_in(now)).min();
        // The next of the common points in time after the wait.
        let frame = next.map(|wait| (now + wait).as_nanos() / FRAME.as_nanos() + 1);
        if self.wake != frame {
            self.wake = frame;
            if let Some(frame) = frame {
                Ticks::wait(frame, now, cx);
            }
        }
    }
}

const GAP: Pixels = px(2.);

impl Render for Meter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.advance(cx);
        self.wake_up(cx);
        let theme = cx.theme();
        let colors = Colors {
            back: theme.muted,
            zones: [theme.green, theme.yellow, theme.red],
            mark: theme.foreground.opacity(0.8),
        };
        let (bars, width) = (self.bars.clone(), self.bar_width());
        let names = self.names.clone();
        div()
            .id(("meter", cx.entity_id()))
            .test_support()
            .h_full()
            .w(self.width())
            .flex_shrink_0()
            .tooltip(move |window, cx| Tooltip::new(names.clone()).build(window, cx))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        for (i, bar) in bars.iter().enumerate() {
                            let left = (width + GAP) * i as f32;
                            let origin = bounds.origin + point(left, px(0.));
                            let size = size(width, bounds.size.height);
                            paint(bar, Bounds::new(origin, size), &colors, window);
                        }
                    },
                )
                .size_full(),
            )
    }
}

struct Colors {
    back: Hsla,
    zones: [Hsla; 3],
    mark: Hsla,
}

fn paint(bar: &Bar, bounds: Bounds<Pixels>, colors: &Colors, window: &mut Window) {
    let round = px(2.);
    window.paint_quad(fill(bounds, colors.back).corner_radii(round));
    let y = |height: f32| bounds.bottom() - bounds.size.height * height;
    let part = |from: f32, to: f32| {
        let origin = Point::new(bounds.left(), y(to));
        Bounds::new(origin, size(bounds.size.width, y(from) - y(to)))
    };
    let edges = [0., height_of_db(ZONES[0]), height_of_db(ZONES[1]), 1.];
    for (i, color) in colors.zones.into_iter().enumerate() {
        let (from, to) = (edges[i], edges[i + 1].min(bar.height));
        if to > from {
            let part = window.pixel_snap_bounds(part(from, to));
            window.paint_quad(fill(part, color));
        }
    }
    if bar.peak > 0.02 {
        let top = y(bar.peak).min(bounds.bottom() - px(2.));
        let mark = Bounds::new(
            Point::new(bounds.left(), top),
            size(bounds.size.width, px(2.)),
        );
        window.paint_quad(fill(window.pixel_snap_bounds(mark), colors.mark));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn heights_are_even_in_decibels() {
        assert_eq!(height(1.), 1.);
        assert_eq!(height(4.), 1.);
        assert!(near(height(0.1), 1. - 20. / 60.));
        for silent in [0., -1., 1e-9, f32::NAN] {
            assert_eq!(height(silent), 0.);
        }
    }

    #[test]
    fn falls_by_time_and_not_by_steps() {
        let start = Bar {
            height: 1.,
            peak: 1.,
            ..Bar::default()
        };
        let run = |step: u64| {
            let mut bar = start;
            for now in (1..=1800 / step).map(|n| n * step) {
                bar.step(ms(step), ms(now));
            }
            bar
        };
        let (fine, coarse) = (run(10), run(600));
        // 40 dB a second: silent after 1.5 s. The mark waits 1.2 s, then falls 0.6 s.
        assert!(near(fine.height, 0.) && near(coarse.height, 0.));
        assert!(near(fine.peak, 0.6), "{fine:?}");
        assert!(near(coarse.peak, 0.6), "{coarse:?}");
    }

    #[test]
    fn rises_at_once_and_rests() {
        let mut bar = Bar {
            target: 0.5,
            ..Bar::default()
        };
        bar.step(ms(0), ms(5));
        assert_eq!((bar.height, bar.peak), (0.5, 0.5));
        assert_eq!(bar.changes_in(ms(5)), None);
        bar.target = 0.;
        assert_eq!(bar.changes_in(ms(5)), Some(ms(0)));
        bar.step(ms(750), ms(755));
        assert_eq!((bar.height, bar.peak), (0., 0.5));
        assert_eq!(bar.changes_in(ms(755)), Some(ms(450)));
        bar.step(ms(2000), ms(2755));
        assert_eq!(bar.changes_in(ms(2755)), None);
    }
}
