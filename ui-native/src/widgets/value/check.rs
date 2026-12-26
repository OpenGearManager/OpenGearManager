// SPDX-License-Identifier: MIT
//! What is wrong with a value, in words for the user. The rules are those of `ogm-schema`,
//! which the daemon applies: this asks them, and only words the answer.

use std::fmt;

use ogm_plugin_api::schema::{DeviceLayout, Field, Kind, Unit};
use serde_json::Value;

use super::text::{Steps, number_text, singular, with_unit};

/// Something the user has to correct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Where, below the value checked, as the daemon writes it: ``, `[1]`, `[0].name`.
    pub path: String,
    /// The same for people: "Step 2, Keys". Empty for the value itself.
    pub place: String,
    /// A sentence: "Must be from 100 to 12000 DPI."
    pub message: String,
}

impl Problem {
    fn new(message: impl Into<String>) -> Self {
        Self {
            path: String::new(),
            place: String::new(),
            message: message.into(),
        }
    }

    fn below(mut self, path: &str, place: &str) -> Self {
        self.path.insert_str(0, path);
        let comma = if self.place.is_empty() { "" } else { ", " };
        self.place.insert_str(0, &format!("{place}{comma}"));
        self
    }
}

/// "Step 2, Keys: Too long …", for a list of problems away from the fields.
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.place.is_empty() {
            write!(f, "{}: ", self.place)?;
        }
        f.write_str(&self.message)
    }
}

/// Everything wrong with the value of a field. Empty exactly when the daemon's own check
/// (`Kind::validate`) accepts it.
pub fn check(field: &Field, value: &Value, layouts: &[DeviceLayout]) -> Vec<Problem> {
    let Err(error) = field.kind.validate(value, layouts, "") else {
        return Vec::new();
    };
    let mut problems = Vec::new();
    match (&field.kind, value) {
        (
            Kind::List {
                item,
                min_len,
                max_len,
            },
            Value::Array(items),
        ) => {
            if items.len() < *min_len || items.len() > *max_len {
                problems.push(Problem::new(count(*min_len, *max_len, "items")));
            }
            let name = singular(field.label.as_str());
            // Only for its kind; an item has no description of its own.
            let item = Field::new("", "", (**item).clone());
            for (i, value) in items.iter().enumerate() {
                let (path, place) = (format!("[{i}]"), format!("{name} {}", i + 1));
                let found = check(&item, value, layouts).into_iter();
                problems.extend(found.map(|p| p.below(&path, &place)));
            }
        }
        (Kind::Struct { fields }, Value::Object(object)) => {
            for f in fields {
                let (path, place) = (format!(".{}", f.key), f.label.as_str());
                let found = match object.get(&f.key) {
                    Some(value) => check(f, value, layouts),
                    None if f.default.is_none() => vec![Problem::new("Needs a value.")],
                    None => vec![],
                };
                problems.extend(found.into_iter().map(|p| p.below(&path, place)));
            }
            let unknown = (object.keys()).filter(|k| !fields.iter().any(|f| f.key == **k));
            problems.extend(unknown.map(|key| {
                let message = "Not known here any more. It goes away with the next change.";
                Problem::new(message).below(&format!(".{key}"), key)
            }));
        }
        (Kind::Layout { layout, item }, Value::Object(object)) => {
            let Some(layout) = layouts.iter().find(|l| l.id == *layout) else {
                let message = "The device does not say which keys it has.";
                return vec![Problem::new(message)];
            };
            let item = Field::new("", "", (**item).clone());
            for (key, value) in object {
                let Some(known) = layout.keys.iter().find(|k| k.id == *key) else {
                    let problem = Problem::new("This device has no such key.");
                    problems.push(problem.below(&format!(".{key}"), key));
                    continue;
                };
                let place = known.label.as_ref().map_or(key.as_str(), |l| l.as_str());
                let found = check(&item, value, layouts).into_iter();
                problems.extend(found.map(|p| p.below(&format!(".{key}"), place)));
            }
        }
        _ => problems.push(Problem::new(simple(field, value))),
    }
    if problems.is_empty() {
        // A rule this file does not know: better the daemon's words than none.
        problems.push(Problem::new(error.reason));
    }
    problems
}

/// "Needs 2 to 5 points."
fn count(min: usize, max: usize, what: &str) -> String {
    if min == max {
        format!("Needs exactly {min} {what}.")
    } else if min == 0 {
        format!("Can have at most {max} {what}.")
    } else {
        format!("Needs {min} to {max} {what}.")
    }
}

/// For a value that was refused and has no parts with names.
fn simple(field: &Field, value: &Value) -> String {
    match &field.kind {
        Kind::Bool => "Must be on or off.".into(),
        Kind::Int {
            min,
            max,
            step,
            unit,
        } => {
            let unit = unit.as_ref();
            match value.as_f64() {
                None => "Enter a whole number.".into(),
                Some(n) if n < *min as f64 || n > *max as f64 => {
                    let open = (*min == i64::MIN, *max == i64::MAX);
                    range(&min.to_string(), &max.to_string(), open, unit)
                }
                Some(n) if n.fract() != 0. => "Enter a whole number.".into(),
                Some(n) => {
                    let steps = Steps::of(&field.kind).expect("a number");
                    let near = [steps.moved(n, -1.), steps.moved(n, 1.)].map(number_text);
                    let near = match &near {
                        [a, b] if a == b => a.clone(),
                        [a, b] => format!("{a} or {b}"),
                    };
                    format!("Goes in steps of {}: use {near}.", step)
                }
            }
        }
        Kind::Float { min, max, unit, .. } => match value.as_f64() {
            None => "Enter a number.".into(),
            Some(_) => range(
                &number_text(*min),
                &number_text(*max),
                (*min <= f64::MIN, *max >= f64::MAX),
                unit.as_ref(),
            ),
        },
        Kind::Enum { .. } => match value.as_str() {
            None | Some("") => "Choose one.".into(),
            Some(old) => format!("“{old}” is not offered any more. Choose another."),
        },
        Kind::String { max_len, .. } => {
            let len = value.as_str().map(|s| s.chars().count());
            match (len, max_len) {
                (None, _) => "Enter a text.".into(),
                (Some(len), Some(max)) if len > *max => {
                    let over = len - max;
                    format!("Too long by {over}: at most {max} characters.")
                }
                // A pattern is for programs; what it means is in the description, which the
                // field shows itself.
                _ if field.description.is_some() => "Not accepted: see the description.".into(),
                _ => "Not accepted: characters or a form that are not allowed here.".into(),
            }
        }
        Kind::Color { alpha: false } => "Enter a color such as #ff6600.".into(),
        Kind::Color { alpha: true } => {
            "Enter a color such as #ff6600, or #ff660080 with transparency.".into()
        }
        Kind::Curve {
            x,
            min_points,
            max_points,
            ..
        } => match value.as_array() {
            None => "Enter points as [[x, y], …].".into(),
            Some(points) if points.len() < *min_points || points.len() > *max_points => {
                count(*min_points, *max_points, "points")
            }
            Some(points) => {
                let xs: Option<Vec<f64>> = points.iter().map(|p| p.get(0)?.as_f64()).collect();
                let rising = xs.is_none_or(|xs| xs.windows(2).all(|w| w[0] < w[1]));
                if rising {
                    "A point is outside the graph.".into()
                } else {
                    format!("{} must rise from point to point.", x.label)
                }
            }
        },
        Kind::List { .. } => "Must be a list.".into(),
        Kind::Struct { .. } => "Cannot be read. Enter the values again.".into(),
        Kind::KeyBinding => "Enter an action.".into(),
        Kind::Image { .. } => "Choose a picture.".into(),
        Kind::Layout { .. } => "Cannot be read for the keys of this device.".into(),
        Kind::WebComponent { .. } => "Not accepted.".into(),
    }
}

fn range(min: &str, max: &str, (no_min, no_max): (bool, bool), unit: Option<&Unit>) -> String {
    match (no_min, no_max) {
        (false, true) => format!("Must be at least {}.", with_unit(min, unit)),
        (true, false) => format!("Must be at most {}.", with_unit(max, unit)),
        _ => format!("Must be from {min} to {}.", with_unit(max, unit)),
    }
}

#[cfg(test)]
mod tests {
    use ogm_plugin_api::schema::{Axis, LayoutKey};
    use serde_json::json;

    use super::*;

    fn messages(kind: Kind, value: Value) -> Vec<String> {
        let found = check(&Field::new("f", "Steps", kind), &value, &[pad()]);
        found.iter().map(Problem::to_string).collect()
    }

    fn pad() -> DeviceLayout {
        DeviceLayout {
            id: "pad".into(),
            width: 1.,
            height: 1.,
            keys: vec![LayoutKey::new("k1", 0., 0., 1., 1.).label("K 1")],
        }
    }

    fn dpi() -> Kind {
        Kind::int_with(100, 12000, 50, Some(Unit::Dpi))
    }

    #[test]
    fn numbers() {
        for (value, message) in [
            (json!("abc"), "Enter a whole number."),
            (json!(1.5), "Must be from 100 to 12000 DPI."),
            (json!(150.5), "Enter a whole number."),
            (json!(20000), "Must be from 100 to 12000 DPI."),
            (json!(1620), "Goes in steps of 50: use 1600 or 1650."),
        ] {
            assert_eq!(messages(dpi(), value), [message]);
        }
        let float = Kind::float(0.1, 2., None);
        assert_eq!(messages(float, json!(3)), ["Must be from 0.1 to 2."]);
        let open = Kind::int(0, i64::MAX);
        assert_eq!(messages(open, json!(-1)), ["Must be at least 0."]);
    }

    #[test]
    fn texts_say_what_is_expected() {
        let tag = Kind::String {
            max_len: Some(8),
            pattern: Some("[A-Z0-9]*".into()),
        };
        let long = messages(tag.clone(), json!("ABCDEFGHIJ"));
        assert_eq!(long, ["Too long by 2: at most 8 characters."]);
        let field = Field::new("tag", "Tag", tag).description("Upper-case letters or digits");
        let found = check(&field, &json!("abc!"), &[]);
        let expected = "Not accepted: see the description.";
        assert_eq!(found[0].message, expected);
    }

    #[test]
    fn parts_are_named() {
        let kind = Kind::list(
            Kind::Struct {
                fields: vec![
                    Field::new("name", "Name", Kind::string()),
                    Field::new("dpi", "DPI", dpi()).default_value(800),
                ],
            },
            1,
            2,
        );
        let value = json!([{ "name": "a", "dpi": 1 }, { "old": 1 }]);
        let found = check(&Field::new("s", "Steps", kind.clone()), &value, &[]);
        let paths: Vec<_> = found.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, ["[0].dpi", "[1].name", "[1].old"]);
        let text = "Step 1, DPI: Must be from 100 to 12000 DPI.";
        assert_eq!(found[0].to_string(), text);
        assert_eq!(found[1].to_string(), "Step 2, Name: Needs a value.");
        assert_eq!(messages(kind, json!([])), ["Needs 1 to 2 items."]);
        let keys = Kind::layout("pad", Kind::color());
        let value = json!({ "k1": "red" });
        assert_eq!(
            messages(keys, value),
            ["K 1: Enter a color such as #ff6600."]
        );
    }

    /// The daemon decides; this must neither let through nor stop anything else.
    #[test]
    fn agrees_with_the_schema() {
        let axis = || Axis::new("Temperature", 0., 100., None);
        let kinds = [
            Kind::Bool,
            dpi(),
            Kind::float(0., 1., None),
            Kind::options([("a", "A"), ("b", "B")]),
            Kind::String {
                max_len: Some(3),
                pattern: Some("[a-z]*".into()),
            },
            Kind::color(),
            Kind::Color { alpha: true },
            Kind::Curve {
                x: axis(),
                y: axis(),
                min_points: 2,
                max_points: 3,
            },
            Kind::list(Kind::int(0, 10), 1, 2),
            Kind::Struct {
                fields: vec![Field::new("a", "A", Kind::Bool)],
            },
            Kind::KeyBinding,
            Kind::Image {
                width: 1,
                height: 1,
            },
            Kind::layout("pad", Kind::color()),
            Kind::layout("gone", Kind::color()),
            Kind::WebComponent {
                component: "a/b".into(),
                height: 1,
            },
        ];
        let values = [
            json!(null),
            json!(true),
            json!(0),
            json!(0.5),
            json!(150),
            json!(175),
            json!(""),
            json!("a"),
            json!("abcd"),
            json!("A"),
            json!("#ff6600"),
            json!("#ff660080"),
            json!([]),
            json!([1]),
            json!([1, 20]),
            json!([[1, 1], [2, 2]]),
            json!([[2, 1], [1, 2]]),
            json!([[2, 1], [300, 2]]),
            json!({}),
            json!({ "a": true }),
            json!({ "a": 1, "b": 1 }),
            json!({ "action": "x" }),
            json!({ "action": "x", "y": 1 }),
            json!({ "k1": "#ff6600" }),
            json!({ "k9": "#ff6600" }),
        ];
        for kind in &kinds {
            for value in &values {
                let field = Field::new("f", "F", kind.clone());
                let found = check(&field, value, &[pad()]);
                let right = kind.validate(value, &[pad()], "").is_ok();
                assert_eq!(found.is_empty(), right, "{kind:?} {value}: {found:?}");
                for problem in found {
                    // None of the schema's own wording.
                    let message = &problem.message;
                    assert!(message.ends_with('.'), "{message}");
                    assert!(!message.contains('`'), "{message}");
                }
            }
        }
    }
}
