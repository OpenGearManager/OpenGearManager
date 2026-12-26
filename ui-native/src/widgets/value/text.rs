// SPDX-License-Identifier: MIT
//! Between values and what the user reads and types.

use ogm_plugin_api::schema::{EnumOption, Field, Kind, Rgba, Unit};
use serde_json::{Map, Value, json};

/// "DPI", "°C"; empty without a unit.
pub fn unit_label(unit: Option<&Unit>) -> &str {
    match unit {
        None => "",
        Some(unit) => match unit {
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
        },
    }
}

/// A value as short text: "1600 DPI", "On", "2 h 5 min", the label of an option.
pub fn display(kind: &Kind, value: &Value) -> String {
    match (kind, value) {
        (_, Value::Null) => "–".into(),
        (Kind::Bool, Value::Bool(on)) => if *on { "On" } else { "Off" }.into(),
        (Kind::Int { unit, .. } | Kind::Float { unit, .. }, Value::Number(n)) => {
            let n = n.as_f64().unwrap_or_default();
            match unit {
                Some(Unit::Mib) if n >= 1024. => format!("{:.1} GiB", n / 1024.),
                Some(Unit::Seconds) if n >= 3600. => {
                    let minutes = (n / 60.).floor();
                    format!("{} h {} min", (minutes / 60.).floor(), minutes % 60.)
                }
                _ => with_unit(&number_text(n), unit.as_ref()),
            }
        }
        (Kind::Enum { options }, Value::String(v)) => option_label(options, v).to_owned(),
        (Kind::KeyBinding, Value::Object(v)) => match v.get("action").and_then(Value::as_str) {
            None | Some("none") => "No action".into(),
            Some(action) => action.into(),
        },
        (Kind::Image { .. }, Value::String(v)) if v.is_empty() => "No picture".into(),
        (Kind::Image { .. }, Value::String(v)) if v.starts_with("data:") => "Picture".into(),
        (Kind::List { .. }, Value::Array(items)) => match items.len() {
            0 => "None".into(),
            1 => "1 item".into(),
            n => format!("{n} items"),
        },
        (_, Value::String(v)) => v.clone(),
        (_, v) => v.to_string(),
    }
}

/// The label of an option; what is not offered shows as it is.
pub(super) fn option_label<'a>(options: &'a [EnumOption], value: &'a str) -> &'a str {
    let option = options.iter().find(|o| o.value == value);
    option.map_or(value, |o| o.label.as_str())
}

pub(super) fn with_unit(number: &str, unit: Option<&Unit>) -> String {
    match unit_label(unit) {
        "" => number.to_owned(),
        // As in "50%" and "20°", but "20 °C".
        unit @ ("%" | "°") => format!("{number}{unit}"),
        unit => format!("{number} {unit}"),
    }
}

/// Without the noise of a value that was a 32-bit float once.
pub(super) fn number_text(n: f64) -> String {
    let rounded = (n * 1e6).round() / 1e6;
    // Adding zero turns -0 into 0.
    format!("{}", if rounded.is_finite() { rounded + 0. } else { n })
}

/// What the text field shows for a value. Text that could not be read is kept as the value,
/// so it shows as it was typed.
pub(super) fn to_text(kind: &Kind, value: &Value) -> String {
    match (kind, value) {
        (Kind::KeyBinding, Value::Object(v)) => match v.get("action").and_then(Value::as_str) {
            None | Some("none") => String::new(),
            Some(action) => action.into(),
        },
        (_, Value::String(text)) => text.clone(),
        (_, Value::Null) => String::new(),
        (Kind::Float { .. }, Value::Number(n)) => number_text(n.as_f64().unwrap_or_default()),
        (_, value) => value.to_string(),
    }
}

/// The value for a typed text. What cannot be read stays a text, which no kind but `String`
/// accepts: so it is reported, kept in the draft and shown again, and never sent.
/// `old`: for what the text does not show.
pub(super) fn from_text(kind: &Kind, text: &str, old: &Value) -> Value {
    let as_typed = || Value::String(text.to_owned());
    match kind {
        Kind::Int { unit, .. } => match read_number(text, unit.as_ref(), true) {
            // Whole and small enough to be exact.
            Some(n) if n.fract() == 0. && n.abs() < 9e15 => json!(n as i64),
            Some(n) => json!(n),
            None => as_typed(),
        },
        Kind::Float { unit, .. } => match read_number(text, unit.as_ref(), false) {
            Some(n) => json!(n),
            None => as_typed(),
        },
        Kind::Color { .. } => read_color(text).map_or_else(as_typed, |c| json!(c.to_string())),
        Kind::KeyBinding => {
            let mut binding = old.as_object().cloned().unwrap_or_default();
            let action = match text.trim() {
                "" => "none",
                action => action,
            };
            if action == "none" {
                binding.remove("args");
            }
            binding.insert("action".into(), json!(action));
            Value::Object(binding)
        }
        Kind::String { .. } => as_typed(),
        _ => serde_json::from_str(text).unwrap_or_else(|_| as_typed()),
    }
}

/// Accepts "1600 DPI", "1,600" for whole numbers, and "0,5" for others.
fn read_number(text: &str, unit: Option<&Unit>, whole: bool) -> Option<f64> {
    let mut text = text.trim().to_lowercase();
    let unit = unit_label(unit).to_lowercase();
    if !unit.is_empty()
        && let Some(number) = text.strip_suffix(&unit)
    {
        text = number.to_owned();
    }
    text.retain(|c| !c.is_whitespace());
    let mut groups = text.trim_start_matches(['-', '+']).split(',');
    let first = groups.next().unwrap_or_default().len();
    let grouped = (1..=3).contains(&first) && groups.all(|g| g.len() == 3);
    let text = if whole && grouped {
        text.replace(',', "")
    } else {
        text.replacen(',', ".", 1)
    };
    // `parse` would also take "inf" and "1e5".
    let plain = |c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.');
    let number = text.chars().all(plain).then(|| text.parse::<f64>().ok())?;
    number.filter(|n| n.is_finite())
}

/// `#ff6600`, with transparency `#ff660080`; also without `#` and as `#f60`.
fn read_color(text: &str) -> Option<Rgba> {
    let hex = text.trim().trim_start_matches('#');
    let short = hex.len() == 3 && hex.is_ascii();
    let hex: String = if short {
        hex.chars().flat_map(|c| [c, c]).collect()
    } else {
        hex.to_owned()
    };
    format!("#{hex}").parse().ok()
}

/// A value to begin with: for what has none, and for new items of a list.
pub fn empty_value(kind: &Kind) -> Value {
    match kind {
        Kind::Bool => json!(false),
        Kind::Int { min, max, .. } => json!(0.clamp(*min, (*max).max(*min))),
        Kind::Float { min, max, .. } => json!(0f64.max(*min).min(*max)),
        Kind::Enum { options } => json!(options.first().map_or("", |o| o.value.as_str())),
        Kind::String { .. } | Kind::Image { .. } => json!(""),
        Kind::Color { .. } => json!("#ffffff"),
        Kind::Curve { x, y, .. } => json!([[x.min, y.min], [x.max, y.max]]),
        Kind::List { item, min_len, .. } => Value::Array(vec![empty_value(item); *min_len]),
        Kind::Struct { fields } => fields
            .iter()
            .map(|f| (f.key.clone(), or_default(f, None)))
            .collect::<Map<_, _>>()
            .into(),
        Kind::KeyBinding => json!({ "action": "none" }),
        Kind::Layout { .. } => json!({}),
        Kind::WebComponent { .. } => Value::Null,
    }
}

/// The value of a field, or the one that counts when it has none.
pub(super) fn or_default(field: &Field, value: Option<&Value>) -> Value {
    value
        .or(field.default.as_ref())
        .cloned()
        .unwrap_or_else(|| empty_value(&field.kind))
}

/// Whether two values of a kind mean the same: `1` is `1.0`, and a field left out of a
/// struct is one with its default. For "is this changed?".
pub fn same(kind: &Kind, a: &Value, b: &Value) -> bool {
    match (kind, a, b) {
        (Kind::Int { .. } | Kind::Float { .. }, Value::Number(a), Value::Number(b)) => {
            a.as_f64() == b.as_f64()
        }
        // Points: a core that reads them as fractions sends `40.0` for `40`.
        (Kind::Curve { .. }, Value::Array(a), Value::Array(b)) => {
            let numbers = |p: &Value| -> Option<Vec<f64>> {
                p.as_array()?.iter().map(Value::as_f64).collect()
            };
            let same_point = |(a, b)| a == b || numbers(a).is_some_and(|a| Some(a) == numbers(b));
            a.len() == b.len() && a.iter().zip(b).all(same_point)
        }
        (Kind::List { item, .. }, Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(item, a, b))
        }
        (Kind::Struct { fields }, Value::Object(a), Value::Object(b)) => fields.iter().all(|f| {
            let value = |of: &Map<String, Value>| or_default(f, of.get(&f.key));
            same(&f.kind, &value(a), &value(b))
        }),
        _ => a == b,
    }
}

/// "Step" for "Steps": what one item of a list is called.
pub(super) fn singular(label: &str) -> String {
    if let Some(stem) = label.strip_suffix("ies") {
        return format!("{stem}y");
    }
    let keeps = ["ss", "us", "is"].iter().any(|end| label.ends_with(end));
    match label.strip_suffix('s') {
        Some(stem) if !keeps && !stem.is_empty() => stem.to_owned(),
        _ => label.to_owned(),
    }
}

/// How sliders, arrow keys and the buttons of a number move it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Steps {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

impl Steps {
    pub fn of(kind: &Kind) -> Option<Self> {
        Some(match *kind {
            Kind::Int { min, max, step, .. } => Self {
                min: min as f64,
                max: max as f64,
                step: step.max(1) as f64,
            },
            Kind::Float { min, max, step, .. } => Self {
                min,
                max,
                step: step.unwrap_or_else(|| round_step(max - min)),
            },
            _ => return None,
        })
    }

    /// The nearest value of the grid that starts at `min`, within the range.
    pub fn snap(&self, n: f64) -> f64 {
        let on_grid = if self.min.is_finite() && self.min.abs() < 1e12 {
            self.min + ((n - self.min) / self.step).round() * self.step
        } else {
            n
        };
        let digits = decimals(self.step).max(decimals(self.min));
        let scale = 10f64.powi(digits);
        let mut n = (on_grid * scale).round() / scale;
        // The last step may end beyond the range.
        if n > self.max && self.max.is_finite() && self.max - self.min >= self.step {
            n -= self.step;
            n = (n * scale).round() / scale;
        }
        n.max(self.min).min(self.max)
    }

    /// `count` steps from `n`, on the grid. A number between two steps goes to the next one.
    pub fn moved(&self, n: f64, count: f64) -> f64 {
        let target = self.snap(n + count * self.step);
        let one = self.snap(n);
        // From 175 with steps of 50 from 100: up is 200, not 250.
        if count.abs() == 1. && one != n && (one - n).signum() == count.signum() {
            return one;
        }
        target
    }

    /// A slider is of use, and exact enough, for a range like this.
    pub fn fits_slider(&self) -> bool {
        let range = self.max - self.min;
        range.is_finite() && range > 0. && range <= 1e6
    }
}

/// About a hundredth of the range, as 1, 2 or 5 with zeros.
fn round_step(range: f64) -> f64 {
    let rough = range / 100.;
    if !rough.is_finite() || rough <= 0. {
        return 1.;
    }
    let power = 10f64.powf(rough.log10().floor());
    let factor = [5., 2., 1.]
        .into_iter()
        .find(|f| f * power <= rough * 1.001);
    factor.unwrap_or(1.) * power
}

/// Digits after the point, at most six.
fn decimals(n: f64) -> i32 {
    (0..6)
        .find(|d| {
            let scaled = n * 10f64.powi(*d);
            (scaled - scaled.round()).abs() < 1e-6
        })
        .unwrap_or(6)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ogm_plugin_api::schema::Axis;

    fn int() -> Kind {
        Kind::int_with(100, 12000, 50, Some(Unit::Dpi))
    }

    fn read(kind: &Kind, text: &str) -> Value {
        from_text(kind, text, &Value::Null)
    }

    #[test]
    fn reads_numbers_as_people_type_them() {
        for text in ["1600", " 1600 ", "1600 DPI", "1600dpi", "1,600", "1 600"] {
            assert_eq!(read(&int(), text), json!(1600), "{text}");
        }
        assert_eq!(read(&int(), "1.5"), json!(1.5));
        for text in ["", "abc", "1e5", "inf", "1,2,3", "--1", "12 rpm"] {
            assert_eq!(read(&int(), text), json!(text), "{text}");
        }
        let float = Kind::float(0., 10., None);
        for text in ["0.5", "0,5", ".5"] {
            assert_eq!(read(&float, text), json!(0.5), "{text}");
        }
    }

    #[test]
    fn reads_colors_and_bindings() {
        for text in ["#ff6600", "FF6600", "#f60", " f60 "] {
            assert_eq!(read(&Kind::color(), text), json!("#ff6600"), "{text}");
        }
        assert_eq!(read(&Kind::color(), "red"), json!("red"));
        let old = json!({ "action": "a", "args": { "x": 1 } });
        assert_eq!(
            from_text(&Kind::KeyBinding, "b ", &old),
            json!({ "action": "b", "args": { "x": 1 } })
        );
        assert_eq!(
            from_text(&Kind::KeyBinding, "", &old),
            json!({ "action": "none" })
        );
    }

    #[test]
    fn values_as_text() {
        assert_eq!(display(&int(), &json!(1600)), "1600 DPI");
        let float = |unit| Kind::float(0., 1e9, Some(unit));
        assert_eq!(display(&float(Unit::Percent), &json!(50)), "50%");
        assert_eq!(display(&float(Unit::Mib), &json!(12288)), "12.0 GiB");
        assert_eq!(display(&float(Unit::Seconds), &json!(7500)), "2 h 5 min");
        assert_eq!(display(&float(Unit::Volt), &json!(0.3f32)), "0.3 V");
        assert_eq!(display(&Kind::Bool, &Value::Null), "–");
        assert_eq!(number_text(-0.), "0");
    }

    #[test]
    fn steps_stay_on_the_grid() {
        let steps = Steps::of(&int()).unwrap();
        assert_eq!(steps.moved(1600., 1.), 1650.);
        assert_eq!(steps.moved(1610., 1.), 1650.);
        assert_eq!(steps.moved(1640., 1.), 1650.);
        assert_eq!(steps.moved(1610., -1.), 1600.);
        assert_eq!(steps.moved(12000., 1.), 12000.);
        assert_eq!(steps.moved(-5., -1.), 100.);
        // The grid ends before the range does.
        let odd = Steps::of(&Kind::int_with(0, 10, 4, None)).unwrap();
        assert_eq!(odd.snap(10.), 8.);
        // 0.1 to 2 without a step: hundredths, without rounding noise.
        let float = Steps::of(&Kind::float(0.1, 2., None)).unwrap();
        assert_eq!(float.step, 0.01);
        assert_eq!(float.moved(0.3, 1.), 0.31);
        assert_eq!(float.snap(f64::from(1.137f32)), 1.14);
    }

    #[test]
    fn a_field_left_out_has_its_default() {
        let kind = Kind::Struct {
            fields: vec![Field::new("n", "N", Kind::float(0., 5., None)).default_value(1)],
        };
        assert!(same(&kind, &json!({}), &json!({ "n": 1.0 })));
        assert!(!same(&kind, &json!({}), &json!({ "n": 2 })));
        assert_eq!(empty_value(&kind), json!({ "n": 1 }));
    }

    #[test]
    fn points_of_a_curve_are_compared_as_numbers() {
        let kind = Kind::Curve {
            x: Axis::new("X", 0., 100., None),
            y: Axis::new("Y", 0., 100., None),
            min_points: 2,
            max_points: 5,
        };
        let same = |b| same(&kind, &json!([[40.0, 30.0], [80.5, 100.0]]), &b);
        assert!(same(json!([[40, 30], [80.5, 100]])));
        assert!(!same(json!([[40, 31], [80.5, 100]])));
        assert!(!same(json!([[40, 30]])));
        assert!(!same(json!([[40, 30], "x"])));
    }

    #[test]
    fn names_of_items() {
        for (list, item) in [
            ("Steps", "Step"),
            ("DPI stages", "DPI stage"),
            ("Entries", "Entry"),
            ("Status", "Status"),
            ("Item", "Item"),
        ] {
            assert_eq!(singular(list), item);
        }
    }
}
