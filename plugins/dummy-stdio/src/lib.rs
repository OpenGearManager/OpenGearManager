// SPDX-License-Identifier: MIT
//! Example of a plugin that runs in a process of its own: the dummy plugin's virtual devices
//! served by the executable `ogm-dummy-stdio` (`src/main.rs`, built with `run_stdio`), and this
//! proxy library, which the host loads like any plugin and which forwards the host's messages
//! to the executable (docs/PLUGINS.md of ogm-sdk §7). The same pattern keeps a GPL plugin out of the
//! daemon's process, isolates crashes, or reaches a helper with other rights.
//!
//! The library holds only the manifest and the proxy (`ogm-plugin-sdk` with the feature
//! `proxy`); the plugin's code is in the executable. Install the two side by side in a plugin
//! folder: `libogm_plugin_dummy_stdio.so` (`ogm_plugin_dummy_stdio.dll`, `.dylib`) and
//! `ogm-dummy-stdio` (`ogm-dummy-stdio.exe`). `cargo build` puts both in `target/debug`, next
//! to `ogm`.
//!
//! Config: `[plugins.config.dummy-stdio] devices = 2` (default 0), which the host hands to the
//! executable in `plugin.init` through the proxy.
//!
//! On Unix, the environment variable [`SOCKET_VAR`] makes the library forward to a server on
//! that socket instead, the way the NVIDIA library reaches its root helper (used by the tests).

mod manifest;

pub use manifest::{PLUGIN_ID, manifest};
use ogm_plugin_sdk::proxy::Proxy;

/// `OGM_DUMMY_STDIO_SOCKET=/path.sock`: forward to a server on this socket (Unix).
pub const SOCKET_VAR: &str = "OGM_DUMMY_STDIO_SOCKET";

ogm_plugin_sdk::export_proxy!(manifest(), || {
    #[cfg(unix)]
    if let Some(socket) = std::env::var_os(SOCKET_VAR) {
        return Proxy::socket(socket);
    }
    Proxy::command("ogm-dummy-stdio")
});
