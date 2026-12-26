// SPDX-License-Identifier: MIT
//! The dummy plugin as a loadable library, found by the folder scan and driven through the
//! host like any plugin.

use std::path::{Path, PathBuf};

use ogm_core::PluginsConfig;
use ogm_plugin_api::{DeviceInfo, Event, PluginInit, PluginTransport, Value, Values};
use ogm_plugin_host::PluginHost;
use ogm_plugins::testing::dummy_library_copy;
use ogm_plugins::{HostOptions, Library, PluginFolder};
use serde_json::json;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ogm-library-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn dummy_config(devices: u32) -> PluginsConfig {
    let mut cfg = PluginsConfig::default();
    cfg.config
        .insert("dummy".into(), json!({ "devices": devices }));
    cfg
}

async fn host(cfg: &PluginsConfig, data: &Path, folders: &[&Path]) -> (PluginHost, Vec<String>) {
    let opts = HostOptions {
        data_dir: Some(data.to_path_buf()),
        config_dir: Some(data.with_file_name("config")),
        folders: Some(folders.iter().map(|f| PluginFolder::new(*f)).collect()),
    };
    ogm_plugins::build_host_with(cfg, &opts).await
}

/// The devices of the dummy plugin: with cargo features, other plugins are linked in and may
/// find devices of this computer.
async fn dummies(host: &PluginHost) -> Vec<DeviceInfo> {
    let mut devices = host.discover().await;
    devices.retain(|d| d.plugin == "dummy");
    devices
}

#[tokio::test(flavor = "multi_thread")]
async fn dummy_library_end_to_end() {
    let dir = temp("e2e");
    let plugins = dir.join("plugins");
    let file = dummy_library_copy(&plugins, "e2e");
    let data = dir.join("data");
    let (host, warnings) = host(&dummy_config(2), &data, &[&plugins]).await;
    assert!(warnings.is_empty(), "{warnings:?}");

    let (manifest, source) = host.sources().find(|(m, _)| m.id == "dummy").unwrap();
    assert_eq!(source.transport, PluginTransport::Library);
    assert_eq!(source.path.as_deref(), Some(file.as_path()));
    assert!(manifest.is_driver());

    // The config reached the plugin: two devices.
    let mut events = host.subscribe();
    let devices = dummies(&host).await;
    assert_eq!(devices.len(), 2, "{devices:?}");
    let id = &devices[1].id;
    let dev = host.open(id).await.unwrap();
    assert_eq!(dev.descriptor().await, ogm_plugin_dummy::descriptor());
    // The plugin's data directory, from `plugin.init`.
    assert!(
        data.join("plugin-data/dummy/dummy_virtual_DUMMY0001")
            .is_dir()
    );

    let mut changes = Values::new();
    changes.insert("pointer.dpi".into(), json!(3200));
    let report = dev.apply(&changes).await.unwrap();
    assert_eq!(report.applied, vec!["pointer.dpi".to_string()]);
    match events.recv().await.unwrap() {
        Event::SettingsChanged { device, values, .. } => {
            assert_eq!(&device, id);
            assert_eq!(values["pointer.dpi"], json!(3200));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        dev.get(&["pointer.dpi".into()]).await.unwrap()["pointer.dpi"],
        json!(3200)
    );

    dev.invoke("sim.press", json!({"control": "k2"}))
        .await
        .unwrap();
    for phase in ["down", "up"] {
        match events.recv().await.unwrap() {
            Event::Input { event, payload, .. } => {
                assert_eq!(event, "control");
                assert_eq!(payload["control"], json!("k2"));
                assert_eq!(payload["phase"], json!(phase));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(dev.invoke("echo", json!("hi")).await.unwrap(), json!("hi"));
    let state = dev.read_state().await.unwrap();
    assert_eq!(state["read_count"], json!(1));

    host.close(id).await.unwrap();
    assert!(host.opened().await.is_empty());
    drop(host);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn later_folder_wins() {
    let dir = temp("precedence");
    let (a, b) = (dir.join("a"), dir.join("b"));
    dummy_library_copy(&a, "first");
    let second = dummy_library_copy(&b, "second");
    let (host, warnings) = host(&dummy_config(1), &dir.join("data"), &[&a, &b]).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    // Only the dummy plugin counts: a build with `--features static-drivers` links others.
    let sources: Vec<_> = host.sources().filter(|(m, _)| m.id == "dummy").collect();
    assert_eq!(sources.len(), 1, "one plugin per id");
    assert_eq!(sources[0].1.path.as_deref(), Some(second.as_path()));
    assert_eq!(dummies(&host).await.len(), 1);
    drop(host);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn disabled_library_is_not_started() {
    let dir = temp("disabled");
    let plugins = dir.join("plugins");
    let file = dummy_library_copy(&plugins, "disabled");
    let mut cfg = dummy_config(1);
    cfg.disabled.push("dummy".into());
    let (host, warnings) = host(&cfg, &dir.join("data"), &[&plugins]).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!host.manifests().any(|m| m.id == "dummy"));
    assert!(!dir.join("data/plugin-data/dummy").exists());
    // No instance of the library exists: it allows one per process, and one can still be
    // created while the host lives.
    let lib = Library::open(&file).unwrap();
    let plugin = lib.create(Default::default()).await.unwrap();
    drop(plugin);
    drop(host);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn files_that_are_not_plugins_are_warnings() {
    let dir = temp("bogus");
    let plugins = dir.join("plugins");
    dummy_library_copy(&plugins, "bogus");
    let ext = std::env::consts::DLL_EXTENSION;
    let bogus = plugins.join(format!("libogm_plugin_bogus.{ext}"));
    std::fs::write(&bogus, b"this is not a library").unwrap();
    std::fs::write(plugins.join("README.txt"), b"ignored: not a library name").unwrap();
    let (host, warnings) = host(&dummy_config(1), &dir.join("data"), &[&plugins]).await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("libogm_plugin_bogus"), "{warnings:?}");
    assert_eq!(dummies(&host).await.len(), 1, "the real plugin still loads");
    drop(host);
    std::fs::remove_dir_all(&dir).ok();
}

/// A library built with the SDK from before the rename: other names for the file and the
/// entry point, the same table. This one never starts.
#[test]
fn libraries_from_before_the_rename() {
    let dir = temp("former");
    let manifest = serde_json::to_string(&former_manifest()).unwrap();
    let source = dir.join("former.rs");
    let code = format!(
        r##"use std::ffi::c_void;
        #[repr(C)]
        pub struct Table(
            u32, *const u8, usize,
            extern "C" fn(*const c_void) -> *mut c_void,
            extern "C" fn(*mut c_void, *const u8, usize),
            extern "C" fn(*mut c_void),
        );
        unsafe impl Sync for Table {{}}
        extern "C" fn create(_: *const c_void) -> *mut c_void {{ std::ptr::null_mut() }}
        extern "C" fn send(_: *mut c_void, _: *const u8, _: usize) {{}}
        extern "C" fn destroy(_: *mut c_void) {{}}
        const MANIFEST: &str = r#"{manifest}"#;
        static TABLE: Table = Table(
            std::mem::size_of::<Table>() as u32, MANIFEST.as_ptr(), MANIFEST.len(),
            create, send, destroy,
        );
        #[unsafe(no_mangle)]
        pub extern "C" fn opm_plugin_v1() -> *const Table {{ &TABLE }}"##
    );
    std::fs::write(&source, code).unwrap();
    let name = ogm_plugins::testing::library_file_name("opm_plugin_former");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let built = std::process::Command::new(rustc)
        .args([
            "--edition=2024",
            "--crate-type=cdylib",
            "--crate-name=former",
            "-o",
        ])
        .arg(dir.join(&name))
        .arg(&source)
        .status()
        .unwrap();
    assert!(built.success());
    // Also where only files with the right prefix count.
    let folder = PluginFolder {
        path: dir.clone(),
        prefixed_only: true,
    };
    let (libraries, warnings) = ogm_plugins::scan(&[folder]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(libraries.len(), 1);
    assert_eq!(libraries[0].manifest().id, "former");
    assert!(libraries[0].path().ends_with(&name));
    std::fs::remove_dir_all(&dir).ok();
}

fn former_manifest() -> ogm_plugin_api::PluginManifest {
    use ogm_plugin_api::Plugin;
    let mut manifest = ogm_plugin_dummy::DummyPlugin::default().manifest();
    manifest.id = "former".into();
    manifest
}

#[tokio::test(flavor = "multi_thread")]
async fn one_instance_per_library() {
    let dir = temp("instance");
    let file = dummy_library_copy(&dir, "instance");
    let lib = Library::open(&file).unwrap();
    assert_eq!(lib.manifest().id, "dummy");
    let first = lib
        .create(PluginInit {
            config: json!({"devices": 1}),
            ..Default::default()
        })
        .await
        .unwrap();
    let again = Library::open(&file).unwrap();
    assert!(again.create(Default::default()).await.is_err());
    // Stopping the first frees the library for a new instance.
    drop(first);
    let second = again.create(Default::default()).await.unwrap();
    drop(second);
    std::fs::remove_dir_all(&dir).ok();
}

/// The dummy library's first device, opened through the protocol directly (no host, so
/// actions outside the descriptor reach the plugin).
async fn remote_device(
    tag: &str,
) -> (
    PathBuf,
    ogm_protocol::plugin::RemotePlugin,
    Box<dyn ogm_plugin_api::Device>,
) {
    use ogm_plugin_api::{DeviceContext, EventSink, Plugin, PluginContext};
    let dir = temp(tag);
    let lib = Library::open(&dummy_library_copy(&dir, tag)).unwrap();
    let plugin = lib
        .create(PluginInit {
            config: json!({"devices": 1}),
            ..Default::default()
        })
        .await
        .unwrap();
    let ctx = PluginContext {
        events: EventSink::noop(),
        data_dir: None,
    };
    let info = plugin.discover(&ctx).await.unwrap().remove(0);
    let ctx = DeviceContext {
        device: info.id.clone(),
        events: EventSink::noop(),
        data_dir: None,
    };
    let device = plugin.open(&info, ctx).await.unwrap();
    (dir, plugin, device)
}

#[tokio::test(flavor = "multi_thread")]
async fn handlers_run_on_the_callers_thread_until_they_wait() {
    let (dir, plugin, device) = remote_device("inline").await;
    // A handler that does not wait answers on this thread: no switch to the plugin's.
    let thread = device.invoke("thread", Value::Null).await.unwrap();
    assert_ne!(thread, json!("ogm-dummy"), "ran on the plugin's runtime");
    // The plugin's runtime works from the first poll on this thread, and the handler goes
    // on there after its first wait: tasks, timers, blocking tasks, locks.
    for _ in 0..20 {
        let probe = device.invoke("runtime_probe", Value::Null).await.unwrap();
        assert_ne!(probe["before"], json!("ogm-dummy"), "{probe}");
        assert_eq!(probe["after"], json!("ogm-dummy"), "{probe}");
        assert_eq!(probe["spawned"], json!("ogm-dummy"), "{probe}");
        assert_eq!(probe["blocking"], json!("ogm-dummy"), "{probe}");
        assert_eq!(probe["locked"], json!(1), "{probe}");
    }
    drop(device);
    drop(plugin);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_waits_for_calls_in_progress() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Calls on several threads, some answered inline, some on the plugin's runtime, while
    // the plugin is stopped: each ends (answered or failed), none hangs or crashes.
    for round in 0..5 {
        let (dir, plugin, device) = remote_device(&format!("stop{round}")).await;
        let device: std::sync::Arc<dyn ogm_plugin_api::Device> = device.into();
        let answered: std::sync::Arc<[AtomicUsize; 8]> = Default::default();
        let calls: Vec<_> = (0..8)
            .map(|i| {
                let (device, answered) = (device.clone(), answered.clone());
                tokio::spawn(async move {
                    loop {
                        let r = if i % 2 == 0 {
                            device.get(&["pointer.dpi".into()]).await.map(|_| ())
                        } else {
                            device
                                .invoke("runtime_probe", Value::Null)
                                .await
                                .map(|_| ())
                        };
                        match r {
                            Ok(()) => answered[i].fetch_add(1, Ordering::Relaxed),
                            Err(_) => return,
                        };
                        // Calls answered inline never wait: leave the other callers a thread.
                        tokio::task::yield_now().await;
                    }
                })
            })
            .collect();
        // Stop once every caller got an answer (a probe takes a while on a busy machine);
        // they all go on calling meanwhile.
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while answered.iter().any(|n| n.load(Ordering::Relaxed) == 0) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("every caller is answered while the plugin runs");
        let stopping = tokio::task::spawn_blocking(move || drop(plugin));
        tokio::time::timeout(std::time::Duration::from_secs(15), stopping)
            .await
            .expect("stopped in time")
            .unwrap();
        for call in calls {
            tokio::time::timeout(std::time::Duration::from_secs(5), call)
                .await
                .expect("calls end once the plugin is stopped")
                .unwrap();
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_may_be_dropped_from_its_own_event() {
    // The host handles a device event on the thread the plugin calls it from, inside the
    // plugin's `send` (an action that emits input) and `message`. A handler there that drops
    // the last reference to the plugin cannot wait for the plugin to stop (the plugin is
    // still in that call): it is stopped on a thread of its own, after the call returns.
    use std::sync::{Arc, Mutex};

    use ogm_plugin_api::{DeviceContext, EventSink, Plugin, PluginContext};
    use ogm_protocol::plugin::RemotePlugin;

    let dir = temp("self-drop");
    let file = dummy_library_copy(&dir, "self-drop");
    let lib = Library::open(&file).unwrap();
    let plugin = Arc::new(
        lib.create(PluginInit {
            config: json!({"devices": 1}),
            ..Default::default()
        })
        .await
        .unwrap(),
    );
    let ctx = PluginContext {
        events: EventSink::noop(),
        data_dir: None,
    };
    let info = plugin.discover(&ctx).await.unwrap().remove(0);
    // The only strong reference, taken by the first event.
    let holder: Arc<Mutex<Option<Arc<RemotePlugin>>>> = Arc::new(Mutex::new(None));
    let dropped_on = Arc::new(Mutex::new(None));
    let events = {
        let (holder, dropped_on) = (holder.clone(), dropped_on.clone());
        EventSink::new(move |event| {
            if let Event::Input { .. } = event {
                let last = holder.lock().unwrap().take();
                if let Some(last) = last {
                    *dropped_on.lock().unwrap() = Some(std::thread::current().id());
                    drop(last);
                }
            }
        })
    };
    let ctx = DeviceContext {
        device: info.id.clone(),
        events,
        data_dir: None,
    };
    let device = plugin.open(&info, ctx).await.unwrap();
    let weak = Arc::downgrade(&plugin);
    *holder.lock().unwrap() = Some(plugin);

    // Answered or not (the plugin is stopping), the call returns.
    let call = device.invoke("sim.press", json!({"control": "k1"}));
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), call)
        .await
        .expect("the call returns");
    assert!(
        dropped_on.lock().unwrap().is_some(),
        "the event dropped the plugin"
    );
    assert!(weak.upgrade().is_none());
    // The instance is destroyed: the library allows a new one.
    let again = Library::open(&file).unwrap();
    let mut created = None;
    for _ in 0..200 {
        if let Ok(p) = again.create(Default::default()).await {
            created = Some(p);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(created.is_some(), "the instance was destroyed");
    drop(created);
    drop(device);
    std::fs::remove_dir_all(&dir).ok();
}
