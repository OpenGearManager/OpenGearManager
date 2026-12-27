// SPDX-License-Identifier: MIT
//! What a repository says about its newest release (`ogm-plugin.json`, docs/RELEASES.md of
//! ogm-sdk), checked. It was written by whoever owns the repository, so nothing in it is
//! believed: names become file names and parts of addresses only if they are nothing else.

use std::collections::BTreeSet;
use std::env::consts::{ARCH, DLL_EXTENSION, DLL_PREFIX, DLL_SUFFIX, OS};

use ogm_plugin_api::{API_VERSION, UsbId};
use ogm_plugin_release::{FORMAT, File, Release};
use serde::{Deserialize, Serialize};

use crate::clean;

pub const MAX_MANIFEST: u64 = 256 * 1024;
/// The largest one of ours has 19 MB.
pub const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_TOTAL: u64 = 512 * 1024 * 1024;
const MAX_EXTRA: usize = 16;

/// Ids that are part of OGM.
const RESERVED: [&str; 1] = ["actions"];

/// Where a system file may belong. Elsewhere it could do anything, and the user is asked to
/// put it there as root.
const SYSTEM_FOLDERS: [&str; 2] = ["/usr/lib/opengearmanager/", "/usr/lib/systemd/system/"];

/// `<operating system>-<architecture>`, as releases name them.
pub fn platform() -> String {
    format!("{OS}-{ARCH}")
}

pub fn is_id(id: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_');
    !id.is_empty() && id.len() <= 64 && id.bytes().all(ok) && !RESERVED.contains(&id)
}

/// A name that is a file in a folder and nothing else, on every system.
pub fn is_file_name(name: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let device = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")));
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(ok)
        && !name.starts_with(['.', '-'])
        && !name.ends_with('.')
        && !device
}

fn is_library(name: &str) -> bool {
    let start = format!("{DLL_PREFIX}ogm_plugin_");
    name.strip_prefix(&start)
        .and_then(|rest| rest.strip_suffix(DLL_SUFFIX))
        .is_some_and(|id| !id.is_empty())
}

/// The library file of a plugin.
pub fn library_name(id: &str) -> String {
    format!(
        "{DLL_PREFIX}ogm_plugin_{}{DLL_SUFFIX}",
        id.replace('-', "_")
    )
}

/// Something to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// What to call it here.
    pub name: String,
    /// What it is called in the release.
    pub asset: String,
    pub size: u64,
    pub sha256: String,
    pub executable: bool,
}

/// A file only an administrator can put into place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemFile {
    pub path: String,
    pub executable: bool,
    #[serde(default)]
    pub description: String,
}

/// A release that can be described; whether it can be installed here is in [`Self::files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub license: String,
    pub usb_ids: Vec<UsbId>,
    /// For this system, or why there are none.
    pub files: Result<Files, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    pub library: Asset,
    /// Next to the library.
    pub extra: Vec<Asset>,
    /// Downloaded and checked too, but not put into place.
    pub system: Vec<(Asset, SystemFile)>,
}

impl Files {
    pub fn all(&self) -> impl Iterator<Item = &Asset> {
        std::iter::once(&self.library)
            .chain(&self.extra)
            .chain(self.system.iter().map(|(asset, _)| asset))
    }

    pub fn size(&self) -> u64 {
        self.all().map(|a| a.size).sum()
    }
}

pub fn check(text: &str) -> Result<Checked, String> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    let broken = |e| format!("the description of the release is broken: {e}");
    // First, as another format may have other fields.
    let Format { format } = serde_json::from_str(text).map_err(broken)?;
    if format != FORMAT {
        return Err("the release needs a newer version of OGM".into());
    }
    let release: Release = serde_json::from_str(text).map_err(broken)?;
    if !is_id(&release.id) {
        return Err(format!(
            "`{}` cannot be a plugin's id",
            clean(&release.id, 80)
        ));
    }
    let version = &release.version;
    if version.len() > 64 || semver::Version::parse(version).is_err() {
        return Err(format!("`{}` is not a version", clean(version, 80)));
    }
    let name = clean(&release.name, 80);
    Ok(Checked {
        files: files(&release, &platform()),
        name: if name.is_empty() {
            release.id.clone()
        } else {
            name
        },
        description: clean(&release.description, 400),
        license: clean(&release.license, 80),
        usb_ids: release.usb_ids.into_iter().take(1000).collect(),
        version: release.version,
        id: release.id,
    })
}

fn files(release: &Release, platform: &str) -> Result<Files, String> {
    if release.api_version != API_VERSION {
        let who = if release.api_version > API_VERSION {
            "OGM is too old for it"
        } else {
            "it is too old for this OGM"
        };
        return Err(format!(
            "{who} (plugin interface {}, this OGM has {API_VERSION})",
            release.api_version
        ));
    }
    let Some(files) = release.platforms.get(platform) else {
        return Err(format!("there is no build for this system ({platform})"));
    };
    if files.extra.len() > MAX_EXTRA {
        return Err("the release has too many files".into());
    }
    let library = asset(&files.library)?;
    if !is_library(&library.name) || files.library.system_path.is_some() {
        return Err(format!("`{}` cannot be a plugin library", library.name));
    }
    let mut checked = Files {
        library,
        extra: Vec::new(),
        system: Vec::new(),
    };
    for file in &files.extra {
        let asset = asset(file)?;
        match &file.system_path {
            Some(path) => {
                let place = system_path(path, &asset.name)?;
                let system = SystemFile {
                    path: place,
                    executable: file.executable,
                    description: clean(&file.description, 200),
                };
                checked.system.push((asset, system));
            }
            // OGM would try to load it as a plugin.
            None if asset.name.to_ascii_lowercase().ends_with(DLL_SUFFIX) => {
                return Err(format!(
                    "`{}`: only one .{DLL_EXTENSION} file is possible",
                    asset.name
                ));
            }
            None => checked.extra.push(asset),
        }
    }
    // Windows and macOS do not tell upper and lower case apart.
    let mut names = BTreeSet::new();
    if !(checked.all()).all(|a| names.insert(a.name.to_ascii_lowercase())) {
        return Err("two files of the release have the same name".into());
    }
    if checked.size() > MAX_TOTAL {
        return Err("the release is too large".into());
    }
    Ok(checked)
}

fn asset(file: &File) -> Result<Asset, String> {
    for name in [&file.name, &file.asset] {
        if !is_file_name(name) {
            return Err(format!("`{}` cannot be a file name", clean(name, 80)));
        }
    }
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if file.sha256.len() != 64 || !file.sha256.bytes().all(hex) {
        return Err(format!("`{}` has no proper checksum", file.name));
    }
    if file.size == 0 || file.size > MAX_FILE {
        return Err(format!("`{}` has an impossible size", file.name));
    }
    Ok(Asset {
        name: file.name.clone(),
        asset: file.asset.clone(),
        size: file.size,
        sha256: file.sha256.clone(),
        executable: file.executable,
    })
}

/// These end up in commands that the user runs as root.
fn system_path(path: &str, name: &str) -> Result<String, String> {
    let folder = SYSTEM_FOLDERS.iter().find(|f| path.starts_with(**f));
    match folder {
        Some(folder) if path[folder.len()..] == *name && name.starts_with("ogm-") => {
            Ok(path.to_owned())
        }
        _ => Err(format!(
            "it wants a file at `{}`, where plugins have none",
            clean(path, 200)
        )),
    }
}

/// `new` is a later version than `old`. Versions that cannot be compared are not.
pub fn is_newer(new: &str, old: &str) -> bool {
    match (semver::Version::parse(new), semver::Version::parse(old)) {
        (Ok(new), Ok(old)) => new.cmp_precedence(&old).is_gt(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn manifest() -> Value {
        let file = |name: &str| json!({"name": name, "asset": format!("x-{name}"), "size": 5, "sha256": "a".repeat(64)});
        json!({
            "format": 1, "id": "lamp", "name": "Lamp", "description": "Lamps",
            "version": "1.2.3", "license": "MIT", "api_version": API_VERSION,
            "kinds": ["driver", "new-kind"], "usb_ids": [{"vendor_id": 1}], "new": true,
            "platforms": {
                platform(): {"library": file(&library_name("lamp")), "extra": [file("ogm-lamp")]},
                "beos-m68k": {"library": file("../../x")},
            },
        })
    }

    fn with(change: impl FnOnce(&mut Value, &mut Value)) -> Result<Checked, String> {
        let mut m = manifest();
        let mut here = m["platforms"][platform()].take();
        change(&mut m, &mut here);
        m["platforms"][platform()] = here;
        check(&m.to_string())
    }

    #[test]
    fn a_good_release() {
        let release = with(|_, _| {}).unwrap();
        let files = release.files.unwrap();
        assert_eq!(files.library.name, library_name("lamp"));
        assert_eq!(files.extra[0].name, "ogm-lamp");
        assert_eq!(files.size(), 10);
    }

    #[test]
    fn descriptions_that_are_refused() {
        for (key, value) in [
            ("id", json!("../x")),
            ("id", json!("actions")),
            ("id", json!("")),
            ("version", json!("1.2.3/../../x")),
            ("version", json!("latest")),
            ("version", json!(format!("1.2.3-{}", "x".repeat(100)))),
            ("format", json!(2)),
            ("format", json!("1")),
            ("api_version", json!(-1)),
            ("name", Value::Null),
            ("kinds", json!("driver")),
        ] {
            let result = with(|m, _| m[key] = value.clone());
            assert!(result.is_err(), "{key}: {value}");
        }
        for text in ["", "{}", "[]", "null", &"[".repeat(100_000)] {
            assert!(check(text).is_err());
        }
    }

    #[test]
    fn files_that_are_refused() {
        let long = "x".repeat(200);
        for name in [
            "../x",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "..",
            ".",
            ".hidden",
            "",
            "-rf",
            "C:x",
            "nul",
            "COM1.txt",
            "a b",
            "a\0b",
            "a.",
            "é",
            "%2e%2e",
            &long,
        ] {
            let extra = with(|_, here| here["extra"][0]["name"] = name.into());
            assert!(extra.unwrap().files.is_err(), "name {name}");
            let extra = with(|_, here| here["extra"][0]["asset"] = name.into());
            assert!(extra.unwrap().files.is_err(), "asset {name}");
            let library = with(|_, here| here["library"]["name"] = name.into());
            assert!(library.unwrap().files.is_err(), "library {name}");
        }
        let lamp = library_name("lamp");
        let change = |file: &str, key: &str, value: Value| {
            let result = with(|_, here| {
                let file = if file == "library" {
                    &mut here["library"]
                } else {
                    &mut here["extra"][0]
                };
                file[key] = value;
            });
            result.unwrap().files.unwrap_err()
        };
        let evil = format!("evil{DLL_SUFFIX}");
        assert!(change("library", "name", json!("ogm-lamp")).contains("library"));
        assert!(change("library", "name", json!(evil)).contains("library"));
        assert!(change("extra", "name", json!(evil)).contains("only one"));
        assert!(change("extra", "name", json!(lamp)).contains("only one"));
        assert!(change("extra", "sha256", json!("A".repeat(64))).contains("checksum"));
        assert!(change("extra", "sha256", json!("")).contains("checksum"));
        assert!(change("library", "size", json!(0)).contains("size"));
        assert!(change("library", "size", json!(u64::MAX)).contains("size"));
        let same = with(|_, here| {
            let mut other = here["extra"][0].clone();
            other["name"] = "OGM-lamp".into();
            here["extra"].as_array_mut().unwrap().push(other);
        });
        assert!(same.unwrap().files.unwrap_err().contains("same name"));
        let many = with(|_, here| here["extra"] = vec![here["extra"][0].clone(); 17].into());
        assert!(many.unwrap().files.unwrap_err().contains("too many"));
        let large = with(|_, here| {
            let mut extra = vec![here["extra"][0].clone(); 3];
            for (i, file) in extra.iter_mut().enumerate() {
                file["size"] = MAX_FILE.into();
                file["name"] = format!("f{i}").into();
            }
            here["extra"] = extra.into();
        });
        assert!(large.unwrap().files.unwrap_err().contains("too large"));
    }

    #[test]
    fn system_files() {
        let at = |path: &str, name: &str| {
            let result = with(|_, here| {
                here["extra"][0]["system_path"] = path.into();
                here["extra"][0]["name"] = name.into();
            });
            result.unwrap().files
        };
        let unit = "/usr/lib/systemd/system/ogm-x.service";
        let files = at(unit, "ogm-x.service").unwrap();
        assert!(files.extra.is_empty());
        assert_eq!(files.system[0].1.path, unit);
        for (path, name) in [
            ("/etc/sudoers.d/ogm-x", "ogm-x"),
            ("/usr/lib/systemd/system/../../x/ogm-x", "ogm-x"),
            ("/usr/lib/systemd/system/sshd.service", "sshd.service"),
            ("/usr/lib/systemd/system/ogm-x.service", "ogm-y.service"),
            ("/usr/lib/systemd/system/ogm-x; rm -rf ~", "ogm-x"),
            ("ogm-x", "ogm-x"),
        ] {
            assert!(at(path, name).is_err(), "{path}");
        }
    }

    #[test]
    fn other_systems_and_interfaces() {
        let older = with(|m, _| m["api_version"] = (API_VERSION - 1).into());
        assert!(
            older
                .unwrap()
                .files
                .unwrap_err()
                .contains("too old for this")
        );
        let newer = with(|m, _| m["api_version"] = (API_VERSION + 1).into());
        assert!(newer.unwrap().files.unwrap_err().contains("OGM is too old"));
        let mut m = manifest();
        m["platforms"].as_object_mut().unwrap().remove(&platform());
        let none = check(&m.to_string()).unwrap().files.unwrap_err();
        assert!(none.contains("no build for this system"), "{none}");
    }

    #[test]
    fn versions() {
        for (new, old, newer) in [
            ("0.2.0", "0.1.9", true),
            ("0.10.0", "0.9.0", true),
            ("1.0.0", "1.0.0-rc.1", true),
            ("0.1.0", "0.1.0", false),
            ("0.1.0+b", "0.1.0+a", false),
            ("0.1.0", "0.2.0", false),
            ("x", "0.1.0", false),
            ("0.2.0", "unknown", false),
        ] {
            assert_eq!(is_newer(new, old), newer, "{new} {old}");
        }
    }
}
