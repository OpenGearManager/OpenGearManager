// SPDX-License-Identifier: MIT
//! What a `clock` instance shows at a moment.

use jiff::{Timestamp, tz::TimeZone};
use ogm_plugin_api::Value;

use crate::str_of;

/// The large line and the lines under it, for the settings `s` at `now`. `system` is the
/// zone used when the settings name none.
pub(crate) fn text(s: &Value, now: Timestamp, system: TimeZone) -> (String, String) {
    let zone = match str_of(s, "timezone").trim() {
        "" => system,
        name => match TimeZone::get(name) {
            Ok(z) => z,
            Err(_) => return ("?".into(), format!("No time zone\n{name}")),
        },
    };
    let now = now.to_zoned_datetime(zone);
    let time = match (str_of(s, "clock"), s["seconds"] == true) {
        ("12", false) => "%-I:%M %p",
        ("12", true) => "%-I:%M:%S %p",
        (_, false) => "%H:%M",
        (_, true) => "%H:%M:%S",
    };
    let date = match str_of(s, "date_format") {
        "dmy" => "%d.%m.%Y",
        "mdy" => "%m/%d/%Y",
        "iso" => "%Y-%m-%d",
        _ => "%a %-d %b",
    };
    let (time, date) = (
        now.strftime(time).to_string(),
        now.strftime(date).to_string(),
    );
    let label = str_of(s, "label");
    let (big, under) = match str_of(s, "show") {
        "time" => (time, String::new()),
        "date" => (date, String::new()),
        _ => (time, date),
    };
    let under: Vec<&str> = [under.as_str(), label]
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect();
    (big, under.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_and_zones() {
        let now: Timestamp = "2026-12-24T18:05:09Z".parse().unwrap();
        let show = |s: Value| text(&s, now, TimeZone::UTC);
        let two = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(show(json!({})), two("18:05", "Thu 24 Dec"));
        assert_eq!(
            show(json!({"timezone": "Asia/Tokyo", "label": "Tokyo", "seconds": true})),
            two("03:05:09", "Fri 25 Dec\nTokyo")
        );
        assert_eq!(
            show(json!({"show": "time", "clock": "12"})),
            two("6:05 PM", "")
        );
        assert_eq!(
            show(json!({"show": "date", "date_format": "iso"})),
            two("2026-12-24", "")
        );
        assert_eq!(show(json!({"timezone": "Mars/Base"})).0, "?");
    }
}
