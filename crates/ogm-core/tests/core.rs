// SPDX-License-Identifier: MIT
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ogm_core::{Core, CoreOptions};
use ogm_platform::Paths;
use ogm_plugin_api::{DeviceId, Values};
use ogm_plugin_dummy::DummyPlugin;
use ogm_plugin_host::PluginHost;
use ogm_protocol::api::Api;
use ogm_protocol::rpc::RpcError;
use serde_json::json;

fn temp_paths(name: &str) -> Paths {
    let base: PathBuf = std::env::temp_dir().join(format!(
        "ogm-core-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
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

fn core(paths: &Paths) -> Arc<Core> {
    let mut host = PluginHost::new();
    host.register(Arc::new(DummyPlugin::new(1))).unwrap();
    Core::new(
        host,
        CoreOptions {
            paths: paths.clone(),
            mode: "direct".into(),
        },
    )
}

fn dev() -> DeviceId {
    DeviceId::from_raw("dummy:virtual:DUMMY0000")
}

async fn dpi(core: &Core) -> serde_json::Value {
    core.get(&dev(), &["pointer.dpi".into()]).await.unwrap()["pointer.dpi"].clone()
}

#[tokio::test]
async fn stored_settings_apply_persist_and_reload() {
    let paths = temp_paths("reload");
    let devices_dir = paths.devices_dir();
    std::fs::create_dir_all(&devices_dir).unwrap();
    let file = devices_dir.join("dummy_virtual_DUMMY0000.toml");
    // Stored setting + one invalid entry + a device-persisted value that must not be
    // re-applied on start.
    std::fs::write(
        &file,
        "[pointer]\ndpi = 800\nbogus = 1\ndpi_stages = [400]\n",
    )
    .unwrap();

    let core = core(&paths);
    let warnings = core.start().await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(dpi(&core).await, json!(800));
    let stages = core
        .get(&dev(), &["pointer.dpi_stages".into()])
        .await
        .unwrap();
    assert_eq!(stages["pointer.dpi_stages"], json!([800, 1600, 3200]));

    // set + save writes the file.
    let mut v = Values::new();
    v.insert("pointer.dpi".into(), json!(1200));
    core.set(&dev(), &v, true).await.unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("dpi = 1200"), "{text}");
    // Reloading our own write changes nothing.
    assert!(core.reload_config().await.unwrap().len() == 1); // still the `bogus` warning
    assert_eq!(dpi(&core).await, json!(1200));

    // External edit is picked up.
    std::fs::write(&file, "[pointer]\ndpi = 400\n").unwrap();
    core.reload_config().await.unwrap();
    assert_eq!(dpi(&core).await, json!(400));

    // Removed key reverts to default.
    std::fs::write(&file, "").unwrap();
    core.reload_config().await.unwrap();
    assert_eq!(dpi(&core).await, json!(1600));

    // Invalid values are rejected with structured errors.
    let mut bad = Values::new();
    bad.insert("pointer.dpi".into(), json!(7));
    let err = core.set(&dev(), &bad, true).await.unwrap_err();
    assert_eq!(err.code, RpcError::VALIDATION);
    assert_eq!(err.data.unwrap()[0]["path"], "pointer.dpi");

    assert_eq!(
        core.get(&DeviceId::from_raw("x:y:z"), &[])
            .await
            .unwrap_err()
            .code,
        RpcError::UNKNOWN_DEVICE
    );

    let summaries = core.devices().await.unwrap();
    assert!(summaries[0].open);
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}

#[tokio::test]
async fn watcher_reloads_on_file_change() {
    let paths = temp_paths("watch");
    let core = core(&paths);
    core.start().await;
    let _watcher = core.watch_config().unwrap();
    let file = paths.devices_dir().join("dummy_virtual_DUMMY0000.toml");
    tokio::time::sleep(Duration::from_millis(100)).await;
    std::fs::write(&file, "[pointer]\ndpi = 2000\n").unwrap();

    for _ in 0..50 {
        if dpi(&core).await == json!(2000) {
            std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("config change not picked up");
}

/// Dummy plugin whose devices can be "unplugged".
struct Pluggable {
    inner: DummyPlugin,
    present: Arc<std::sync::atomic::AtomicBool>,
}

#[ogm_plugin_api::async_trait]
impl ogm_plugin_api::Plugin for Pluggable {
    fn manifest(&self) -> ogm_plugin_api::PluginManifest {
        self.inner.manifest()
    }

    async fn discover(
        &self,
        ctx: &ogm_plugin_api::PluginContext,
    ) -> ogm_plugin_api::Result<Vec<ogm_plugin_api::DeviceInfo>> {
        if self.present.load(std::sync::atomic::Ordering::SeqCst) {
            self.inner.discover(ctx).await
        } else {
            Ok(vec![])
        }
    }

    async fn open(
        &self,
        info: &ogm_plugin_api::DeviceInfo,
        ctx: ogm_plugin_api::DeviceContext,
    ) -> ogm_plugin_api::Result<Box<dyn ogm_plugin_api::Device>> {
        self.inner.open(info, ctx).await
    }
}

#[tokio::test]
async fn rescan_handles_hotplug() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let paths = temp_paths("hotplug");
    let devices_dir = paths.devices_dir();
    std::fs::create_dir_all(&devices_dir).unwrap();
    std::fs::write(
        devices_dir.join("dummy_virtual_DUMMY0000.toml"),
        "[pointer]\ndpi = 900\n",
    )
    .unwrap();
    let present = Arc::new(AtomicBool::new(false));
    let mut host = PluginHost::new();
    host.register(Arc::new(Pluggable {
        inner: DummyPlugin::new(1),
        present: present.clone(),
    }))
    .unwrap();
    let core = Core::new(
        host,
        CoreOptions {
            paths: paths.clone(),
            mode: "daemon".into(),
        },
    );
    core.start().await;
    assert!(core.devices().await.unwrap().is_empty());
    core.spawn_rescan(Duration::from_millis(50));

    let wait_for = |want: usize| {
        let core = core.clone();
        async move {
            for _ in 0..100 {
                if core.host().opened().await.len() == want {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("expected {want} open devices");
        }
    };

    present.store(true, Ordering::SeqCst);
    wait_for(1).await;
    // Stored settings were applied on plug-in.
    assert_eq!(dpi(&core).await, json!(900));

    present.store(false, Ordering::SeqCst);
    wait_for(0).await;
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}

#[tokio::test]
async fn device_side_changes_update_the_config() {
    let paths = temp_paths("devchange");
    let core = core(&paths);
    core.start().await;
    let file = paths.devices_dir().join("dummy_virtual_DUMMY0000.toml");
    let set = |dpi: i64| {
        let mut v = Values::new();
        v.insert("pointer.dpi".into(), json!(dpi));
        v
    };
    core.set(&dev(), &set(1200), true).await.unwrap();
    // An unsaved change is echoed by the device; the echo must not be saved.
    core.set(&dev(), &set(400), false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("dpi = 1200"), "{text}");
    // The device resets itself (like a revert): the file follows.
    core.action(&dev(), "reset", serde_json::Value::Null)
        .await
        .unwrap();
    let mut text = String::new();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        text = std::fs::read_to_string(&file).unwrap();
        if text.contains("dpi = 1600") {
            break;
        }
    }
    assert!(text.contains("dpi = 1600"), "{text}");
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}

#[tokio::test]
async fn unmanaged_devices_are_left_alone() {
    use ogm_plugin_api::Management;
    let paths = temp_paths("manage");
    // Two dummies; only DUMMY0000 is managed (see temp_paths).
    let mut host = PluginHost::new();
    host.register(Arc::new(DummyPlugin::new(2))).unwrap();
    let core = Core::new(
        host,
        CoreOptions {
            paths: paths.clone(),
            mode: "direct".into(),
        },
    );
    core.start().await;
    let other = DeviceId::from_raw("dummy:virtual:DUMMY0001");
    let list = core.devices().await.unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].open && list[0].management == Management::Managed);
    assert!(!list[1].open && list[1].management == Management::Unmanaged);
    let err = core.get(&other, &[]).await.unwrap_err();
    assert_eq!(err.code, RpcError::NOT_MANAGED);
    // Unmanaged devices cannot be paused.
    assert_eq!(
        core.set_management(&other, Management::Paused)
            .await
            .unwrap_err()
            .code,
        RpcError::NOT_MANAGED
    );

    // Manage: opened, written to ogm.toml.
    let s = core
        .set_management(&other, Management::Managed)
        .await
        .unwrap();
    assert!(s.open);
    let main = std::fs::read_to_string(paths.main_config()).unwrap();
    assert!(main.contains("\"dummy:virtual:DUMMY0001\""), "{main}");
    let mut v = Values::new();
    v.insert("pointer.dpi".into(), json!(400));
    core.set(&other, &v, true).await.unwrap();

    // Pause: closed, settings kept.
    let s = core
        .set_management(&other, Management::Paused)
        .await
        .unwrap();
    assert!(!s.open && s.management == Management::Paused);
    assert_eq!(
        core.get(&other, &[]).await.unwrap_err().code,
        RpcError::NOT_MANAGED
    );
    let file = paths.devices_dir().join("dummy_virtual_DUMMY0001.toml");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("dpi = 400")
    );
    // The rescan does not reopen a paused device.
    core.rescan().await.unwrap();
    assert!(core.host().get_open(&other).await.is_none());

    // Resume: settings applied again.
    core.set_management(&other, Management::Managed)
        .await
        .unwrap();
    let got = core.get(&other, &["pointer.dpi".into()]).await.unwrap();
    assert_eq!(got["pointer.dpi"], json!(400));

    // Unmanage: closed; the settings file stays for later.
    core.set_management(&other, Management::Unmanaged)
        .await
        .unwrap();
    assert!(core.host().get_open(&other).await.is_none());
    assert!(file.exists());

    // A hand edit of [devices] is picked up by a reload.
    std::fs::write(paths.main_config(), "[devices]\nmanaged = []\n").unwrap();
    core.reload_config().await.unwrap();
    assert!(core.host().opened().await.is_empty());
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}

#[tokio::test]
async fn first_start_keeps_configured_devices_managed() {
    use ogm_plugin_api::Management;
    let paths = temp_paths("migrate");
    // Config from before device management: no [devices], one device file.
    std::fs::write(
        paths.main_config(),
        "# my config\n[daemon]\nrescan_interval_s = 5\n",
    )
    .unwrap();
    std::fs::create_dir_all(paths.devices_dir()).unwrap();
    std::fs::write(
        paths.devices_dir().join("dummy_virtual_DUMMY0001.toml"),
        "[pointer]\ndpi = 800\n",
    )
    .unwrap();
    let mut host = PluginHost::new();
    host.register(Arc::new(DummyPlugin::new(2))).unwrap();
    let core = Core::new(
        host,
        CoreOptions {
            paths: paths.clone(),
            mode: "direct".into(),
        },
    );
    core.start().await;
    let list = core.devices().await.unwrap();
    assert_eq!(list[0].management, Management::Unmanaged);
    assert_eq!(list[1].management, Management::Managed);
    let main = std::fs::read_to_string(paths.main_config()).unwrap();
    assert!(main.starts_with("# my config"), "{main}");
    assert!(main.contains("rescan_interval_s = 5"), "{main}");
    assert!(main.contains("[devices]"), "{main}");
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_closes_devices_and_is_bounded() {
    let paths = temp_paths("shutdown");
    let core = core(&paths);
    assert!(core.start().await.is_empty());
    assert_eq!(core.host().opened().await.len(), 1);
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s = stopped.clone();
    core.on_shutdown(move || s.store(true, std::sync::atomic::Ordering::SeqCst));
    // A plugin that never stops.
    core.on_shutdown(move || {
        let _ = rx.recv();
    });
    let client: Arc<dyn Api> = core.clone();

    let start = std::time::Instant::now();
    let warnings = core.shutdown(Duration::from_secs(1)).await;
    assert!(start.elapsed() < Duration::from_millis(1500));
    assert_eq!(warnings, vec!["1 of 2 plugin(s) did not stop in time"]);
    assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));
    assert!(core.host().opened().await.is_empty());
    // Nothing is opened again; a second shutdown does nothing.
    let err = client.get(&dev(), &[]).await.unwrap_err();
    assert_eq!(err.code, RpcError::UNSUPPORTED);
    assert!(core.host().opened().await.is_empty());
    assert!(core.shutdown(Duration::from_secs(1)).await.is_empty());
    drop(tx);
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}
