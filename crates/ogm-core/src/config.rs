// SPDX-License-Identifier: MIT
//! Config files.
//!
//! ```text
//! <config dir>/
//!   ogm.toml                  main config (plugins, which devices OGM manages)
//!   actions.toml              actions: instances, links, pages (docs/ACTIONS.md)
//!   devices/<device>.toml     settings per device, nested tables per group
//!   plugins/<plugin>/         files a plugin keeps for the user (`PluginInit::config_dir`)
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ogm_plugin_api::schema::Persist;
use ogm_plugin_api::{DeviceDescriptor, DeviceId, Value, Values};
use ogm_protocol::actions::ActionsDocument;
use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table};

/// `ogm.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MainConfig {
    pub plugins: PluginsConfig,
    pub daemon: DaemonConfig,
    pub updates: UpdatesConfig,
    /// `None`: no `[devices]` table yet (config from before device management).
    pub devices: Option<DevicesConfig>,
}

/// `[devices]`: which discovered devices OGM controls. Ids as `ogm devices` prints them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DevicesConfig {
    /// Devices OGM opens and configures. Others are listed but left alone.
    pub managed: Vec<String>,
    /// Managed devices released for now; their settings are kept.
    pub paused: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonConfig {
    /// Seconds between device rescans (hotplug); 0 disables.
    pub rescan_interval_s: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            rescan_interval_s: 3,
        }
    }
}

/// `[updates]`: looking for new versions of plugins and of OGM. Nothing is ever installed
/// without being asked to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Look when the app opens, at most once a day. `false`: only when the user asks.
    pub check: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self { check: true }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PluginsConfig {
    /// Plugin ids not to load. Checked before a plugin library is started.
    pub disabled: Vec<String>,
    /// Number of virtual dummy devices. For development; same as
    /// `[plugins.config.dummy] devices = N`.
    pub dummy_devices: usize,
    /// More folders with plugin libraries, searched after the standard ones (a later folder
    /// wins for the same plugin id). Ignored by a daemon running as root or as the Windows
    /// service.
    pub dirs: Vec<PathBuf>,
    /// Repositories the user added to install plugins from, besides OpenGearManager's list
    /// (`ogm plugin sources`).
    pub sources: Vec<String>,
    /// No longer used (`[[plugins.external]]` executables): a plugin executable comes with a
    /// proxy library now. Accepted so older files still load; see [`Self::obsolete_keys`].
    #[serde(skip_serializing)]
    pub external: Option<Value>,
    /// No longer used (plugin sockets): as `external`. The NVIDIA plugin finds its root
    /// helper's socket by itself.
    #[serde(skip_serializing)]
    pub connect: Option<Value>,
    /// Per-plugin settings, `[plugins.config.<id>]`, handed to the plugin when it starts.
    pub config: BTreeMap<String, Value>,
}

impl PluginsConfig {
    /// The `[plugins.config.<id>]` table, with `dummy_devices` mapped into the dummy
    /// plugin's (an explicit `devices` there wins).
    pub fn plugin_config(&self, id: &str) -> Option<Value> {
        let mut config = self.config.get(id).cloned();
        if id == "dummy" && self.dummy_devices > 0 {
            let table = config.get_or_insert_with(|| Value::Object(Default::default()));
            if let Some(t) = table.as_object_mut() {
                t.entry("devices").or_insert(self.dummy_devices.into());
            }
        }
        config
    }

    /// Warnings about keys that are read but no longer used.
    pub fn obsolete_keys(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.external.is_some() {
            warnings.push(
                "`[[plugins.external]]` is no longer used: OGM only loads plugin libraries. \
                 Install the plugin's proxy library (which starts its executable) in a plugin \
                 folder and remove the entry"
                    .to_string(),
            );
        }
        if self.connect.is_some() {
            warnings.push(
                "`plugins.connect` is no longer used: OGM only loads plugin libraries, and the \
                 NVIDIA plugin connects to its helper by itself. A plugin served on a socket \
                 needs a proxy library in a plugin folder; remove the entry"
                    .to_string(),
            );
        }
        warnings
    }
}

impl MainConfig {
    /// Load `path`; a missing file gives the defaults.
    pub fn load(path: &Path) -> io::Result<MainConfig> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", path.display()),
                )
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(MainConfig::default()),
            Err(e) => Err(e),
        }
    }
}

/// One change at a time: each reads the file, changes a part and writes all of it.
static MAIN_CONFIG: Mutex<()> = Mutex::new(());

/// Change the main config, keeping everything else (and comments) as it is.
fn edit_main_config(
    path: &Path,
    edit: impl FnOnce(&mut DocumentMut) -> io::Result<()>,
) -> io::Result<()> {
    let _one = MAIN_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut doc: DocumentMut = text.parse().map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {e}", path.display()),
        )
    })?;
    edit(&mut doc)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(path, doc.to_string().as_bytes())
}

/// The table `name` of the main config, made if it is not there.
fn main_table<'a>(
    doc: &'a mut DocumentMut,
    name: &str,
    comment: &str,
) -> io::Result<&'a mut dyn toml_edit::TableLike> {
    if !doc.contains_key(name) {
        let mut t = Table::new();
        t.decor_mut().set_prefix(comment);
        doc.insert(name, Item::Table(t));
    }
    doc[name].as_table_like_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("`{name}` must be a table"),
        )
    })
}

fn string_list(texts: &[String]) -> Item {
    let mut a: Array = texts.iter().map(String::as_str).collect();
    for v in a.iter_mut() {
        v.decor_mut().set_prefix("\n    ");
    }
    a.set_trailing("\n");
    a.set_trailing_comma(!texts.is_empty());
    Item::Value(a.into())
}

/// Write the `[devices]` lists into the main config.
pub fn save_devices_config(path: &Path, devices: &DevicesConfig) -> io::Result<()> {
    const COMMENT: &str = "\n# Devices OGM controls (ogm manage / pause / resume / unmanage, or the app).\n\
                           # Devices not listed are shown but left alone.\n";
    edit_main_config(path, |doc| {
        let t = main_table(doc, "devices", COMMENT)?;
        t.insert("managed", string_list(&devices.managed));
        t.insert("paused", string_list(&devices.paused));
        Ok(())
    })
}

/// Write `plugins.sources` into the main config.
pub fn save_plugin_sources(path: &Path, sources: &[String]) -> io::Result<()> {
    edit_main_config(path, |doc| {
        main_table(doc, "plugins", "\n")?.insert("sources", string_list(sources));
        Ok(())
    })
}

/// Write `updates.check` into the main config.
pub fn save_update_check(path: &Path, check: bool) -> io::Result<()> {
    edit_main_config(path, |doc| {
        main_table(doc, "updates", "\n")?.insert("check", toml_edit::value(check));
        Ok(())
    })
}

/// `actions.toml` in the config directory.
pub fn actions_path(config_dir: &Path) -> PathBuf {
    config_dir.join("actions.toml")
}

/// Read the actions document; `Ok(None)` when the file does not exist.
pub fn load_actions(path: &Path) -> io::Result<Option<ActionsDocument>> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map(Some).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {e}", path.display()),
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Write the actions document (the whole file; comments are not kept).
pub fn save_actions(path: &Path, doc: &ActionsDocument) -> io::Result<()> {
    let invalid = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
    // TOML has no null: drop them (a missing value reads back as null).
    let mut value = serde_json::to_value(doc).map_err(|e| invalid(e.to_string()))?;
    strip_nulls(&mut value);
    let body = toml::to_string_pretty(&value).map_err(|e| invalid(e.to_string()))?;
    let text = format!(
        "# Actions: instances, the links of their ports to device controls, and pages.\n\
         # Edited by the app and `ogm actions`; read again when it changes.\n\n{body}"
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(path, text.as_bytes())
}

/// `doc` as `actions.toml` stores it: without `null`s in settings (TOML has none).
pub fn stored_actions(doc: &ActionsDocument) -> ActionsDocument {
    let Ok(mut value) = serde_json::to_value(doc) else {
        return doc.clone();
    };
    strip_nulls(&mut value);
    serde_json::from_value(value).unwrap_or_else(|_| doc.clone())
}

fn strip_nulls(v: &mut Value) {
    match v {
        Value::Object(o) => {
            o.retain(|_, x| !x.is_null());
            o.values_mut().for_each(strip_nulls);
        }
        Value::Array(a) => {
            a.retain(|x| !x.is_null());
            a.iter_mut().for_each(strip_nulls);
        }
        _ => {}
    }
}

/// Top-level tables of device files that held actions before `actions.toml`. Ignored (with
/// one warning per device) unless the device has a group of that name.
const LEGACY_GROUPS: [&str; 2] = ["pages", "bindings"];

/// Reads and writes per-device config files.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    devices_dir: PathBuf,
    /// Devices warned about [`LEGACY_GROUPS`] already.
    legacy_warned: Arc<Mutex<BTreeSet<DeviceId>>>,
}

impl ConfigStore {
    pub fn new(devices_dir: impl Into<PathBuf>) -> Self {
        Self {
            devices_dir: devices_dir.into(),
            legacy_warned: Arc::default(),
        }
    }

    pub fn devices_dir(&self) -> &Path {
        &self.devices_dir
    }

    /// File name for a device: id with every character outside `[A-Za-z0-9._-]` replaced
    /// by `_` (`:` is not allowed in Windows file names).
    pub fn device_path(&self, id: &DeviceId) -> PathBuf {
        let name: String = id
            .as_str()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.devices_dir.join(format!("{name}.toml"))
    }

    /// Load a device's stored values. Invalid entries are skipped and reported as warnings.
    pub fn load_device(
        &self,
        id: &DeviceId,
        descriptor: &DeviceDescriptor,
    ) -> (Values, Vec<String>) {
        let path = self.device_path(id);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Values::new(), vec![]),
            Err(e) => return (Values::new(), vec![format!("{}: {e}", path.display())]),
        };
        let mut tree: Value = match toml::from_str(&text) {
            Ok(v) => v,
            Err(e) => return (Values::new(), vec![format!("{}: {e}", path.display())]),
        };
        let mut warnings = Vec::new();
        if let Some(table) = tree.as_object_mut() {
            let legacy: Vec<&str> = LEGACY_GROUPS
                .into_iter()
                .filter(|g| {
                    !descriptor.groups.iter().any(|x| x.key == *g) && table.remove(*g).is_some()
                })
                .collect();
            let first = !legacy.is_empty()
                && self
                    .legacy_warned
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.clone());
            if first {
                warnings.push(format!(
                    "{}: `{}` no longer used (actions are in actions.toml now); ignored",
                    path.display(),
                    legacy.join("`, `")
                ));
            }
        }
        let (values, errors) = descriptor.flatten_config_lenient(&tree);
        warnings.extend(
            errors
                .into_iter()
                .map(|e| format!("{}: {e}", path.display())),
        );
        (values, warnings)
    }

    /// Write `changes` into the device file, keeping comments and unrelated keys.
    /// Settings with `persist = none` are skipped.
    pub fn save_device(
        &self,
        id: &DeviceId,
        descriptor: &DeviceDescriptor,
        changes: &Values,
    ) -> io::Result<()> {
        let path = self.device_path(id);
        let mut doc = match std::fs::read_to_string(&path) {
            Ok(text) => text.parse::<DocumentMut>().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", path.display()),
                )
            })?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut doc = DocumentMut::new();
                doc.decor_mut().set_prefix(format!(
                    "# Settings for device {id}\n# Run `ogm schema {id}` to see all keys.\n\n"
                ));
                doc
            }
            Err(e) => return Err(e),
        };
        let mut changed = false;
        for (key, value) in changes {
            if descriptor
                .setting(key)
                .is_none_or(|s| s.persist == Persist::None)
            {
                continue;
            }
            set_path(&mut doc, key, value);
            changed = true;
        }
        if !changed {
            return Ok(());
        }
        std::fs::create_dir_all(&self.devices_dir)?;
        write_atomic(&path, doc.to_string().as_bytes())
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn set_path(doc: &mut DocumentMut, key: &str, value: &Value) {
    let mut segments: Vec<&str> = key.split('.').collect();
    let Some(last) = segments.pop() else { return };
    let mut table: &mut Table = doc.as_table_mut();
    for seg in segments {
        let entry = table.entry(seg).or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        });
        if !entry.is_table() {
            *entry = Item::Table(Table::new());
        }
        table = entry.as_table_mut().expect("just ensured table");
    }
    let item = match value {
        // Objects (struct/layout values) become their own table for readability.
        Value::Object(obj) => {
            let mut t = Table::new();
            for (k, v) in obj {
                if let Some(v) = to_toml(v) {
                    t.insert(k, Item::Value(v));
                }
            }
            Item::Table(t)
        }
        other => match to_toml(other) {
            Some(v) => Item::Value(v),
            None => {
                table.remove(last);
                return;
            }
        },
    };
    table.insert(last, item);
}

/// JSON → TOML value. `null` has no TOML form and yields `None` (dropped).
fn to_toml(v: &Value) -> Option<toml_edit::Value> {
    Some(match v {
        Value::Null => return None,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.into(),
            (None, Some(f)) => f.into(),
            _ => return None,
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(a) => {
            let mut arr = Array::new();
            for x in a {
                arr.push(to_toml(x)?);
            }
            arr.into()
        }
        Value::Object(o) => {
            let mut t = InlineTable::new();
            for (k, x) in o {
                if let Some(x) = to_toml(x) {
                    t.insert(k, x);
                }
            }
            t.into()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (ConfigStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "ogm-config-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        (ConfigStore::new(dir.join("devices")), dir)
    }

    #[test]
    fn device_path_is_portable() {
        let (s, _) = store();
        let p = s.device_path(&DeviceId::new("dummy", "virtual", "A/B 1"));
        assert_eq!(p.file_name().unwrap(), "dummy_virtual_A_B_1.toml");
    }

    #[test]
    fn save_load_roundtrip_keeps_comments() {
        let (store, dir) = store();
        let d = ogm_plugin_dummy::descriptor();
        let id = DeviceId::new("dummy", "virtual", "X");

        let mut v = Values::new();
        v.insert("pointer.dpi".into(), json!(800));
        v.insert("pointer.sensitivity".into(), json!(1.5));
        v.insert("lighting.color".into(), json!("#00ff00"));
        v.insert(
            "controls.bindings".into(),
            json!({"k1": {"action": "none"}, "k2": {"action": "run", "args": {"cmd": "ls"}}}),
        );
        v.insert("cooling.fan_curve".into(), json!([[30, 20], [90, 100]]));
        v.insert("advanced.debug.log_level".into(), json!("debug")); // persist = none
        store.save_device(&id, &d, &v).unwrap();

        // User edits the file by hand, adding a comment.
        let path = store.device_path(&id);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("log_level"), "{text}");
        let text = text.replace("[pointer]", "# my mouse\n[pointer]");
        std::fs::write(&path, text).unwrap();

        let mut more = Values::new();
        more.insert("pointer.dpi".into(), json!(1200));
        store.save_device(&id, &d, &more).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# my mouse"), "{text}");
        assert!(text.starts_with("# Settings for device"), "{text}");

        let (loaded, warnings) = store.load_device(&id, &d);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut expected = v.clone();
        expected.remove("advanced.debug.log_level");
        expected.insert("pointer.dpi".into(), json!(1200));
        assert_eq!(loaded, expected);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn load_is_lenient() {
        let (store, dir) = store();
        let d = ogm_plugin_dummy::descriptor();
        let id = DeviceId::new("dummy", "virtual", "Y");
        std::fs::create_dir_all(store.devices_dir()).unwrap();
        std::fs::write(
            store.device_path(&id),
            "[pointer]\ndpi = 801\nsensitivity = 0.5\ntypo = 1\n[nope]\nx = 1\n",
        )
        .unwrap();
        let (values, warnings) = store.load_device(&id, &d);
        assert_eq!(values.len(), 1);
        assert_eq!(values["pointer.sensitivity"], json!(0.5));
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn main_config() {
        let cfg: MainConfig = toml::from_str(
            "[plugins]\ndisabled = [\"x\"]\ndummy_devices = 2\nconnect = [\"/run/p.sock\"]\n\
             [[plugins.external]]\npath = \"/bin/p\"\n",
        )
        .unwrap();
        assert_eq!(cfg.plugins.dummy_devices, 2);
        // Keys of removed features still load, with warnings.
        assert_eq!(cfg.plugins.obsolete_keys().len(), 2);
        assert!(PluginsConfig::default().obsolete_keys().is_empty());
        assert!(toml::from_str::<MainConfig>("[plugins]\ntypo = 1\n").is_err());
        assert_eq!(
            MainConfig::load(Path::new("/nonexistent/ogm.toml")).unwrap(),
            MainConfig::default()
        );
    }

    #[test]
    fn main_config_is_changed_in_place() {
        let (_, dir) = store();
        let path = dir.join("ogm.toml");
        // From nothing.
        save_update_check(&path, false).unwrap();
        assert!(!MainConfig::load(&path).unwrap().updates.check);

        std::fs::write(&path, "# mine\n[plugins] # here\ndisabled = [\"x\"]\n").unwrap();
        let sources = ["https://github.com/a/b".to_owned()];
        save_plugin_sources(&path, &sources).unwrap();
        save_update_check(&path, false).unwrap();
        let devices = DevicesConfig {
            managed: vec!["x:1".into()],
            ..Default::default()
        };
        save_devices_config(&path, &devices).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\n[plugins] # here\n"), "{text}");
        let config = MainConfig::load(&path).unwrap();
        assert_eq!(config.plugins.sources, sources);
        assert_eq!(config.plugins.disabled, ["x"]);
        assert!(!config.updates.check);
        assert_eq!(config.devices.unwrap().managed, ["x:1"]);
        save_plugin_sources(&path, &[]).unwrap();
        assert!(MainConfig::load(&path).unwrap().plugins.sources.is_empty());

        // Not one that is broken, nor one that says something else there.
        for broken in ["[plugins\n", "plugins = 1\n"] {
            std::fs::write(&path, broken).unwrap();
            save_plugin_sources(&path, &sources).unwrap_err();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plugin_config_tables() {
        let cfg: MainConfig = toml::from_str(
            "[plugins]\ndirs = [\"/opt/ogm\"]\n[plugins.config.x]\nlevel = 3\nname = \"a\"\n",
        )
        .unwrap();
        assert_eq!(cfg.plugins.dirs, vec![PathBuf::from("/opt/ogm")]);
        assert_eq!(
            cfg.plugins.plugin_config("x"),
            Some(json!({"level": 3, "name": "a"}))
        );
        assert_eq!(cfg.plugins.plugin_config("y"), None);
        assert_eq!(cfg.plugins.plugin_config("dummy"), None);

        // `dummy_devices` is the dummy plugin's `devices`, unless that is set.
        let mut p = PluginsConfig {
            dummy_devices: 2,
            ..Default::default()
        };
        assert_eq!(p.plugin_config("dummy"), Some(json!({"devices": 2})));
        p.config.insert("dummy".into(), json!({"devices": 5}));
        assert_eq!(p.plugin_config("dummy"), Some(json!({"devices": 5})));
    }
}
