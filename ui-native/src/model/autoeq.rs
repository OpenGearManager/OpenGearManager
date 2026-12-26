// SPDX-License-Identifier: MIT
//! Reads the "ParametricEQ.txt" files of AutoEQ (the format of Equalizer APO):
//!
//! ```text
//! Preamp: -6.2 dB
//! Filter 1: ON PK Fc 105 Hz Gain -3.2 dB Q 0.70
//! ```

use ogm_mixer_model::model::{Band, BandKind};

use super::eq::{DEFAULT_Q, GAIN, MAX_BANDS, clean_band, clean_preamp, has_gain};

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedEq {
    pub preamp_db: f64,
    pub bands: Vec<Band>,
    /// What was left out or changed, for the user.
    pub notes: Vec<String>,
}

fn kind(name: &str) -> Option<BandKind> {
    Some(match name.to_ascii_uppercase().as_str() {
        "PK" | "PEQ" => BandKind::Peaking,
        "LS" | "LSC" | "LSQ" => BandKind::LowShelf,
        "HS" | "HSC" | "HSQ" => BandKind::HighShelf,
        "LP" | "LPQ" => BandKind::LowPass,
        "HP" | "HPQ" => BandKind::HighPass,
        "NO" => BandKind::Notch,
        _ => return None,
    })
}

/// `text` after `word` (in either case), if it begins with it.
fn after<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let head = text.get(..word.len())?;
    head.eq_ignore_ascii_case(word).then(|| &text[word.len()..])
}

fn in_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The number at the start of `text` (`,` is a decimal point too) and the rest.
fn number(text: &str) -> Option<(f64, &str)> {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let mut at = usize::from(text.starts_with(['+', '-']));
    let whole = digits(&text[at..]);
    at += whole;
    if text[at..].starts_with(['.', ',']) {
        let part = digits(&text[at + 1..]);
        if whole + part > 0 {
            at += 1 + part;
        }
    }
    let value = text[..at].replace(',', ".").parse().ok()?;
    Some((value, &text[at..]))
}

/// The number behind the word `name` that has `unit` behind it: "Fc 105 Hz".
fn value(line: &str, name: &str, unit: &str) -> Option<f64> {
    let mut before = None;
    for (at, c) in line.char_indices() {
        let starts_word = !before.is_some_and(in_word);
        before = Some(c);
        let found = (starts_word.then(|| after(&line[at..], name)).flatten())
            .and_then(|rest| number(rest.trim_start()))
            .filter(|(_, rest)| unit.is_empty() || after(rest.trim_start(), unit).is_some());
        if let Some((value, _)) = found {
            return Some(value);
        }
    }
    None
}

/// The text behind `Preamp:`.
fn preamp_line(line: &str) -> Option<&str> {
    after(line, "preamp")?.trim_start().strip_prefix(':')
}

/// `Filter 3: ON PK …`: whether it is on, and its type.
fn filter_line(line: &str) -> Option<(bool, &str)> {
    let rest = after(line, "filter")?.trim_start();
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let (on, rest) = match after(rest, "on") {
        Some(rest) => (true, rest),
        None => (false, after(rest, "off")?),
    };
    if rest.starts_with(in_word) {
        return None;
    }
    let rest = rest.trim_start();
    let end = rest.find(|c: char| !c.is_ascii_alphabetic());
    Some((on, &rest[..end.unwrap_or(rest.len())]))
}

/// Fails with a readable message when there is nothing to import.
pub fn parse_parametric_eq(text: &str) -> Result<ParsedEq, String> {
    let mut preamp = None;
    let mut bands: Vec<Band> = Vec::new();
    let mut notes = Vec::new();
    let mut limited = false;
    for (n, raw) in text.split('\n').enumerate() {
        let line = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let place = format!("Line {}", n + 1);
        if let Some(rest) = preamp_line(line) {
            match number(rest.trim_start()) {
                Some((db, _)) => {
                    preamp = Some(clean_preamp(db));
                    limited |= db.abs() > GAIN.max;
                }
                None => notes.push(format!("{place}: no number in the preamp")),
            }
            continue;
        }
        let Some((on, name)) = filter_line(line) else {
            notes.push(format!("{place} is not a filter, skipped"));
            continue;
        };
        // Equalizer APO writes unused filters as "OFF", or "ON None".
        if !on || name.eq_ignore_ascii_case("none") {
            continue;
        }
        let Some(kind) = kind(name) else {
            let text = format!("{place}: filter type “{name}” is not supported, skipped");
            notes.push(text);
            continue;
        };
        let Some(freq) = value(line, "Fc", "Hz") else {
            notes.push(format!("{place}: no frequency, skipped"));
            continue;
        };
        let gain = value(line, "Gain", "dB");
        if gain.is_none() && has_gain(kind) {
            notes.push(format!("{place}: no gain, skipped"));
            continue;
        }
        let band = Band {
            kind,
            freq,
            q: value(line, "Q", "").unwrap_or(DEFAULT_Q),
            gain_db: gain.unwrap_or(0.0),
        };
        let clean = clean_band(&band);
        limited |= (clean.freq - band.freq).abs() > 1.0
            || (clean.q - band.q).abs() > 0.01
            || (clean.gain_db - band.gain_db).abs() > 0.1;
        bands.push(clean);
    }
    if bands.is_empty() && preamp.is_none() {
        return Err(
            "No equalizer settings found. Expected lines like “Filter 1: ON PK Fc 105 Hz \
             Gain -3.2 dB Q 0.70”."
                .into(),
        );
    }
    if limited {
        notes.push("Values outside the equalizer's range were limited".into());
    }
    if bands.len() > MAX_BANDS {
        let all = bands.len();
        notes.push(format!(
            "Only the first {MAX_BANDS} of {all} filters were taken"
        ));
        bands.truncate(MAX_BANDS);
    }
    Ok(ParsedEq {
        preamp_db: preamp.unwrap_or(0.0),
        bands,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Preamp: -6.2 dB
Filter 1: ON LSC Fc 105 Hz Gain -3.2 dB Q 0.70
Filter 2: ON PK Fc 2351 Hz Gain 4.1 dB Q 1.42\r
Filter 3: OFF PK Fc 100 Hz Gain 1.0 dB Q 1.00
Filter 4: ON HSC Fc 10000 Hz Gain -0.5 dB Q 0.70
";

    fn band(kind: BandKind, freq: f64, q: f64, gain_db: f64) -> Band {
        Band {
            kind,
            freq,
            q,
            gain_db,
        }
    }

    #[test]
    fn reads_preamp_and_filters() {
        let eq = parse_parametric_eq(TEXT).unwrap();
        assert_eq!(eq.preamp_db, -6.2);
        assert_eq!(
            eq.bands,
            [
                band(BandKind::LowShelf, 105.0, 0.7, -3.2),
                band(BandKind::Peaking, 2351.0, 1.42, 4.1),
                band(BandKind::HighShelf, 10_000.0, 0.7, -0.5),
            ]
        );
        assert!(eq.notes.is_empty());
    }

    #[test]
    fn says_what_it_leaves_out() {
        let many: String = (1..=12)
            .map(|i| format!("Filter {i}: ON PK Fc {} Hz Gain 1 dB Q 1\n", 100 * i))
            .collect();
        let text = format!(
            "# made by hand\nhello\n{many}Filter 13: ON XX Fc 1 Hz Gain 1 dB\nFilter 14: ON None"
        );
        let eq = parse_parametric_eq(&text).unwrap();
        assert_eq!(eq.bands.len(), 10);
        assert_eq!(eq.preamp_db, 0.0);
        assert_eq!(
            eq.notes,
            [
                "Line 2 is not a filter, skipped",
                "Line 15: filter type “XX” is not supported, skipped",
                "Only the first 10 of 12 filters were taken",
            ]
        );
    }

    #[test]
    fn limits_values_and_refuses_other_text() {
        let text = "Preamp: -25 dB\nFilter 1: ON PK Fc 10 Hz Gain 30 dB Q 0.01";
        let eq = parse_parametric_eq(text).unwrap();
        assert_eq!(eq.preamp_db, -20.0);
        assert_eq!(eq.bands, [band(BandKind::Peaking, 20.0, 0.1, 20.0)]);
        assert_eq!(eq.notes.len(), 1);
        let e = parse_parametric_eq("some text").unwrap_err();
        assert!(e.contains("No equalizer settings"), "{e}");
    }

    /// Not in the old tests: what its regular expressions let through.
    #[test]
    fn is_not_strict_about_spelling() {
        let text = "\u{feff}PREAMP : +3,5dB\nfilter: on lpq fc .5e Fc 1000,5Hz Q0,9\n\
                    Filter 2: ON HP Fc 80 Hz\nFilter 3: ONE PK Fc 80 Hz Gain 1 dB\n\
                    Filter 4: ON PK Fc 80 Hz\nFilter 5: ON PK Gain 1 dB\nPreamp: loud\nÄ";
        let eq = parse_parametric_eq(text).unwrap();
        assert_eq!(eq.preamp_db, 3.5);
        assert_eq!(
            eq.bands,
            [
                band(BandKind::LowPass, 1001.0, 0.9, 0.0),
                band(BandKind::HighPass, 80.0, 0.71, 0.0),
            ]
        );
        assert_eq!(
            eq.notes,
            [
                "Line 4 is not a filter, skipped",
                "Line 5: no gain, skipped",
                "Line 6: no frequency, skipped",
                "Line 7: no number in the preamp",
                "Line 8 is not a filter, skipped",
            ]
        );
    }
}
