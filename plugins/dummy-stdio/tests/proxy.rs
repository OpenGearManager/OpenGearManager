// SPDX-License-Identifier: MIT
//! The proxy library and its executable, installed side by side, loaded by the host like any
//! plugin library: the plugin runs in the executable; the process stops with the host, and a
//! process that dies or cannot start gives errors, not hangs.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ogm_core::PluginsConfig;
use ogm_plugin_api::{PluginTransport, Values};
use ogm_plugin_host::PluginHost;
use ogm_plugins::{HostOptions, PluginFolder};
use serde_json::json;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ogm-proxy-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A plugin folder with a copy of the proxy library and, if `with_executable`, the
/// executable next to it. Returns the library file.
fn install(plugins: &Path, tag: &str, with_executable: bool) -> PathBuf {
    let library = ogm_plugins::testing::plugin_library_copy("ogm-plugin-dummy-stdio", plugins, tag);
    if with_executable {
        let exe = format!("ogm-dummy-stdio{}", std::env::consts::EXE_SUFFIX);
        std::fs::copy(env!("CARGO_BIN_EXE_ogm-dummy-stdio"), plugins.join(exe)).unwrap();
    }
    library
}

fn config(devices: u32, pid_file: &Path) -> PluginsConfig {
    let mut cfg = PluginsConfig::default();
    cfg.config.insert(
        ogm_plugin_dummy_stdio::PLUGIN_ID.into(),
        json!({ "devices": devices, "pid_file": pid_file }),
    );
    cfg
}

async fn host(cfg: &PluginsConfig, dir: &Path) -> (PluginHost, Vec<String>) {
    let opts = HostOptions {
        data_dir: Some(dir.join("data")),
        config_dir: Some(dir.join("config")),
        folders: Some(vec![PluginFolder::new(dir.join("plugins"))]),
    };
    ogm_plugins::build_host_with(cfg, &opts).await
}

#[cfg(unix)]
fn running(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_in_an_executable() {
    let dir = temp("exe");
    let library = install(&dir.join("plugins"), "exe", true);
    let pid_file = dir.join("pid");
    let (host, warnings) = host(&config(2, &pid_file), &dir).await;
    assert!(warnings.is_empty(), "{warnings:?}");

    // Listed as the library it was loaded from, with the executable's manifest.
    let (manifest, source) = host.sources().find(|(m, _)| m.id == "dummy-stdio").unwrap();
    assert_eq!(source.transport, PluginTransport::Library);
    assert_eq!(source.path.as_deref(), Some(library.as_path()));
    assert_eq!(manifest.name, "Dummy (own process)");

    // The config reached the executable through the proxy.
    let devices = host.discover().await;
    assert_eq!(devices.len(), 2, "{devices:?}");
    assert_eq!(devices[0].id.as_str(), "dummy-stdio:virtual:DUMMY0000");
    let dev = host.open(&devices[1].id).await.unwrap();
    let mut v = Values::new();
    v.insert("lighting.mode".into(), json!("breathing"));
    dev.apply(&v).await.unwrap();
    let got = dev.get(&["lighting.mode".into()]).await.unwrap();
    assert_eq!(got["lighting.mode"], json!("breathing"));
    // A large message (an image) both ways.
    let image = format!("data:image/png;base64,{}", "A".repeat(200_000));
    let mut v = Values::new();
    v.insert("controls.icon".into(), json!(image));
    let report = dev.apply(&v).await.unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    // The executable made the device's data folder in the host's plugin data folder.
    assert!(
        dir.join("data/plugin-data/dummy-stdio/dummy-stdio_virtual_DUMMY0001")
            .is_dir()
    );

    // Stopping the host stops the process.
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let start = Instant::now();
    drop((dev, host));
    assert!(start.elapsed() < Duration::from_secs(10));
    #[cfg(unix)]
    {
        for _ in 0..100 {
            if !running(&pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!running(&pid), "the plugin process {pid} still runs");
    }
    let _ = pid;
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_process_dies() {
    let dir = temp("dies");
    install(&dir.join("plugins"), "dies", true);
    let pid_file = dir.join("pid");
    let (host, warnings) = host(&config(1, &pid_file), &dir).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    let devices = host.discover().await;
    let dev = host.open(&devices[0].id).await.unwrap();

    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status()
        .unwrap();
    assert!(killed.success());
    // Calls fail (the plugin is disconnected) instead of waiting forever.
    let err = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match dev.get(&[]).await {
                Err(e) => return e,
                Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .expect("calls fail once the process is gone");
    assert!(
        matches!(
            err,
            ogm_plugin_host::HostError::Plugin(ogm_plugin_api::PluginError::Disconnected)
        ),
        "{err:?}"
    );
    let rescan = tokio::time::timeout(Duration::from_secs(5), host.discover()).await;
    assert!(rescan.is_ok(), "discovery does not hang");

    let start = Instant::now();
    drop((dev, host));
    assert!(start.elapsed() < Duration::from_secs(10));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_executable_is_missing() {
    let dir = temp("missing");
    install(&dir.join("plugins"), "missing", false);
    let (host, warnings) = host(&config(1, &dir.join("pid")), &dir).await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("plugin `dummy-stdio` failed to start")
            && warnings[0].contains("cannot start"),
        "{warnings:?}"
    );
    assert!(host.manifests().all(|m| m.id != "dummy-stdio"));
    std::fs::remove_dir_all(&dir).ok();
}

/// A program's core shut down while a client still holds it: the plugin's process is gone
/// when the shutdown returns.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_stops_the_process() {
    let dir = temp("shutdown");
    install(&dir.join("plugins"), "shutdown", true);
    let pid_file = dir.join("pid");
    let paths = ogm_platform::Paths {
        config_dir: dir.join("config"),
        data_dir: dir.join("data"),
        runtime_dir: dir.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        format!(
            "[plugins.config.dummy-stdio]\ndevices = 1\npid_file = {:?}\n\
             [devices]\nmanaged = [\"dummy-stdio:virtual:DUMMY0000\"]\n",
            pid_file.display().to_string()
        ),
    )
    .unwrap();
    let folders = vec![PluginFolder::new(dir.join("plugins"))];
    let (core, warnings) = ogm_daemon::build_core_with_plugins(&paths, "direct", Some(folders))
        .await
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let client: std::sync::Arc<dyn ogm_protocol::api::Api> = core.clone();
    assert!(client.devices().await.unwrap()[0].open);
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    assert!(running(&pid));

    let start = Instant::now();
    let warnings = core.shutdown(ogm_daemon::SHUTDOWN_TIMEOUT).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    assert!(!running(&pid), "the plugin process {pid} still runs");
    drop((client, core));
    std::fs::remove_dir_all(&dir).ok();
}
