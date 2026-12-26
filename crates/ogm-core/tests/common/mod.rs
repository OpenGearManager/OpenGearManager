// SPDX-License-Identifier: MIT
//! Shared by the core's integration tests.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ogm_core::Extension;
use ogm_platform::Paths;
use ogm_plugin_api::{API_VERSION, PluginKind, PluginManifest};
use ogm_protocol::desktop::{Desktop, DesktopAction};
use ogm_protocol::extension::{ExtensionInit, PluginParts, RemoteExtension};
use ogm_protocol::plugin::{PluginService, RemotePlugin};
use ogm_protocol::rpc::Incoming;

/// Fresh folders for a core; `managed` is the one managed device.
pub fn temp_paths(name: &str, managed: &str) -> Paths {
    let base: PathBuf =
        std::env::temp_dir().join(format!("ogm-core-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        format!("[devices]\nmanaged = [\"{managed}\"]\n"),
    )
    .unwrap();
    paths
}

struct NoDesktop;

#[async_trait]
impl Desktop for NoDesktop {
    async fn perform(&self, _: DesktopAction) -> Result<(), String> {
        Ok(())
    }
}

/// `extension` served over separate messages, as a plugin library's is, and the core's
/// side of it.
pub async fn remote(id: &str, extension: Arc<dyn Extension>) -> Arc<dyn Extension> {
    let manifest = PluginManifest {
        id: id.into(),
        name: id.into(),
        version: "1".into(),
        license: "MIT".into(),
        description: String::new(),
        platforms: vec![],
        usb_ids: vec![],
        api_version: API_VERSION,
        kinds: vec![PluginKind::Extension],
    };
    let service = PluginService::with_parts(manifest.clone(), move |_: ExtensionInit| {
        Ok(PluginParts {
            extension: Some(extension.clone()),
            ..PluginParts::default()
        })
    });
    let to_host: Arc<OnceLock<Incoming>> = Arc::default();
    let host = to_host.clone();
    let (_peer, to_plugin, serving) =
        service.start_messages(move |m| host.get().map(|i| i.push(m)).is_some());
    tokio::spawn(serving);
    let (mut plugin, incoming) = RemotePlugin::over_messages(manifest, move |m| {
        to_plugin.push(m);
        true
    });
    let _ = to_host.set(incoming);
    plugin.init(Default::default()).await.unwrap();
    Arc::new(RemoteExtension::new(Arc::new(plugin), Arc::new(NoDesktop)))
}
