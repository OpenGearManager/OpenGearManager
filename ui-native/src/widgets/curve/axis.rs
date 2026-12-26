// SPDX-License-Identifier: MIT
//! One axis of a [`Curve`](super::Curve): where a value is on it, its grid, how values are
//! rounded, stepped with the keys and written.

use std::fmt;
use std::rc::Rc;

use gpui_kit::SharedString;
use ogm_plugin_api::schema::{self, Unit};

/// Grid lines wanted on a linear axis, at most.
const TICKS: f64 = 6.;

#[derive(Clone)]
pub struct Axis {
    min: f64,
    max: f64,
    /// To a scale that is even on the screen, and back.
    map: fn(f64) -> f64,
    unmap: fn(f64) -> f64,
    /// A step multiplies instead of adding.
    ratio: bool,
    step: f64,
    fine: f64,
    snap: Option<f64>,
    ticks: Vec<(f64, SharedString)>,
    title: Option<SharedString>,
    format: Rc<dyn Fn(f64) -> SharedString>,
}

impl Axis {
    /// Even steps; the grid is at round numbers.
    pub fn linear(min: f64, max: f64) -> Self {
        Self {
            min,
            max,
            map: |v| v,
            unmap: |v| v,
            ratio: false,
            step: (max - min) / 50.,
            fine: (max - min) / 500.,
            snap: None,
            ticks: round_ticks(min, max),
            title: None,
            format: Rc::new(|v| number(v).into()),
        }
    }

    /// Even ratios, as for frequencies. No grid until [`Self::ticks`].
    pub fn log(min: f64, max: f64) -> Self {
        Self {
            ratio: true,
            step: 2f64.powf(1. / 6.),
            fine: 2f64.powf(1. / 24.),
            ticks: Vec::new(),
            ..Self::linear(min, max).mapped(f64::ln, f64::exp)
        }
    }

    /// Another scale: `map` makes it even on the screen and must rise, `unmap` is its inverse.
    pub fn mapped(mut self, map: fn(f64) -> f64, unmap: fn(f64) -> f64) -> Self {
        (self.map, self.unmap) = (map, unmap);
        self
    }

    /// What the arrow keys do, and what they do with Shift. Added on a linear axis,
    /// multiplied with on a logarithmic one.
    pub fn step(mut self, step: f64, fine: f64) -> Self {
        (self.step, self.fine) = (step, fine);
        self
    }

    /// Values are multiples of this. Without it they are not rounded.
    pub fn snap(mut self, snap: f64) -> Self {
        self.snap = Some(snap);
        self
    }

    /// Where the grid lines are, and their texts.
    pub fn ticks<T: Into<SharedString>>(
        mut self,
        ticks: impl IntoIterator<Item = (f64, T)>,
    ) -> Self {
        self.ticks = ticks.into_iter().map(|(v, t)| (v, t.into())).collect();
        self
    }

    /// Written beside the axis: "Temperature (°C)".
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// How a value is written, with its unit.
    pub fn format(mut self, format: impl Fn(f64) -> SharedString + 'static) -> Self {
        self.format = Rc::new(format);
        self
    }

    pub fn min(&self) -> f64 {
        self.min
    }

    pub fn max(&self) -> f64 {
        self.max
    }

    pub(super) fn grid(&self) -> &[(f64, SharedString)] {
        &self.ticks
    }

    pub(super) fn heading(&self) -> Option<&SharedString> {
        self.title.as_ref()
    }

    pub fn text(&self, v: f64) -> SharedString {
        (self.format)(v)
    }

    /// 0 at the minimum, 1 at the maximum. Values beyond them are outside 0–1.
    pub fn position(&self, v: f64) -> f64 {
        let (low, high) = ((self.map)(self.min), (self.map)(self.max));
        // An axis of one value has it at its start.
        if high > low {
            ((self.map)(v) - low) / (high - low)
        } else {
            0.
        }
    }

    /// The value at a position; the inverse of [`Self::position`].
    pub fn value_at(&self, position: f64) -> f64 {
        let (low, high) = ((self.map)(self.min), (self.map)(self.max));
        (self.unmap)(low + position * (high - low))
    }

    /// `count` values from one end to the other, at even distances on the screen: where to
    /// calculate a [`CurveLine`](super::CurveLine).
    pub fn samples(&self, count: usize) -> Vec<f64> {
        let last = count.max(2) - 1;
        (0..=last)
            .map(|i| self.value_at(i as f64 / last as f64))
            .collect()
    }

    pub(super) fn round(&self, v: f64) -> f64 {
        match self.snap {
            // Over the inverse where that is a whole number: 3 / 10, not 3 * 0.1.
            Some(snap) if snap < 1. => (v / snap).round() / (1. / snap).round(),
            Some(snap) => (v / snap).round() * snap,
            None => v,
        }
    }

    /// One key press up (`by` = 1) or down (-1).
    pub(super) fn stepped(&self, v: f64, by: f64, fine: bool) -> f64 {
        let step = if fine { self.fine } else { self.step };
        if self.ratio {
            v * step.powf(by)
        } else {
            // Rounding must not swallow it.
            v + by * step.max(self.snap.unwrap_or(0.))
        }
    }

    /// The least distance of two points that must stay in order.
    pub(super) fn gap(&self) -> f64 {
        ((self.max - self.min) / 100.).max(self.snap.unwrap_or(0.))
    }
}

/// The axis of a setting: whole numbers on a wide one, tenths on a narrow one.
impl From<&schema::Axis> for Axis {
    fn from(axis: &schema::Axis) -> Self {
        let wide = axis.max - axis.min > 20.;
        let unit = axis.unit.as_ref().map(unit_label).unwrap_or_default();
        let title = match unit {
            "" => axis.label.to_string(),
            _ => format!("{} ({unit})", axis.label),
        };
        let unit = match unit {
            "" | "%" => unit.to_owned(),
            _ => format!(" {unit}"),
        };
        let (snap, step) = if wide { (1., 5.) } else { (0.1, 0.5) };
        Self::linear(axis.min, axis.max)
            .title(title)
            .snap(snap)
            .step(step, snap)
            .format(move |v| format!("{}{unit}", number(v)).into())
    }
}

impl fmt::Debug for Axis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Axis({}..{})", self.min, self.max)
    }
}

fn unit_label(unit: &Unit) -> &str {
    match unit {
        Unit::Dpi => "DPI",
        Unit::Hz => "Hz",
        Unit::Percent => "%",
        Unit::Celsius => "°C",
        Unit::Mhz => "MHz",
        Unit::Mib => "MiB",
        Unit::Watt => "W",
        Unit::Milliwatt => "mW",
        Unit::Rpm => "RPM",
        Unit::Db => "dB",
        Unit::Ms => "ms",
        Unit::Seconds => "s",
        Unit::Millivolt => "mV",
        Unit::Volt => "V",
        Unit::Pixels => "px",
        Unit::Custom(unit) => unit,
    }
}

/// At most two decimals, and none that are zero.
pub(super) fn number(v: f64) -> String {
    let rounded = (v * 100.).round() / 100.;
    // Not "-0".
    format!("{}", if rounded == 0. { 0. } else { rounded })
}

/// Multiples of 1, 2 or 5 times a power of ten, and the lower end if it is far from them.
fn round_ticks(min: f64, max: f64) -> Vec<(f64, SharedString)> {
    let rough = (max - min) / TICKS;
    if !(rough > 0. && rough.is_finite()) {
        return Vec::new();
    }
    let power = 10f64.powf(rough.log10().floor());
    let step = [1., 2., 5., 10.]
        .into_iter()
        .map(|m| m * power)
        .find(|step| *step >= rough * 0.999)
        .unwrap_or(rough);
    let first = (min / step).ceil() as i64;
    let last = (max / step + 1e-9).floor() as i64;
    let mut ticks: Vec<f64> = (first..=last).map(|n| n as f64 * step).collect();
    if ticks.first().is_none_or(|first| first - min >= step / 2.) {
        ticks.insert(0, min);
    }
    ticks.into_iter().map(|v| (v, number(v).into())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(min: f64, max: f64) -> Vec<String> {
        let axis = Axis::linear(min, max);
        axis.grid().iter().map(|(_, t)| t.to_string()).collect()
    }

    #[test]
    fn the_grid_is_at_round_numbers() {
        assert_eq!(labels(0., 100.), ["0", "20", "40", "60", "80", "100"]);
        assert_eq!(labels(30., 100.), ["30", "40", "60", "80", "100"]);
        assert_eq!(labels(-20., 20.), ["-20", "-10", "0", "10", "20"]);
        assert_eq!(labels(0., 1.), ["0", "0.2", "0.4", "0.6", "0.8", "1"]);
        assert!(labels(5., 5.).is_empty());
    }

    #[test]
    fn positions_are_even_on_the_scale() {
        let temperature = Axis::linear(20., 100.);
        assert_eq!(temperature.position(60.), 0.5);
        assert_eq!(temperature.value_at(0.25), 40.);
        assert_eq!(temperature.position(120.), 1.25);
        let frequency = Axis::log(20., 20_000.);
        assert!((frequency.position(200.) - 1. / 3.).abs() < 1e-9);
        assert!((frequency.value_at(2. / 3.) - 2000.).abs() < 1e-6);
        let samples = frequency.samples(4);
        assert_eq!(samples.len(), 4);
        assert!((samples[1] - 200.).abs() < 1e-6 && (samples[3] - 20_000.).abs() < 1e-6);
    }

    #[test]
    fn keys_step_and_values_are_rounded() {
        let frequency = Axis::log(20., 20_000.).step(2., 1.5);
        assert_eq!(frequency.stepped(100., 1., false), 200.);
        assert_eq!(frequency.stepped(150., -1., true), 100.);
        let speed = Axis::linear(0., 100.).snap(1.).step(5., 0.1);
        assert_eq!(speed.stepped(50., -1., false), 45.);
        assert_eq!(speed.stepped(50., 1., true), 51.);
        assert_eq!(speed.round(44.6), 45.);
        assert_eq!(Axis::linear(0., 1.).snap(0.1).round(0.29), 0.3);
    }
}
