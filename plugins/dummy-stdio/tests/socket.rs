// SPDX-License-Identifier: MIT
//! The proxy library forwarding to a server on a Unix socket, the way the NVIDIA library
//! reaches `ogm-nvidia-helper`: a driver and an extension served by another process, with
//! the extension's requests to the host (`host.desktop.perform`) flowing back, the server's
//! own data directory, and the server going away.
//!
//! The test does not link the library's crate: it serves the dummy plugin, and both define
//! a library entry point.
#![cfg(unix)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ogm_core::PluginsConfig;
use ogm_plugin_api::schema::Group;
use ogm_plugin_api::{
    ApplyReport, DeviceDescriptor, DeviceId, DeviceInfo, Plugin, PluginKind, Value, Values,
    async_trait,
};
use ogm_plugin_dummy::DummyPlugin;
use ogm_plugins::{HostOptions, PluginFolder};
use ogm_protocol::desktop::{Desktop, DesktopAction};
use ogm_protocol::extension::{Extension, ExtensionInit, PluginParts};
use ogm_protocol::plugin::PluginService;
use serde_json::json;

/// `SOCKET_VAR` and `PLUGIN_ID`.
const SOCKET_VAR: &str = "OGM_DUMMY_STDIO_SOCKET";
const PLUGIN_ID: &str = "dummy-stdio";

/// An extension that performs desktop actions through the host when called.
struct Probe(Arc<dyn Desktop>);

#[async_trait]
impl Extension for Probe {
    fn id(&self) -> &str {
        PLUGIN_ID
    }
    async fn groups(&self, _: &DeviceInfo, _: &DeviceDescriptor) -> Vec<Group> {
        Vec::new()
    }
    async fn apply(&self, _: &DeviceInfo, _: &DeviceDescriptor, _: &Values) -> ApplyReport {
        ApplyReport::default()
    }
    async fn get(&self, _: &DeviceId) -> Values {
        Values::new()
    }
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        assert_eq!(method, "desktop");
        let action = serde_json::from_value(params).map_err(|e| e.to_string())?;
        self.0.perform(action).await.map(|_| json!("done"))
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<DesktopAction>>);

#[async_trait]
impl Desktop for Recorder {
    async fn perform(&self, action: DesktopAction) -> Result<(), String> {
        self.0.lock().unwrap().push(action);
        Ok(())
    }
}

/// Runs [`served_on_a_socket`] in a process of its own, with the variable that makes the
/// library use the socket.
#[test]
fn plugin_behind_a_socket() {
    let dir = std::env::temp_dir().join(format!("ogm-proxy-socket-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "served_on_a_socket", "--nocapture"])
        .env(SOCKET_VAR, dir.join("plugin.sock"))
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn served_on_a_socket() {
    let Some(socket) = std::env::var_os(SOCKET_VAR) else {
        return; // see `plugin_behind_a_socket`
    };
    let socket = std::path::PathBuf::from(socket);
    let dir = socket.parent().unwrap().to_path_buf();
    let std_listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std_listener.set_nonblocking(true).unwrap();
    // The server's own data folder, as the root helper keeps one.
    let served_data = dir.join("served-data");
    let mut manifest = DummyPlugin::default().manifest();
    manifest.id = PLUGIN_ID.into();
    manifest.kinds = vec![PluginKind::Driver, PluginKind::Extension];
    let service = PluginService::with_parts(manifest.clone(), move |init: ExtensionInit| {
        let driver = DummyPlugin::new(3).with_manifest(manifest.clone());
        Ok(PluginParts::driver(driver).with_extension(Probe(init.desktop)))
    })
    .with_data_dir(Some(served_data.clone()));
    // On a runtime of its own, so that shutting it down ends the server like a process.
    let server = tokio::runtime::Runtime::new().unwrap();
    server.spawn(async move {
        let listener = tokio::net::UnixListener::from_std(std_listener).unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let (r, w) = stream.into_split();
        service.serve(r, w).await;
    });

    let plugins = dir.join("plugins");
    ogm_plugins::testing::plugin_library_copy("ogm-plugin-dummy-stdio", &plugins, "socket");
    let opts = HostOptions {
        data_dir: Some(dir.join("data")),
        config_dir: Some(dir.join("config")),
        folders: Some(vec![PluginFolder::new(plugins)]),
    };
    let desktop = Arc::new(Recorder::default());
    let loaded = ogm_plugins::load(&PluginsConfig::default(), &opts, desktop.clone()).await;
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let host = loaded.host;

    // The driver: three devices (the server's, not the host's config), the server's folder.
    let devices = host.discover().await;
    assert_eq!(devices.len(), 3, "{devices:?}");
    host.open(&devices[0].id).await.unwrap();
    assert!(served_data.join("dummy-stdio_virtual_DUMMY0000").is_dir());

    // The extension: its request to the host comes back through the proxy.
    assert_eq!(loaded.extensions.len(), 1);
    let ext = &loaded.extensions[0];
    let keys = json!({"type": "keys", "value": "ctrl+c"});
    assert_eq!(ext.call("desktop", keys).await, Ok(json!("done")));
    assert_eq!(
        *desktop.0.lock().unwrap(),
        vec![DesktopAction::Keys("ctrl+c".into())]
    );

    // The server goes away: calls fail instead of hanging.
    server.shutdown_background();
    let failed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let dev = host.get_open(&devices[0].id).await.unwrap();
            if dev.get(&[]).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(failed.is_ok(), "calls fail once the server is gone");
    assert!(ext.call("desktop", json!({})).await.is_err());
    drop((host, loaded.extensions));
}
