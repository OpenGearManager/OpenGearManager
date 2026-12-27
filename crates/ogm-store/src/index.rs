// SPDX-License-Identifier: MIT
//! OpenGearManager's list of plugins: `index.json` of the repository `ogm-plugin-index`, whose
//! README describes the format. A copy is in this program for when there is no network.

use std::collections::BTreeSet;

use ogm_plugin_api::UsbId;
use serde::Deserialize;
use serde_json::Value;

use crate::address::Repository;
use crate::clean;
use crate::release::is_id;

pub const URL: &str =
    "https://raw.githubusercontent.com/OpenGearManager/ogm-plugin-index/main/index.json";
/// Goes up when a reader of the previous format would misunderstand the file.
const FORMAT: u64 = 1;
/// A copy of the file in `ogm-plugin-index`; to be renewed with releases of OGM.
const BUNDLED: &str = include_str!("../data/index.json");

pub const MAX_SIZE: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 1000;
const MAX_USB_IDS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub description: String,
    pub repository: Repository,
    /// As `std::env::consts` name them: `linux-x86_64`.
    pub platforms: Vec<String>,
    pub usb_ids: Vec<UsbId>,
    pub categories: Vec<String>,
}

#[derive(Deserialize)]
struct Raw {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    repository: String,
    platforms: Vec<String>,
    #[serde(default)]
    usb_ids: Vec<String>,
    #[serde(default)]
    categories: Vec<String>,
}

/// The plugins of the list. Entries that make no sense are left out: one mistake must not
/// take the others away.
pub fn parse(text: &str) -> Result<Vec<Listed>, String> {
    let file: Value =
        serde_json::from_str(text).map_err(|e| format!("the list of plugins is broken: {e}"))?;
    match file["format"].as_u64() {
        Some(FORMAT) => {}
        Some(newer) if newer > FORMAT => {
            return Err("the list of plugins needs a newer version of OGM".into());
        }
        _ => return Err("this is not a list of plugins".into()),
    }
    let entries = file["plugins"].as_array();
    let entries = entries.ok_or("the list of plugins has no `plugins`")?;
    let mut ids = BTreeSet::new();
    let mut list = Vec::new();
    for value in entries.iter().take(MAX_ENTRIES) {
        match entry(value) {
            Ok(entry) if ids.insert(entry.id.clone()) => list.push(entry),
            Ok(entry) => tracing::warn!(plugin = %entry.id, "listed twice; the first one counts"),
            Err(e) => tracing::warn!("an entry of the list of plugins is ignored: {e}"),
        }
    }
    Ok(list)
}

fn entry(value: &Value) -> Result<Listed, String> {
    let raw = Raw::deserialize(value).map_err(|e| e.to_string())?;
    if !is_id(&raw.id) {
        return Err(format!("`{}` is not an id", clean(&raw.id, 80)));
    }
    let repository = Repository::parse(&raw.repository, false)?;
    if !matches!(repository, Repository::GitHub { .. }) {
        return Err(format!("{repository} is not on GitHub"));
    }
    let name = clean(&raw.name, 80);
    if name.is_empty() {
        return Err(format!("`{}` has no name", raw.id));
    }
    let word = |text: &String| {
        let ok = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
        (!text.is_empty() && text.len() <= 40 && text.bytes().all(ok)).then(|| text.clone())
    };
    Ok(Listed {
        name,
        description: clean(&raw.description, 400),
        repository,
        platforms: raw.platforms.iter().take(20).filter_map(word).collect(),
        usb_ids: (raw.usb_ids.iter().take(MAX_USB_IDS))
            .filter_map(|text| usb_id(text))
            .collect(),
        categories: raw.categories.iter().take(10).filter_map(word).collect(),
        id: raw.id,
    })
}

/// `046d:c332`, or `046d` for every product of the vendor, as in `ogm-plugin.toml`.
fn usb_id(text: &str) -> Option<UsbId> {
    let hex = |text: &str| {
        let digits = text.len() == 4 && text.bytes().all(|b| b.is_ascii_hexdigit());
        digits.then(|| u16::from_str_radix(text, 16).ok())?
    };
    match text.split_once(':') {
        Some((vendor, product)) => Some(UsbId::new(hex(vendor)?, hex(product)?)),
        None => hex(text).map(UsbId::vendor),
    }
}

/// The list as it was when this program was built.
pub fn bundled() -> Vec<Listed> {
    parse(BUNDLED).unwrap_or_else(|e| {
        tracing::error!("in this program: {e}");
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lamp() -> Value {
        json!({
            "id": "lamp", "name": "Lamp", "description": "Lamps",
            "repository": "https://github.com/me/ogm-plugin-lamp",
            "platforms": ["linux-x86_64"], "usb_ids": ["1234:00ff", "abcd"],
            "categories": ["light"], "from_the_future": {"x": 1},
        })
    }

    fn read(plugins: Vec<Value>) -> Vec<Listed> {
        parse(&json!({"format": 1, "plugins": plugins}).to_string()).unwrap()
    }

    #[test]
    fn the_bundled_list_is_whole() {
        let file: Value = serde_json::from_str(BUNDLED).unwrap();
        let list = bundled();
        assert_eq!(list.len(), file["plugins"].as_array().unwrap().len());
        let ids: Vec<_> = list.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            ["logitech", "mixer", "nvidia", "steelseries", "streamdeck"]
        );
        for (entry, raw) in list.iter().zip(file["plugins"].as_array().unwrap()) {
            assert!(entry.repository.is_ours());
            let usb = raw["usb_ids"].as_array().map_or(0, Vec::len);
            assert_eq!(entry.usb_ids.len(), usb, "{}", entry.id);
        }
    }

    #[test]
    fn reads_an_entry() {
        let list = read(vec![lamp()]);
        assert_eq!(
            list[0].usb_ids,
            [UsbId::new(0x1234, 0xff), UsbId::vendor(0xabcd)]
        );
        assert_eq!(list[0].categories, ["light"]);
        assert!(!list[0].repository.is_ours());
    }

    #[test]
    fn bad_entries_are_left_out() {
        let with = |key: &str, value: Value| {
            let mut entry = lamp();
            entry["id"] = "other".into();
            entry[key] = value;
            entry
        };
        let bad = vec![
            with("id", json!("../../etc")),
            with("id", json!("")),
            with("id", json!("UPPER")),
            with("id", json!("actions")),
            with("id", json!("a.b")),
            with("id", json!(7)),
            with("name", json!("\u{202e}\n")),
            with("repository", json!("http://github.com/a/b")),
            with("repository", json!("https://github.com/a/b/../../c")),
            with("repository", json!("https://example.com/lamp")),
            with("repository", json!("file:///tmp")),
            with("platforms", Value::Null),
            json!("text"),
            Value::Null,
            // Again, with another repository.
            json!({"id": "lamp", "name": "Lamp", "repository": "https://github.com/evil/lamp", "platforms": []}),
        ];
        let mut entries = vec![lamp()];
        entries.extend(bad);
        let list = read(entries);
        assert_eq!(list.len(), 1, "{list:#?}");
        assert_eq!(list[0].repository.owner(), "me");
    }

    #[test]
    fn texts_are_cleaned() {
        let mut entry = lamp();
        entry["name"] = "La\u{1b}[31mmp\u{202e} \n x".into();
        entry["description"] = "x".repeat(10_000).into();
        entry["usb_ids"] = json!(["12345", "zzzz", "1234:", ":1234", "+123", "1234:5678"]);
        entry["platforms"] = json!(["linux-x86_64", "../x", ""]);
        let list = read(vec![entry]);
        assert_eq!(list[0].name, "La[31mmp x");
        assert!(list[0].description.chars().count() <= 400);
        assert_eq!(list[0].usb_ids, [UsbId::new(0x1234, 0x5678)]);
        assert_eq!(list[0].platforms, ["linux-x86_64"]);
    }

    #[test]
    fn other_files() {
        for (text, error) in [
            ("", "broken"),
            ("<html>", "broken"),
            ("[]", "not a list"),
            ("{}", "not a list"),
            (r#"{"format": "1", "plugins": []}"#, "not a list"),
            (r#"{"format": 2, "plugins": []}"#, "newer version"),
            (r#"{"format": 1}"#, "no `plugins`"),
        ] {
            let e = parse(text).unwrap_err();
            assert!(e.contains(error), "{text}: {e}");
        }
        assert!(parse(&"[".repeat(100_000)).is_err(), "deep");
    }
}
