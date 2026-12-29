// SPDX-License-Identifier: MIT
//! What is left for the user: things that need an administrator, which OGM never does itself.

use std::path::{Path, PathBuf};

use ogm_plugin_api::UsbId;
use ogm_store_api::Todo;

use crate::release::SystemFile;

/// Where rules for access to devices are: of the package, and by hand.
pub fn rule_files() -> Vec<PathBuf> {
    if !cfg!(target_os = "linux") || ogm_platform::privilege::is_root() {
        return Vec::new();
    }
    vec![
        "/usr/lib/udev/rules.d/70-ogm.rules".into(),
        ogm_platform::udev::RULES_PATH.into(),
    ]
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

/// `folder` has the files, downloaded and checked. `ours`: from OpenGearManager; only then
/// does OGM tell anybody to install something as root.
pub fn system_files(files: &[SystemFile], folder: &Path, ours: bool) -> Option<Todo> {
    let there = |f: &&SystemFile| {
        let copy = folder.join(f.path.rsplit('/').next().unwrap_or_default());
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
        let installed = size(Path::new(&f.path));
        installed.is_some() && (installed == size(&copy) || size(&copy).is_none())
    };
    let missing: Vec<_> = files.iter().filter(|f| !there(f)).collect();
    if missing.is_empty() {
        return None;
    }
    let names: Vec<_> = (missing.iter())
        .map(|f| match f.description.as_str() {
            "" => f.path.clone(),
            what => format!("{} ({})", f.path, what),
        })
        .collect();
    let names = names.join(", ");
    if !ours {
        return Some(Todo {
            text: format!(
                "This plugin comes with files that only an administrator can install, and that \
                 may run as root: {names}. It runs without them, perhaps with less. What its \
                 author writes about them is in its repository; the files are in {}.",
                folder.display()
            ),
            commands: Vec::new(),
        });
    }
    let mut commands: Vec<_> = (missing.iter())
        .map(|f| {
            let name = f.path.rsplit('/').next().unwrap_or_default();
            let mode = if f.executable { "755" } else { "644" };
            let copy = quoted(&folder.join(name));
            format!("sudo install -Dm{mode} {copy} {}", f.path)
        })
        .collect();
    let units: Vec<_> = (files.iter())
        .filter_map(|f| f.path.strip_prefix("/usr/lib/systemd/system/"))
        .collect();
    if !units.is_empty() {
        commands.push("sudo systemctl daemon-reload".into());
        // A socket starts its service.
        let sockets: Vec<_> = units.iter().filter(|u| u.ends_with(".socket")).collect();
        let start = if sockets.is_empty() {
            units.iter().collect()
        } else {
            sockets
        };
        // Restart and not `enable --now`: a unit that was already there (of an older version, or of
        // a package that had it) stays as it was otherwise, and a socket whose file went away and
        // came back does not listen any more.
        for unit in start {
            commands.push(format!("sudo systemctl enable {unit}"));
            // A socket cannot start again while its service runs.
            if let Some(stem) = unit.strip_suffix(".socket") {
                let service = format!("{stem}.service");
                if units.contains(&service.as_str()) {
                    commands.push(format!("sudo systemctl stop {service}"));
                }
            }
            commands.push(format!("sudo systemctl restart {unit}"));
        }
    }
    commands.push("systemctl --user restart ogm".into());
    Some(Todo {
        text: format!(
            "Only an administrator can install some files of this plugin: {names}. The plugin \
             runs without them, but with less."
        ),
        commands,
    })
}

/// After removing a plugin.
pub fn left_behind(files: &[SystemFile]) -> Option<Todo> {
    let there: Vec<_> = (files.iter())
        .filter(|f| Path::new(&f.path).exists())
        .map(|f| f.path.as_str())
        .collect();
    (!there.is_empty()).then(|| Todo {
        text: format!(
            "These files of the plugin are still there, as only an administrator can remove \
             them: {}. If no package has them, stop their services and delete them.",
            there.join(", ")
        ),
        commands: Vec::new(),
    })
}

/// On Linux, users may only use devices that a udev rule gives them.
pub fn device_access(ids: &[UsbId], rules: &[PathBuf]) -> Option<Todo> {
    if rules.is_empty() || ids.is_empty() {
        return None;
    }
    let read = rules
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok());
    let text = read.collect::<Vec<_>>().join("\n");
    let covered = |id: &UsbId| {
        let vendor = format!("ATTRS{{idVendor}}==\"{:04x}\"", id.vendor_id);
        let product = id
            .product_id
            .map(|p| format!("ATTRS{{idProduct}}==\"{p:04x}\""));
        text.lines()
            .filter(|line| !line.trim_start().starts_with('#') && line.contains(&vendor))
            .any(|line| {
                !line.contains("idProduct") || product.as_ref().is_some_and(|p| line.contains(p))
            })
    };
    (!ids.iter().all(covered)).then(|| Todo {
        text: "This system does not let you use all devices of this plugin yet. Rules for them \
               are missing, which only an administrator can install."
            .into(),
        commands: vec![
            format!(
                "ogm udev-rules | sudo tee {}",
                ogm_platform::udev::RULES_PATH
            ),
            "sudo udevadm control --reload && sudo udevadm trigger".into(),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, executable: bool) -> SystemFile {
        SystemFile {
            path: path.into(),
            executable,
            description: "What for".into(),
        }
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "the helper and its units are for Linux"
    )]
    fn commands_for_a_helper() {
        let files = [
            file("/usr/lib/opengearmanager/ogm-none-helper", true),
            file("/usr/lib/systemd/system/ogm-none.service", false),
            file("/usr/lib/systemd/system/ogm-none.socket", false),
        ];
        let todo = system_files(&files, Path::new("/home/it's me/x"), true).unwrap();
        assert_eq!(
            todo.commands,
            [
                r"sudo install -Dm755 '/home/it'\''s me/x/ogm-none-helper' /usr/lib/opengearmanager/ogm-none-helper",
                r"sudo install -Dm644 '/home/it'\''s me/x/ogm-none.service' /usr/lib/systemd/system/ogm-none.service",
                r"sudo install -Dm644 '/home/it'\''s me/x/ogm-none.socket' /usr/lib/systemd/system/ogm-none.socket",
                "sudo systemctl daemon-reload",
                "sudo systemctl enable ogm-none.socket",
                "sudo systemctl stop ogm-none.service",
                "sudo systemctl restart ogm-none.socket",
                "systemctl --user restart ogm",
            ]
        );
        let other = system_files(&files, Path::new("/x"), false).unwrap();
        assert!(other.commands.is_empty() && other.text.contains("root"));
        assert_eq!(system_files(&[], Path::new("/x"), true), None);
        assert_eq!(left_behind(&files), None);
    }

    #[test]
    fn device_rules() {
        let file = std::env::temp_dir().join(format!("ogm-rules-{}", std::process::id()));
        let known = crate::known_manifests(None);
        std::fs::write(&file, ogm_platform::udev::rules(&known)).unwrap();
        let rules = [file.clone(), "/no/such/file".into()];
        for m in &known {
            assert_eq!(device_access(&m.usb_ids, &rules), None, "{}", m.id);
        }
        let other = [UsbId::new(0x1234, 1)];
        assert!(device_access(&other, &rules).is_some());
        // A vendor of which only some products are known.
        assert!(device_access(&[UsbId::vendor(0x1038)], &rules).is_some());
        assert!(device_access(&[UsbId::new(0x1038, 0xffff)], &rules).is_some());
        assert_eq!(device_access(&other, &[]), None, "no udev here");
        std::fs::remove_file(&file).unwrap();
    }
}
