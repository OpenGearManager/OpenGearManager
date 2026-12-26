// SPDX-License-Identifier: MIT
//! Human-readable output.

use ogm_plugin_api::schema::{Group, Kind, Persist, Unit};
use ogm_plugin_api::{DeviceDescriptor, DeviceId, PluginSource, PluginTransport, Value, Values};
use ogm_protocol::rpc::RpcError;

pub fn rpc_error(e: &RpcError) -> String {
    let mut s = e.message.clone();
    if e.code == RpcError::VALIDATION
        && let Some(Value::Array(items)) = &e.data
    {
        s = "invalid values:".into();
        for i in items {
            let path = i.get("path").and_then(Value::as_str).unwrap_or("?");
            let reason = i.get("reason").and_then(Value::as_str).unwrap_or("?");
            s.push_str(&format!("\n  {path}: {reason}"));
        }
    }
    s
}

/// ` (driver, extension)`, ` (actions)`, ...; empty for a plain driver.
pub fn plugin_kinds(m: &ogm_plugin_api::PluginManifest) -> String {
    use ogm_plugin_api::PluginKind;
    if m.kinds == [PluginKind::Driver] || m.kinds.is_empty() {
        return String::new();
    }
    let names: Vec<String> = m
        .kinds
        .iter()
        .map(|k| match k {
            PluginKind::Driver => "driver".to_owned(),
            PluginKind::Extension => "extension".to_owned(),
            PluginKind::Actions => "actions".to_owned(),
            PluginKind::Other(o) => o.clone(),
        })
        .collect();
    format!(" ({})", names.join(", "))
}

/// `library /usr/lib/.../libogm_plugin_x.so`, `built in`, ...
pub fn plugin_source(s: &PluginSource) -> String {
    let transport = match s.transport {
        PluginTransport::Builtin => "built in",
        PluginTransport::Library => "library",
    };
    match &s.path {
        Some(p) => format!("{transport} {}", p.display()),
        None => transport.to_owned(),
    }
}

pub fn unit(u: &Unit) -> String {
    match u {
        Unit::Dpi => "DPI".into(),
        Unit::Hz => "Hz".into(),
        Unit::Percent => "%".into(),
        Unit::Celsius => "°C".into(),
        Unit::Mhz => "MHz".into(),
        Unit::Mib => "MiB".into(),
        Unit::Watt => "W".into(),
        Unit::Milliwatt => "mW".into(),
        Unit::Rpm => "RPM".into(),
        Unit::Db => "dB".into(),
        Unit::Ms => "ms".into(),
        Unit::Seconds => "s".into(),
        Unit::Millivolt => "mV".into(),
        Unit::Volt => "V".into(),
        Unit::Pixels => "px".into(),
        Unit::Custom(s) => s.clone(),
    }
}

fn unit_suffix(k: &Kind) -> String {
    match k {
        Kind::Int { unit: Some(u), .. } | Kind::Float { unit: Some(u), .. } => {
            format!(" {}", unit(u))
        }
        _ => String::new(),
    }
}

pub fn kind_summary(k: &Kind) -> String {
    match k {
        Kind::Bool => "bool".into(),
        Kind::Int {
            min,
            max,
            step,
            unit: u,
        } => {
            let mut s = format!("int {min}..={max}");
            if *step > 1 {
                s.push_str(&format!(" step {step}"));
            }
            if let Some(u) = u {
                s.push_str(&format!(" {}", unit(u)));
            }
            s
        }
        Kind::Float {
            min, max, unit: u, ..
        } => {
            let mut s = format!("float {min}..={max}");
            if let Some(u) = u {
                s.push_str(&format!(" {}", unit(u)));
            }
            s
        }
        Kind::Enum { options } => format!(
            "one of {}",
            options
                .iter()
                .map(|o| o.value.as_str())
                .collect::<Vec<_>>()
                .join(" | ")
        ),
        Kind::String { max_len, pattern } => {
            let mut s = "string".to_owned();
            if let Some(m) = max_len {
                s.push_str(&format!(" (max {m})"));
            }
            if let Some(p) = pattern {
                s.push_str(&format!(" /{p}/"));
            }
            s
        }
        Kind::Color { alpha } => if *alpha {
            "color #rrggbb[aa]"
        } else {
            "color #rrggbb"
        }
        .into(),
        Kind::Curve {
            x,
            y,
            min_points,
            max_points,
        } => format!(
            "curve of {min_points}..={max_points} [x, y] points, x: {} {}..={}, y: {} {}..={}",
            x.label, x.min, x.max, y.label, y.min, y.max
        ),
        Kind::List {
            item,
            min_len,
            max_len,
        } => {
            format!("list of {min_len}..={max_len} × ({})", kind_summary(item))
        }
        Kind::Struct { fields } => format!(
            "struct {{ {} }}",
            fields
                .iter()
                .map(|f| format!("{}: {}", f.key, kind_summary(&f.kind)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Kind::KeyBinding => r#"key binding {action = "...", args = ...}"#.into(),
        Kind::Image { width, height } => format!("image {width}x{height} (path or data URI)"),
        Kind::Layout { layout, item } => format!("per key of `{layout}`: {}", kind_summary(item)),
        Kind::WebComponent { component, .. } => format!("web page `{component}` (app only)"),
    }
}

fn value_text(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn walk_groups(
    groups: &[Group],
    prefix: &str,
    depth: usize,
    f: &mut dyn FnMut(&str, usize, &Group),
) {
    for g in groups {
        let path = if prefix.is_empty() {
            g.key.clone()
        } else {
            format!("{prefix}.{}", g.key)
        };
        f(&path, depth, g);
        walk_groups(&g.groups, &path, depth + 1, f);
    }
}

pub fn show(id: &DeviceId, d: &DeviceDescriptor, values: &Values, state: &Values) {
    out!("{id}");
    walk_groups(&d.groups, "", 0, &mut |path, depth, g| {
        let indent = "  ".repeat(depth);
        out!("\n{indent}{}", g.label);
        for s in &g.settings {
            let full = format!("{path}.{}", s.key);
            let value = values
                .get(&full)
                .map(value_text)
                .unwrap_or_else(|| "(unset)".into());
            let hidden = if d.is_visible(&full, values) {
                ""
            } else {
                "  (hidden)"
            };
            out!(
                "{indent}  {full:<32} = {value}{}   # {}{hidden}",
                unit_suffix(&s.kind),
                s.label
            );
        }
    });
    if !state.is_empty() {
        out!("\nState");
        self::state(d, state);
    }
}

pub fn state(d: &DeviceDescriptor, state: &Values) {
    for (k, v) in state {
        let (label, suffix) = d
            .state_field(k)
            .map(|f| (f.label.to_string(), unit_suffix(&f.kind)))
            .unwrap_or_default();
        out!("  {k:<32} = {}{suffix}   # {label}", value_text(v));
    }
}

pub fn schema(d: &DeviceDescriptor) {
    walk_groups(&d.groups, "", 0, &mut |path, depth, g| {
        let indent = "  ".repeat(depth);
        out!("{indent}[{path}] {}", g.label);
        for s in &g.settings {
            let mut flags = Vec::new();
            match s.persist {
                Persist::Device => flags.push("stored on device"),
                Persist::None => flags.push("not saved"),
                Persist::Host => {}
            }
            if s.requires_privilege {
                flags.push("needs admin");
            }
            let flags = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            };
            out!("{indent}  {:<24} {}{flags}", s.key, kind_summary(&s.kind));
            let mut info = vec![s.label.to_string()];
            if let Some(desc) = &s.description {
                info.push(desc.to_string());
            }
            if let Some(def) = &s.default {
                info.push(format!("default {}", value_text(def)));
            }
            out!("{indent}  {:<24} {}", "", info.join(" · "));
        }
    });
    if !d.state.is_empty() {
        out!("state");
        for f in &d.state {
            out!("  {:<24} {}", f.key, kind_summary(&f.kind));
        }
    }
    if !d.actions.is_empty() {
        out!("actions");
        for a in &d.actions {
            let args = a
                .args
                .as_ref()
                .map(kind_summary)
                .unwrap_or_else(|| "no args".into());
            out!("  {:<24} {} ({args})", a.key, a.label);
        }
    }
    if !d.events.is_empty() {
        out!("events");
        for e in &d.events {
            out!("  {:<24} {}", e.key, e.label);
        }
    }
}
