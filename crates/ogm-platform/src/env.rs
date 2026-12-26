// SPDX-License-Identifier: MIT
//! Environment variables of OGM, and their names from before the rename (`OPM_*`).
//!
//! The variables that choose where things are (`OGM_CONFIG_DIR`, `OGM_DATA_DIR`,
//! `OGM_RUNTIME_DIR`, `OGM_SOCKET`, `OGM_PLUGIN_PATH`) still work with the old prefix:
//! ignoring one would quietly use another configuration than the one meant. For the others
//! the daemon says at its start that the name has changed ([`renamed`]).
//!
//! Compatibility with OpenPeripheralsManager: to be removed with the first tagged release.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::sync::Mutex;

const PREFIX: &str = "OGM_";
const FORMER_PREFIX: &str = "OPM_";
/// Read with [`var_os`], so the former names work.
const ACCEPTED: [&str; 5] = [
    "OPM_CONFIG_DIR",
    "OPM_DATA_DIR",
    "OPM_RUNTIME_DIR",
    "OPM_SOCKET",
    "OPM_PLUGIN_PATH",
];

/// The variable `name` (`OGM_…`), or else the one with its former name, with a warning once
/// per process.
pub fn var_os(name: &str) -> Option<OsString> {
    static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let (value, former) = lookup(name, |name| std::env::var_os(name))?;
    if let Some(former) = former
        && WARNED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(former.clone())
    {
        tracing::warn!("{former} is deprecated: it is called {name} now");
    }
    Some(value)
}

/// The value, and the former name if it came from there.
fn lookup(
    name: &str,
    get: impl Fn(&str) -> Option<OsString>,
) -> Option<(OsString, Option<String>)> {
    if let Some(value) = get(name) {
        return Some((value, None));
    }
    let former = format!("{FORMER_PREFIX}{}", name.strip_prefix(PREFIX)?);
    get(&former).map(|value| (value, Some(former)))
}

/// Warnings about variables that are set with their former name only and are not read.
pub fn renamed() -> Vec<String> {
    let names = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok());
    renamed_in(&names.collect())
}

fn renamed_in(names: &BTreeSet<String>) -> Vec<String> {
    let mut warnings = Vec::new();
    for former in names {
        let Some(rest) = former.strip_prefix(FORMER_PREFIX) else {
            continue;
        };
        let name = format!("{PREFIX}{rest}");
        if !ACCEPTED.contains(&former.as_str()) && !names.contains(&name) {
            warnings.push(format!(
                "{former} is not read any more: it is called {name} now"
            ));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn former_names() {
        let get = |set: &'static [&'static str]| {
            move |name: &str| set.contains(&name).then(|| OsString::from(name))
        };
        let name = "OGM_SOCKET";
        assert_eq!(lookup(name, get(&[])), None);
        // The new name wins.
        let both = lookup(name, get(&["OPM_SOCKET", "OGM_SOCKET"])).unwrap();
        assert_eq!(both, ("OGM_SOCKET".into(), None));
        let former = lookup(name, get(&["OPM_SOCKET"])).unwrap();
        assert_eq!(former, ("OPM_SOCKET".into(), Some("OPM_SOCKET".into())));
    }

    #[test]
    fn says_what_is_not_read() {
        let names = ["OPM_SOCKET", "OPM_X", "OPM_Y", "OGM_Y", "HOME"];
        let warnings = renamed_in(&names.map(String::from).into());
        assert_eq!(
            warnings,
            ["OPM_X is not read any more: it is called OGM_X now"]
        );
    }
}
