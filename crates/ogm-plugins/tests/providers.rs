// SPDX-License-Identifier: MIT
//! The built-in actions as a loadable library (an action provider), found by the folder scan
//! next to the dummy driver's library and run by the core: listed with its kind, its types
//! reach clients, `extension.call` reaches it, and it stops and starts again.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ogm_core::{Core, CoreOptions, PluginsConfig};
use ogm_platform::Paths;
use ogm_plugin_api::{PluginTransport, async_trait};
use ogm_plugins::testing::{dummy_library_copy, plugin_library_copy};
use ogm_plugins::{HostOptions, PluginFolder};
use ogm_protocol::api::Api;
use ogm_protocol::desktop::{Desktop, DesktopAction};
use ogm_protocol::rpc::RpcError;
use serde_json::json;

#[derive(Default)]
struct Recorder(Mutex<Vec<DesktopAction>>);

#[async_trait]
impl Desktop for Recorder {
    async fn perform(&self, action: DesktopAction) -> Result<(), String> {
        self.0.lock().unwrap().push(action);
        Ok(())
    }
}

fn paths(name: &str) -> Paths {
    let base = std::env::temp_dir().join(format!("ogm-providers-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        "[devices]\nmanaged = [\"dummy:virtual:DUMMY0000\"]\n",
    )
    .unwrap();
    paths
}

async fn start(cfg: &PluginsConfig, paths: &Paths, plugins: &PathBuf) -> Arc<Core> {
    let desktop: Arc<dyn Desktop> = Arc::new(Recorder::default());
    let opts = HostOptions {
        data_dir: Some(paths.data_dir.clone()),
        config_dir: Some(paths.config_dir.clone()),
        folders: Some(vec![PluginFolder::new(plugins)]),
    };
    let mut loaded = ogm_plugins::load(cfg, &opts, desktop.clone()).await;
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    // The library, which wins over a linked-in `actions`.
    assert_eq!(loaded.providers.len(), 1);
    assert_eq!(
        loaded
            .providers
            .iter()
            .filter(|p| p.id() == "actions")
            .count(),
        1
    );
    assert!(loaded.extensions.is_empty());
    let parts = loaded.parts(desktop);
    let core = Core::with_parts(
        loaded.host,
        CoreOptions {
            paths: paths.clone(),
            mode: "test".into(),
        },
        parts,
    );
    for library in loaded.libraries {
        core.on_shutdown(move || library.stop());
    }
    let warnings = core.start().await;
    assert!(warnings.is_empty(), "{warnings:?}");
    core
}

#[tokio::test(flavor = "multi_thread")]
async fn actions_library_is_a_provider() {
    let paths = paths("library");
    let plugins = paths.data_dir.parent().unwrap().join("plugins");
    dummy_library_copy(&plugins, "providers");
    let file = plugin_library_copy("ogm-plugin-actions", &plugins, "providers");
    let mut cfg = PluginsConfig::default();
    cfg.config.insert("dummy".into(), json!({ "devices": 1 }));

    let core = start(&cfg, &paths, &plugins).await;
    // Listed as an action provider loaded from its file.
    let list = core.plugins().await.unwrap();
    let actions = list.iter().find(|p| p.manifest.id == "actions").unwrap();
    assert!(actions.manifest.is_action_provider() && !actions.manifest.is_driver());
    let source = actions.source.as_ref().unwrap();
    assert_eq!(source.transport, PluginTransport::Library);
    assert_eq!(source.path.as_deref(), Some(file.as_path()));

    // Its types reach clients, under the plugin's name.
    let types = core.actions_types().await.unwrap();
    let mine = types.iter().find(|t| t.provider == "actions").unwrap();
    assert_eq!(mine.name, actions.manifest.name);
    assert!(!mine.types.is_empty());

    // `extension.call` with its id reaches the provider (which knows no such method).
    let err = core
        .extension_call("actions", "nope.nope", json!({}))
        .await
        .unwrap_err();
    assert_eq!(err.code, RpcError::UNSUPPORTED);
    assert!(err.message.contains("nope.nope"), "{err:?}");

    // Shutdown is bounded and quick; the library starts again.
    let started = Instant::now();
    let warnings = core.shutdown(Duration::from_secs(8)).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(core);
    let core = start(&cfg, &paths, &plugins).await;
    let types = core.actions_types().await.unwrap();
    let mine = types.iter().find(|t| t.provider == "actions").unwrap();
    assert!(!mine.types.is_empty());
    core.shutdown(Duration::from_secs(8)).await;
    std::fs::remove_dir_all(paths.data_dir.parent().unwrap()).ok();
}
