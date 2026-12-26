// SPDX-License-Identifier: MIT
//! `ogm-dummy-stdio`: the executable of the `dummy-stdio` example. Serves the dummy plugin's
//! virtual devices on stdin/stdout; the proxy library (`src/lib.rs`) starts it.
//!
//! Config from the host (`[plugins.config.dummy-stdio]`): `devices`, the number of virtual
//! devices (default 0); `pid_file`, a file to write this process's id to (for tests).

mod manifest;

use ogm_plugin_dummy::DummyPlugin;
use ogm_plugin_sdk::PluginInit;

fn main() {
    ogm_plugin_sdk::run_stdio(manifest::manifest(), |init: PluginInit| {
        if let Some(file) = init.config.get("pid_file").and_then(|f| f.as_str()) {
            let _ = std::fs::write(file, std::process::id().to_string());
        }
        Ok(DummyPlugin::from_init(&init)?.with_manifest(manifest::manifest()))
    });
}
