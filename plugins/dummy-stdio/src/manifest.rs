// SPDX-License-Identifier: MIT
//! The manifest, shared by the library and the executable (both include this file).

use ogm_plugin_sdk::{API_VERSION, PluginKind, PluginManifest};

pub const PLUGIN_ID: &str = "dummy-stdio";

pub fn manifest() -> PluginManifest {
    PluginManifest {
        id: PLUGIN_ID.into(),
        name: "Dummy (own process)".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        license: "MIT".into(),
        description: "Virtual test devices served by a process of their own (example)".into(),
        platforms: vec![],
        usb_ids: vec![],
        api_version: API_VERSION,
        kinds: vec![PluginKind::Driver],
    }
}
