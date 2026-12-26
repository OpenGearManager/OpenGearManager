// SPDX-License-Identifier: MIT
//! The equalizer as the editor shows it: the response curve to draw, the logarithmic axis,
//! presets, and what a drag, the wheel or a key changes. The filters are the plugin's own
//! (`ogm_mixer_model::dsp`).

use ogm_mixer_model::dsp::{Biquad, linear_to_db};
use ogm_mixer_model::model::{Band, BandKind, Eq};

pub use ogm_mixer_model::model::MAX_BANDS;

/// Smallest and largest value the document allows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
}

impl Range {
    /// Text fields can give NaN; it becomes `other`.
    fn clamp(self, value: f64, other: f64) -> f64 {
        if value.is_nan() {
            other
        } else {
            value.clamp(self.min, self.max)
        }
    }
}

/// Hz.
pub const FREQ: Range = Range {
    min: 20.0,
    max: 20_000.0,
};
pub const Q: Range = Range {
    min: 0.1,
    max: 10.0,
};
/// dB, of a band, the preamp and a surround effect.
pub const GAIN: Range = Range {
    min: -20.0,
    max: 20.0,
};
/// `q` of a band that does not say.
pub const DEFAULT_Q: f64 = 0.71;
/// The curve is drawn for this sample rate.
pub const RATE: u32 = 48_000;

pub const BAND_KINDS: [BandKind; 6] = [
    BandKind::Peaking,
    BandKind::LowShelf,
    BandKind::HighShelf,
    BandKind::LowPass,
    BandKind::HighPass,
    BandKind::Notch,
];

pub fn kind_label(kind: BandKind) -> &'static str {
    match kind {
        BandKind::Peaking => "Bell",
        BandKind::LowShelf => "Low shelf",
        BandKind::HighShelf => "High shelf",
        BandKind::LowPass => "Low pass",
        BandKind::HighPass => "High pass",
        BandKind::Notch => "Notch",
    }
}

/// Passes and the notch have no gain.
pub fn has_gain(kind: BandKind) -> bool {
    matches!(
        kind,
        BandKind::Peaking | BandKind::LowShelf | BandKind::HighShelf
    )
}

// ---- the curve

/// Response of bands in series with a preamp, in dB, at each of `freqs` (Hz).
pub fn response_db(bands: &[Band], preamp_db: f64, freqs: &[f64], rate: u32) -> Vec<f64> {
    let filters: Vec<_> = bands.iter().map(|b| Biquad::new(b, rate)).collect();
    let at = |freq: &f64| {
        let gains = filters
            .iter()
            .map(|f| linear_to_db(f.magnitude(*freq, rate)));
        gains.fold(preamp_db, |sum, db| sum + db)
    };
    freqs.iter().map(at).collect()
}

/// Position 0–1 of a frequency on the logarithmic axis.
pub fn freq_to_x(freq: f64) -> f64 {
    (freq / FREQ.min).ln() / (FREQ.max / FREQ.min).ln()
}

pub fn x_to_freq(x: f64) -> f64 {
    FREQ.min * (FREQ.max / FREQ.min).powf(x)
}

/// `n` (at least 2) frequencies evenly spread over the axis.
pub fn log_freqs(n: usize) -> Vec<f64> {
    let last = n.saturating_sub(1).max(1) as f64;
    (0..n).map(|i| x_to_freq(i as f64 / last)).collect()
}

/// Where the band's handle is, in dB: on the curve of a lone bell, moved by the preamp.
pub fn handle_db(eq: &Eq, band: &Band) -> f64 {
    let gain = if has_gain(band.kind) {
        band.gain_db
    } else {
        0.0
    };
    gain + eq.preamp_db
}

// ---- values

/// To the next multiple of `step`; halves go up. Never gives -0.
fn round(value: f64, step: f64) -> f64 {
    (value / step + 0.5).floor() / (1.0 / step) + 0.0
}

/// A band within the ranges of the document, rounded to what anyone can hear or read.
pub fn clean_band(band: &Band) -> Band {
    let freq = FREQ.clamp(band.freq, 1000.0);
    Band {
        kind: band.kind,
        freq: round(freq, if freq < 100.0 { 0.1 } else { 1.0 }),
        q: round(Q.clamp(band.q, DEFAULT_Q), 0.01),
        gain_db: round(GAIN.clamp(band.gain_db, 0.0), 0.1),
    }
}

pub fn clean_preamp(db: f64) -> f64 {
    round(GAIN.clamp(db, 0.0), 0.1)
}

pub fn flat_eq() -> Eq {
    Eq {
        enabled: true,
        preamp_db: 0.0,
        bands: Vec::new(),
    }
}

/// With at most `digits` decimals, and no zeros at the end.
fn short(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    let text = match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.'),
        false => &text,
    };
    if text == "-0" { "0" } else { text }.to_owned()
}

/// "105 Hz", "1.2 kHz".
pub fn format_freq(freq: f64) -> String {
    if freq >= 1000.0 {
        format!("{} kHz", short(freq / 1000.0, 2))
    } else {
        format!("{} Hz", short(freq, 1))
    }
}

/// "+3.5 dB".
pub fn format_gain(db: f64) -> String {
    let sign = if db > 0.0 { "+" } else { "" };
    format!("{sign}{} dB", short(db, 1))
}

/// "105 Hz, +3 dB, Q 0.71": what the handle of a band is called.
pub fn band_text(band: &Band) -> String {
    let mut text = format_freq(band.freq);
    if has_gain(band.kind) {
        text += &format!(", {}", format_gain(band.gain_db));
    }
    format!("{text}, Q {}", band.q)
}

// ---- presets

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub preamp_db: f64,
    pub bands: &'static [Band],
}

const fn band(kind: BandKind, freq: f64, gain_db: f64, q: f64) -> Band {
    Band {
        kind,
        freq,
        q,
        gain_db,
    }
}

/// The preamp of each makes room for its boost, so that loud programs do not clip.
pub const PRESETS: &[EqPreset] = &[
    EqPreset {
        id: "flat",
        label: "Flat",
        preamp_db: 0.0,
        bands: &[],
    },
    EqPreset {
        id: "bass_boost",
        label: "Bass boost",
        preamp_db: -6.0,
        bands: &[band(BandKind::LowShelf, 105.0, 6.0, 0.71)],
    },
    EqPreset {
        id: "treble_boost",
        label: "Treble boost",
        preamp_db: -5.0,
        bands: &[band(BandKind::HighShelf, 6000.0, 5.0, 0.71)],
    },
    EqPreset {
        id: "vocal",
        label: "Vocal clarity",
        preamp_db: -4.0,
        bands: &[
            band(BandKind::HighPass, 80.0, 0.0, 0.71),
            band(BandKind::Peaking, 300.0, -2.5, 1.0),
            band(BandKind::Peaking, 3000.0, 4.0, 0.9),
        ],
    },
    EqPreset {
        id: "loudness",
        label: "Loudness",
        preamp_db: -6.0,
        bands: &[
            band(BandKind::LowShelf, 100.0, 6.0, 0.71),
            band(BandKind::Peaking, 700.0, -1.5, 0.7),
            band(BandKind::HighShelf, 9000.0, 4.0, 0.71),
        ],
    },
];

/// The preset an equalizer is set to, if any.
pub fn preset_of(eq: &Eq) -> Option<&'static EqPreset> {
    PRESETS
        .iter()
        .find(|p| p.preamp_db == eq.preamp_db && p.bands == eq.bands)
}

/// Sets preamp and bands; on or off stays.
pub fn apply_preset(eq: &mut Eq, preset: &EqPreset) {
    eq.preamp_db = preset.preamp_db;
    eq.bands = preset.bands.to_vec();
}

// ---- edits

/// What "Add band" adds.
pub const NEW_BAND: Band = band(BandKind::Peaking, 1000.0, 0.0, 1.0);

/// Puts a cleaned band at `index`. False: nothing changed, so there is nothing to send.
pub fn set_band(eq: &mut Eq, index: usize, band: &Band) -> bool {
    let clean = clean_band(band);
    match eq.bands.get_mut(index) {
        Some(old) if *old != clean => {
            *old = clean;
            true
        }
        _ => false,
    }
}

/// Adds a band at the end and gives its index. `None`: there are [`MAX_BANDS`] already.
pub fn add_band(eq: &mut Eq, band: &Band) -> Option<usize> {
    if eq.bands.len() >= MAX_BANDS {
        return None;
    }
    eq.bands.push(clean_band(band));
    Some(eq.bands.len() - 1)
}

/// The band to add for a double-click on the graph, at `x` (0–1 of the axis) and `db`.
pub fn band_at(eq: &Eq, x: f64, db: f64) -> Band {
    Band {
        freq: x_to_freq(x),
        gain_db: db - eq.preamp_db,
        ..NEW_BAND
    }
}

/// A band whose handle was moved by `dx` (part of the axis, 0–1) and `db`. While dragging,
/// go on from the result, not from the rounded band in the document, or slow drags stand
/// still.
pub fn moved(band: &Band, dx: f64, db: f64) -> Band {
    let gain = if has_gain(band.kind) { db } else { 0.0 };
    Band {
        freq: band.freq * (FREQ.max / FREQ.min).powf(dx),
        gain_db: band.gain_db + gain,
        ..*band
    }
}

/// A band whose handle was moved up by `up` pixels with Shift or Alt: a sharper one.
pub fn sharpened(band: &Band, up: f64) -> Band {
    Band {
        q: band.q * (up / 40.0).exp2(),
        ..*band
    }
}

/// One step of the wheel; up makes it sharper.
pub fn wheeled(band: &Band, up: bool) -> Band {
    let q = band.q * (if up { 0.15f64 } else { -0.15 }).exp2();
    Band {
        q: Q.clamp(q, DEFAULT_Q),
        ..*band
    }
}

/// What a key does to a band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nudge {
    /// Left and right.
    Lower,
    Higher,
    /// Up and down.
    Louder,
    Quieter,
    /// Page up and page down.
    Sharper,
    Wider,
}

/// The band after a key, with Shift in fine steps. `None`: this kind has no gain.
pub fn nudged(band: &Band, nudge: Nudge, fine: bool) -> Option<Band> {
    if !has_gain(band.kind) && matches!(nudge, Nudge::Louder | Nudge::Quieter) {
        return None;
    }
    let freq = (if fine { 1.0 / 24.0 } else { 1.0f64 / 6.0 }).exp2();
    let gain = if fine { 0.1 } else { 1.0 };
    let mut next = *band;
    match nudge {
        Nudge::Lower => next.freq /= freq,
        Nudge::Higher => next.freq *= freq,
        Nudge::Louder => next.gain_db += gain,
        Nudge::Quieter => next.gain_db -= gain,
        Nudge::Sharper => next.q *= 1.15,
        Nudge::Wider => next.q /= 1.15,
    }
    Some(next)
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    struct Vectors {
        vectors: Vec<Vector>,
    }

    #[derive(Deserialize)]
    struct Vector {
        band: Band,
        rate: u32,
        coefficients: Coefficients,
        magnitude: Vec<Point>,
    }

    #[derive(Deserialize)]
    struct Coefficients {
        b0: f64,
        b1: f64,
        b2: f64,
        a1: f64,
        a2: f64,
    }

    #[derive(Deserialize)]
    struct Point {
        freq: f64,
        db: f64,
    }

    fn vectors() -> Vec<Vector> {
        // A copy of the file of that name in ogm-plugin-mixer.
        let text = include_str!("../../tests/data/eq_vectors.json");
        serde_json::from_str::<Vectors>(text).unwrap().vectors
    }

    fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() < by, "{a} is not {b}");
    }

    #[test]
    fn the_response_fits_the_vectors_of_the_plugin() {
        let vectors = vectors();
        assert!(vectors.len() > 10);
        for v in &vectors {
            let (f, want) = (Biquad::new(&v.band, v.rate), &v.coefficients);
            for (a, b) in [
                (f.b0, want.b0),
                (f.b1, want.b1),
                (f.b2, want.b2),
                (f.a1, want.a1),
                (f.a2, want.a2),
            ] {
                // The file has nine decimals.
                near(a, b, 1e-8);
            }
            let freqs: Vec<_> = v.magnitude.iter().map(|m| m.freq).collect();
            let curve = response_db(&[v.band], 0.0, &freqs, v.rate);
            for (db, m) in curve.iter().zip(&v.magnitude) {
                near(*db, m.db, 1e-6);
            }
        }
    }

    #[test]
    fn adds_bands_and_preamp_up() {
        let vectors = vectors();
        let (a, b) = (&vectors[0], &vectors[1]);
        let freqs: Vec<_> = a.magnitude.iter().map(|m| m.freq).collect();
        let curve = response_db(&[a.band, b.band], -3.0, &freqs, a.rate);
        for (i, db) in curve.iter().enumerate() {
            near(*db, a.magnitude[i].db + b.magnitude[i].db - 3.0, 5e-7);
        }
    }

    #[test]
    fn the_axis_is_logarithmic_and_invertible() {
        assert_eq!([freq_to_x(20.0), freq_to_x(20_000.0)], [0.0, 1.0]);
        near(freq_to_x(200.0), 1.0 / 3.0, 1e-10);
        near(x_to_freq(freq_to_x(1234.0)), 1234.0, 1e-6);
        let list: Vec<_> = log_freqs(4).iter().map(|f| f.round()).collect();
        assert_eq!(list, [20.0, 200.0, 2000.0, 20_000.0]);
    }

    #[test]
    fn keeps_bands_in_range() {
        let bell = |freq, q, gain_db| band(BandKind::Peaking, freq, gain_db, q);
        assert_eq!(clean_band(&bell(5.0, 99.0, -30.0)), bell(20.0, 10.0, -20.0));
        let clean = clean_band(&bell(1234.56, 0.7072, -0.04));
        assert_eq!(clean, bell(1235.0, 0.71, 0.0));
        assert!(clean.gain_db.is_sign_positive());
        assert_eq!(format_freq(62.5), "62.5 Hz");
        assert_eq!(format_freq(12_500.0), "12.5 kHz");
        // Not in the old tests: what a text field may hold, and texts.
        let nan = clean_band(&bell(f64::NAN, f64::NAN, f64::NAN));
        assert_eq!(nan, bell(1000.0, 0.71, 0.0));
        assert_eq!(format_freq(100.0), "100 Hz");
        assert_eq!([format_gain(-0.04), format_gain(3.0)], ["0 dB", "+3 dB"]);
        assert_eq!(band_text(&bell(105.0, 0.7, -3.2)), "105 Hz, -3.2 dB, Q 0.7");
    }

    #[test]
    fn knows_its_presets() {
        for p in PRESETS {
            let mut eq = Eq {
                enabled: false,
                ..flat_eq()
            };
            apply_preset(&mut eq, p);
            assert_eq!(preset_of(&eq).map(|p| p.id), Some(p.id));
            let clean: Vec<_> = p.bands.iter().map(clean_band).collect();
            assert_eq!(clean, p.bands);
            // The preamp makes room for the boost.
            let curve = response_db(p.bands, p.preamp_db, &log_freqs(200), RATE);
            assert!(curve.iter().all(|db| *db < 0.5), "{}", p.id);
        }
        let other = Eq {
            preamp_db: -1.0,
            ..flat_eq()
        };
        assert_eq!(preset_of(&other), None);
    }

    /// Not in the old tests: the editor did this itself.
    #[test]
    fn drags_wheels_and_keys_change_a_band() {
        let bell = NEW_BAND;
        // A third of the axis is a factor of ten.
        let next = moved(&bell, 1.0 / 3.0, 2.0);
        near(next.freq, 10_000.0, 1e-6);
        assert_eq!(next.gain_db, 2.0);
        assert_eq!(sharpened(&bell, 40.0).q, 2.0);
        assert!(wheeled(&bell, true).q > 1.0 && wheeled(&bell, false).q < 1.0);
        let up = nudged(&bell, Nudge::Louder, true).unwrap();
        near(up.gain_db, 0.1, 1e-9);
        let pass = Band {
            kind: BandKind::LowPass,
            ..bell
        };
        assert_eq!(moved(&pass, 0.0, 5.0), pass);
        assert_eq!(nudged(&pass, Nudge::Louder, false), None);

        let mut eq = flat_eq();
        eq.preamp_db = -6.0;
        let added = band_at(&eq, freq_to_x(200.0), -4.0);
        assert_eq!(add_band(&mut eq, &added), Some(0));
        near(eq.bands[0].freq, 200.0, 1e-9);
        assert_eq!(handle_db(&eq, &eq.bands[0]), -4.0);
        let same = eq.bands[0];
        assert!(!set_band(&mut eq, 0, &same));
        assert!(set_band(&mut eq, 0, &sharpened(&same, 40.0)));
        while add_band(&mut eq, &bell).is_some() {}
        assert_eq!(eq.bands.len(), MAX_BANDS);
    }
}
