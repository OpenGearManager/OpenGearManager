// SPDX-License-Identifier: MIT
//! What instances remember while no control shows them: counters and toggles (kept on
//! disk) and timers (until OGM stops).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;

use ogm_plugin_api::Value;
use serde_json::json;

use crate::{ids, lock, str_of};

/// Counts and toggles by instance id, in `state.json` of the plugin's directory.
pub(crate) struct Memory {
    file: Option<PathBuf>,
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    values: BTreeMap<String, Value>,
    /// The file misses a change.
    changed: bool,
    /// Nothing is written any more: the file may belong to a newer provider.
    closed: bool,
}

impl Memory {
    pub fn load(dir: Option<PathBuf>) -> Memory {
        let file = dir.map(|d| d.join("state.json"));
        let values = file
            .as_ref()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Memory {
            file,
            kept: Mutex::new(Kept {
                values,
                ..Kept::default()
            }),
        }
    }

    pub fn get(&self, instance: &str) -> Option<Value> {
        lock(&self.kept).values.get(instance).cloned()
    }

    /// Remember (`Some`) or forget.
    pub fn set(&self, instance: &str, value: Option<Value>) {
        let mut k = lock(&self.kept);
        match value {
            Some(new) => k.values.insert(instance.to_owned(), new),
            None => k.values.remove(instance),
        };
        k.changed = true;
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.kept).values.is_empty()
    }

    /// Forget all instances but those `keep` wants.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        let mut k = lock(&self.kept);
        let before = k.values.len();
        k.values.retain(|id, _| keep(id));
        k.changed |= k.values.len() != before;
    }

    /// Write what changed (blocking, small).
    pub fn save(&self) {
        // Held while writing: saves happen one after the other.
        self.write(&mut lock(&self.kept));
    }

    /// Write what changed, for the last time.
    pub fn close(&self) {
        let mut k = lock(&self.kept);
        self.write(&mut k);
        k.closed = true;
    }

    fn write(&self, k: &mut Kept) {
        let Some(file) = &self.file else { return };
        if !k.changed || k.closed {
            return;
        }
        let write = || {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let new = file.with_extension("json.new");
            std::fs::write(&new, json!(k.values).to_string())?;
            std::fs::rename(&new, file)
        };
        match write() {
            Ok(()) => k.changed = false,
            Err(e) => tracing::warn!("cannot save {}: {e}", file.display()),
        }
    }
}

/// The count of a `counter`: what it is now, else the start.
pub(crate) fn count(kept: Option<&Value>, settings: &Value) -> i64 {
    kept.and_then(|k| k["count"].as_i64())
        .unwrap_or_else(|| settings["start"].as_i64().unwrap_or(0))
}

/// Which state a `toggle` is in: the key of its settings.
pub(crate) fn toggled(kept: Option<&Value>) -> &'static str {
    match kept {
        Some(k) if k["second"] == true => "second",
        _ => "first",
    }
}

/// A countdown or stopwatch. Times in milliseconds; `now` is the wall clock, so time spent
/// asleep counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Timer {
    /// Ran for this long before `since`.
    past: i64,
    since: Option<i64>,
    /// Added to (or taken from) the configured time.
    extra: i64,
}

const MINUTE: i64 = 60_000;

/// What a timer does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Ready,
    Running,
    Paused,
    /// The time is over.
    Done,
}

/// The configured time of a countdown; `None`: a stopwatch.
fn configured(settings: &Value) -> Option<i64> {
    if str_of(settings, "mode") == "stopwatch" {
        return None;
    }
    let minutes = settings["minutes"].as_i64().unwrap_or(5);
    let seconds = settings["seconds"].as_i64().unwrap_or(0);
    Some((minutes * MINUTE + seconds * 1000).max(1000))
}

impl Timer {
    fn elapsed(&self, now: i64) -> i64 {
        self.past + self.since.map_or(0, |s| (now - s).max(0))
    }

    fn total(&self, settings: &Value) -> Option<i64> {
        Some(configured(settings)? + self.extra)
    }

    pub fn phase(&self, settings: &Value, now: i64) -> Phase {
        let elapsed = self.elapsed(now);
        match self.total(settings) {
            Some(total) if elapsed >= total => Phase::Done,
            _ if self.since.is_some() => Phase::Running,
            _ if elapsed > 0 => Phase::Paused,
            _ => Phase::Ready,
        }
    }

    /// Start, pause or go on; when the time is over, get ready again.
    pub fn press(&mut self, settings: &Value, now: i64) {
        match self.phase(settings, now) {
            Phase::Done => *self = Timer::default(),
            Phase::Running => {
                self.past = self.elapsed(now);
                self.since = None;
            }
            Phase::Ready | Phase::Paused => self.since = Some(now),
        }
    }

    /// Change the time of a countdown by `minutes`; never below what already passed.
    pub fn adjust(&mut self, settings: &Value, minutes: i64, now: i64) {
        let Some(total) = self.total(settings) else {
            return;
        };
        let new = total + minutes * MINUTE;
        if self.phase(settings, now) != Phase::Done
            && new > self.elapsed(now)
            && new <= 100 * 60 * MINUTE
        {
            self.extra += minutes * MINUTE;
        }
    }

    /// The time to show, and how much of a countdown is left (percent).
    pub fn show(&self, settings: &Value, now: i64) -> (String, Option<u8>) {
        let elapsed = self.elapsed(now);
        let Some(total) = self.total(settings) else {
            return (duration(elapsed / 1000), None);
        };
        let left = (total - elapsed).max(0);
        let percent = u8::try_from(left * 100 / total.max(1)).unwrap_or(100);
        // Rounded up: 0:00 is the end.
        (duration((left + 999) / 1000), Some(percent))
    }
}

/// `4:05`, `1:04:05`.
fn duration(seconds: i64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Whether instances of `action` keep something in [`Memory`].
pub(crate) fn remembers(action: &str) -> bool {
    matches!(action, ids::COUNTER | ids::TOGGLE)
}

/// The running timers and stopwatches, by instance id.
pub(crate) type Timers = Mutex<HashMap<String, Timer>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown() {
        let s = json!({"minutes": 1, "seconds": 5});
        let mut t = Timer::default();
        assert_eq!(t.show(&s, 0), ("1:05".into(), Some(100)));
        assert_eq!(t.phase(&s, 0), Phase::Ready);
        t.press(&s, 1000);
        assert_eq!(t.show(&s, 1001).0, "1:05");
        assert_eq!(t.show(&s, 2000).0, "1:04");
        t.press(&s, 6000);
        assert_eq!(t.phase(&s, 99_000), Phase::Paused);
        assert_eq!(t.show(&s, 99_000).0, "1:00");
        // A minute less would be over already: refused.
        t.adjust(&s, -1, 99_000);
        assert_eq!(t.show(&s, 99_000).0, "1:00");
        t.adjust(&s, 1, 99_000);
        assert_eq!(t.show(&s, 99_000).0, "2:00");
        t.press(&s, 100_000);
        assert_eq!(t.phase(&s, 219_999), Phase::Running);
        assert_eq!(t.phase(&s, 220_000), Phase::Done);
        assert_eq!(t.show(&s, 300_000), ("0:00".into(), Some(0)));
        t.press(&s, 300_000);
        assert_eq!(t, Timer::default());
    }

    #[test]
    fn stopwatch() {
        let s = json!({"mode": "stopwatch"});
        let mut t = Timer::default();
        t.press(&s, 0);
        t.adjust(&s, 1, 0);
        assert_eq!(t.show(&s, 3_723_900), ("1:02:03".into(), None));
        assert_eq!(t.phase(&s, i64::MAX), Phase::Running);
    }

    #[test]
    fn memory_survives() {
        let dir = std::env::temp_dir().join(format!("ogm-actions-state-{}", std::process::id()));
        let m = Memory::load(Some(dir.clone()));
        m.set("a", Some(json!({"count": 3})));
        m.set("b", Some(json!({"second": true})));
        m.save();
        let m = Memory::load(Some(dir.clone()));
        assert_eq!(count(m.get("a").as_ref(), &json!({"start": 9})), 3);
        assert_eq!(toggled(m.get("b").as_ref()), "second");
        m.retain(|id| id == "b");
        m.save();
        let m = Memory::load(Some(dir.clone()));
        assert_eq!(count(m.get("a").as_ref(), &json!({"start": 9})), 9);
        // Closing writes the last change; what comes later stays out of the file.
        m.set("c", Some(json!({"count": 1})));
        m.close();
        m.set("c", Some(json!({"count": 2})));
        m.save();
        let m = Memory::load(Some(dir.clone()));
        assert_eq!(count(m.get("c").as_ref(), &json!({})), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
