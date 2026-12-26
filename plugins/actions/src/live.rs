// SPDX-License-Identifier: MIT
//! Values that change by themselves: device readings (`device_value`) and the computer's
//! load (`system_monitor`), and how they are written.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use ogm_plugin_api::{DeviceId, Value};
use ogm_plugin_sdk::extension::Api;
use ogm_plugin_sdk::schema::{EnumOption, Field, Kind, Unit};
use sysinfo::{Networks, System};

/// A read-only value of a connected device.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reading {
    pub device: DeviceId,
    pub device_name: String,
    pub field: Field,
}

impl Reading {
    /// The value of the setting `reading`: `<device id> <key>`.
    pub fn id(&self) -> String {
        format!("{} {}", self.device, self.field.key)
    }

    pub fn option(&self) -> EnumOption {
        let label = format!("{}: {}", self.device_name, self.field.label);
        EnumOption::new(self.id(), label)
    }
}

/// The device and key of a setting `reading`.
pub(crate) fn split(reading: &str) -> Option<(DeviceId, &str)> {
    let (device, key) = reading.trim().rsplit_once(' ')?;
    Some((DeviceId::from_raw(device.trim()), key))
}

/// Every reading of the devices that are open now.
pub(crate) async fn readings(api: &dyn Api) -> Vec<Reading> {
    let mut all = Vec::new();
    for d in api.devices().await.unwrap_or_default() {
        if !d.open {
            continue;
        }
        let Ok(descriptor) = api.describe(&d.info.id).await else {
            continue;
        };
        for field in descriptor.state {
            if matches!(
                field.kind,
                Kind::Bool
                    | Kind::Int { .. }
                    | Kind::Float { .. }
                    | Kind::Enum { .. }
                    | Kind::String { .. }
            ) {
                all.push(Reading {
                    device: d.info.id.clone(),
                    device_name: d.info.name.to_string(),
                    field,
                });
            }
        }
    }
    all
}

/// A value as text, as the app writes it; and as a bar if it is a percentage.
pub(crate) fn format(kind: Option<&Kind>, value: &Value) -> (String, Option<u8>) {
    let unit = match kind {
        Some(Kind::Int { unit, .. } | Kind::Float { unit, .. }) => unit.as_ref(),
        Some(Kind::Enum { options }) => {
            let label = options
                .iter()
                .find(|o| value == o.value.as_str())
                .map(|o| o.label.to_string());
            if let Some(label) = label {
                return (label, None);
            }
            None
        }
        _ => None,
    };
    let number = match value {
        Value::Null => return ("–".into(), None),
        Value::Bool(b) => return (if *b { "On" } else { "Off" }.into(), None),
        Value::String(s) => return (s.clone(), None),
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        other => return (other.to_string(), None),
    };
    let short = |n: f64| {
        let s = format!("{n:.1}");
        s.strip_suffix(".0").map_or(s.clone(), str::to_owned)
    };
    let name = match unit {
        None => return (short(number), None),
        Some(Unit::Percent) => {
            // In range after the clamp.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let bar = number.clamp(0.0, 100.0) as u8;
            return (format!("{}%", short(number)), Some(bar));
        }
        Some(Unit::Mib) if number >= 1024.0 => {
            return (format!("{:.1} GiB", number / 1024.0), None);
        }
        Some(Unit::Seconds) if number >= 3600.0 => {
            let minutes = (number / 60.0).floor();
            let hours = (minutes / 60.0).floor();
            return (format!("{hours} h {} min", minutes - hours * 60.0), None);
        }
        Some(Unit::Celsius) => return (format!("{}°C", short(number)), None),
        Some(Unit::Dpi) => "DPI",
        Some(Unit::Hz) => "Hz",
        Some(Unit::Mhz) => "MHz",
        Some(Unit::Mib) => "MiB",
        Some(Unit::Watt) => "W",
        Some(Unit::Milliwatt) => "mW",
        Some(Unit::Rpm) => "RPM",
        Some(Unit::Db) => "dB",
        Some(Unit::Ms) => "ms",
        Some(Unit::Seconds) => "s",
        Some(Unit::Millivolt) => "mV",
        Some(Unit::Volt) => "V",
        Some(Unit::Pixels) => "px",
        Some(Unit::Custom(s)) => s.as_str(),
    };
    (format!("{} {name}", short(number)), None)
}

/// Points kept per graph.
const POINTS: usize = 30;

/// The last samples of each value `system_monitor` can show.
pub(crate) type Load = HashMap<&'static str, VecDeque<f64>>;

/// Reads the computer's load.
pub(crate) struct Sampler {
    system: System,
    networks: Networks,
    last: Instant,
}

impl Sampler {
    /// Processor use is measured between two looks: the first [`Sampler::sample`] should
    /// come a moment later.
    pub fn new() -> Sampler {
        let mut system = System::new();
        system.refresh_cpu_usage();
        Sampler {
            system,
            networks: Networks::new_with_refreshed_list(),
            last: Instant::now(),
        }
    }

    pub fn sample(&mut self, load: &mut Load) {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.networks.refresh(true);
        let seconds = self.last.elapsed().as_secs_f64().max(0.001);
        self.last = Instant::now();
        #[allow(clippy::cast_precision_loss)]
        let bytes = |n: u64| n as f64;
        let total = bytes(self.system.total_memory()).max(1.0);
        let (down, up) = traffic(&self.networks);
        for (key, value) in [
            ("cpu", f64::from(self.system.global_cpu_usage())),
            ("memory", bytes(self.system.used_memory()) * 100.0 / total),
            ("download", bytes(down) / seconds),
            ("upload", bytes(up) / seconds),
        ] {
            let history = load.entry(key).or_default();
            if history.len() >= POINTS {
                history.pop_front();
            }
            history.push_back(value);
        }
    }
}

/// Bytes received and sent since the last refresh. Virtual interfaces (bridges, VPNs,
/// containers) repeat the traffic of real ones: only real ones are added up.
#[cfg(target_os = "linux")]
fn traffic(networks: &Networks) -> (u64, u64) {
    networks
        .iter()
        .filter(|(name, _)| {
            std::path::Path::new("/sys/class/net")
                .join(name)
                .join("device")
                .exists()
        })
        .fold((0, 0), |(d, u), (_, n)| {
            (d + n.received(), u + n.transmitted())
        })
}

/// Which interfaces are real is not known: the busiest one.
#[cfg(not(target_os = "linux"))]
fn traffic(networks: &Networks) -> (u64, u64) {
    networks.iter().fold((0, 0), |(d, u), (_, n)| {
        (d.max(n.received()), u.max(n.transmitted()))
    })
}

/// The name, the text and the graph (percent of its height) of `show`.
pub(crate) fn load_text(show: &str, load: &Load) -> (&'static str, String, Vec<u8>) {
    let (name, percent) = match show {
        "memory" => ("Memory", true),
        "download" => ("Download", false),
        "upload" => ("Upload", false),
        _ => ("CPU", true),
    };
    let history = load.get(show);
    let points = || history.into_iter().flatten().copied();
    let text = match points().last() {
        None => "–".into(),
        Some(v) if percent => format!("{v:.0}%"),
        Some(v) if v >= 1e6 => format!("{:.1} MB/s", v / 1e6),
        Some(v) => format!("{:.0} kB/s", v / 1e3),
    };
    // Network graphs are as high as their peak; next to no traffic stays low.
    let top = if percent {
        100.0
    } else {
        points().fold(100_000.0, f64::max)
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let mut graph: Vec<u8> = points()
        .map(|v| (v * 100.0 / top).clamp(0.0, 100.0) as u8)
        .collect();
    // It grows from the right.
    if !graph.is_empty() {
        while graph.len() < POINTS {
            graph.insert(0, 0);
        }
    }
    (name, text, graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_as_text() {
        let int = |unit| Kind::Int {
            min: 0,
            max: 100_000,
            step: 1,
            unit: Some(unit),
        };
        let show = |unit, v: Value| format(Some(&int(unit)), &v);
        assert_eq!(show(Unit::Percent, json!(80)), ("80%".into(), Some(80)));
        assert_eq!(show(Unit::Celsius, json!(41.26)).0, "41.3°C");
        assert_eq!(show(Unit::Mib, json!(2048)).0, "2.0 GiB");
        assert_eq!(show(Unit::Seconds, json!(3720)).0, "1 h 2 min");
        assert_eq!(show(Unit::Rpm, json!(1200)).0, "1200 RPM");
        assert_eq!(format(None, &json!(true)).0, "On");
        assert_eq!(format(None, &Value::Null).0, "–");
        let options = Kind::options([("a", "Charging")]);
        assert_eq!(format(Some(&options), &json!("a")).0, "Charging");
        assert_eq!(
            split("logitech:g502:1 battery.level"),
            Some((DeviceId::from_raw("logitech:g502:1"), "battery.level"))
        );
        assert_eq!(split(""), None);
    }

    #[test]
    fn load_of_this_computer() {
        let mut load = Load::new();
        assert_eq!(load_text("cpu", &load), ("CPU", "–".into(), vec![]));
        let mut s = Sampler::new();
        for _ in 0..POINTS + 2 {
            s.sample(&mut load);
        }
        assert!(load.values().all(|h| h.len() == POINTS));
        let memory = load["memory"][0];
        assert!(memory > 0.0 && memory < 100.0, "{memory}");
        load.insert("download", [500_000.0, 2_500_000.0].into());
        let (name, text, graph) = load_text("download", &load);
        assert_eq!((name, text.as_str()), ("Download", "2.5 MB/s"));
        assert_eq!(graph[POINTS - 3..], [0, 20, 100]);
    }
}
