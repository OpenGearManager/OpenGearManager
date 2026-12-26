// SPDX-License-Identifier: MIT
//! An extension that changes the device through its API from within `apply` and `opened`
//! (the core is waiting for it there): linked in, and behind the plugin protocol as in a
//! library. Nothing hangs, and the device and its config file end up with the change made
//! last.

mod common;

use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use common::temp_paths;
use ogm_core::{Core, CoreOptions, Extension};
use ogm_platform::Paths;
use ogm_plugin_api::schema::{Group, Kind, Setting};
use ogm_plugin_api::{ApplyReport, DeviceDescriptor, DeviceId, DeviceInfo, Values};
use ogm_plugin_dummy::DummyPlugin;
use ogm_plugin_host::PluginHost;
use ogm_protocol::api::Api;
use serde_json::{Value, json};

const NESTED_DPI: &str = "nested.dpi";

/// Mirrors `nested.dpi` to the driver's `pointer.dpi` through the API, from within `apply`,
/// and sets `pointer.dpi` to 1200 from within `opened`.
#[derive(Default)]
struct Nested {
    api: OnceLock<Weak<dyn Api>>,
    values: Mutex<Values>,
}

impl Nested {
    fn api(&self) -> Arc<dyn Api> {
        self.api.get().and_then(Weak::upgrade).expect("started")
    }
}

#[async_trait]
impl Extension for Nested {
    fn id(&self) -> &str {
        "nested"
    }

    async fn groups(&self, _: &DeviceInfo, driver: &DeviceDescriptor) -> Vec<Group> {
        if driver.setting("pointer.dpi").is_none() {
            return vec![];
        }
        vec![Group::new("nested", "Nested").setting(Setting::new(
            "dpi",
            "DPI",
            Kind::int(100, 25600),
        ))]
    }

    async fn apply(&self, info: &DeviceInfo, _: &DeviceDescriptor, values: &Values) -> ApplyReport {
        let mut report = ApplyReport::default();
        if let Some(dpi) = values.get(NESTED_DPI) {
            let mut change = Values::new();
            change.insert("pointer.dpi".into(), dpi.clone());
            // The core waits for this `apply` meanwhile.
            let r = self.api().set(&info.id, &change, true).await.unwrap();
            assert_eq!(r.applied, vec!["pointer.dpi".to_string()]);
            self.values.lock().unwrap().extend(values.clone());
            report.applied.push(NESTED_DPI.into());
        }
        report
    }

    async fn get(&self, _: &DeviceId) -> Values {
        self.values.lock().unwrap().clone()
    }

    async fn opened(&self, info: &DeviceInfo, _: &DeviceDescriptor) {
        let mut change = Values::new();
        change.insert("pointer.dpi".into(), json!(1200));
        self.api().set(&info.id, &change, true).await.unwrap();
    }

    async fn start(&self, api: Weak<dyn Api>) {
        let _ = self.api.set(api);
    }
}

fn core(paths: &Paths, extension: Arc<dyn Extension>) -> Arc<Core> {
    let mut host = PluginHost::new();
    host.register(Arc::new(DummyPlugin::new(1))).unwrap();
    let opts = CoreOptions {
        paths: paths.clone(),
        mode: "test".into(),
    };
    Core::with_extensions(host, opts, vec![extension])
}

fn dev() -> DeviceId {
    DeviceId::from_raw("dummy:virtual:DUMMY0000")
}

/// Fails instead of hanging.
async fn soon<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), f)
        .await
        .unwrap_or_else(|_| panic!("{what} hangs"))
}

async fn dpi(core: &Core) -> Value {
    core.get(&dev(), &["pointer.dpi".into()]).await.unwrap()["pointer.dpi"].clone()
}

fn file(paths: &Paths) -> String {
    std::fs::read_to_string(paths.devices_dir().join("dummy_virtual_DUMMY0000.toml"))
        .unwrap_or_default()
}

async fn nested_changes(name: &str, extension: impl AsyncFn() -> Arc<dyn Extension>) {
    let paths = temp_paths(&format!("nested-{name}"), "dummy:virtual:DUMMY0000");
    let core = core(&paths, extension().await);
    // `opened` changes the device while the core opens it.
    let warnings = soon("start", core.start()).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(dpi(&core).await, json!(1200));
    assert!(file(&paths).contains("dpi = 1200"), "{}", file(&paths));

    // `apply` changes the driver's setting while the core waits for it; the driver's part
    // of the same change was applied before, so the extension's wins, on the device and in
    // the file.
    for (i, value) in [800, 3200, 400, 1600].into_iter().enumerate() {
        let mut v = Values::new();
        v.insert(NESTED_DPI.into(), json!(value));
        v.insert("pointer.dpi".into(), json!(100 + 50 * i));
        let report = soon("set", core.set(&dev(), &v, true)).await.unwrap();
        assert!(report.failed.is_empty(), "{report:?}");
        assert_eq!(dpi(&core).await, json!(value));
        let text = file(&paths);
        assert!(text.contains(&format!("dpi = {value}\n")), "{text}");
        assert!(
            !text.contains(&format!("dpi = {}\n", 100 + 50 * i)),
            "{text}"
        );
    }

    // A reload applies the extension's setting from the file; the nested change is saved.
    let text = file(&paths).replace("[nested]\ndpi = 1600", "[nested]\ndpi = 2400");
    std::fs::write(
        paths.devices_dir().join("dummy_virtual_DUMMY0000.toml"),
        text,
    )
    .unwrap();
    let warnings = soon("reload", core.reload_config()).await.unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(dpi(&core).await, json!(2400));
    assert!(
        file(&paths).contains("[pointer]\ndpi = 2400"),
        "{}",
        file(&paths)
    );

    // Concurrent changes from clients and the extension: never stuck, and the file agrees
    // with the device afterwards.
    let sets = (0..20).map(|i| {
        let core = core.clone();
        async move {
            let mut v = Values::new();
            let key = if i % 2 == 0 {
                NESTED_DPI
            } else {
                "pointer.dpi"
            };
            v.insert(key.into(), json!(200 + 100 * i));
            core.set(&dev(), &v, true).await.unwrap();
        }
    });
    soon("concurrent sets", futures_join(sets)).await;
    let now = dpi(&core).await;
    assert!(
        file(&paths).contains(&format!("[pointer]\ndpi = {now}\n")),
        "{now}: {}",
        file(&paths)
    );
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}

async fn futures_join(
    futures: impl Iterator<Item = impl std::future::Future<Output = ()> + Send + 'static>,
) {
    let tasks: Vec<_> = futures.map(tokio::spawn).collect();
    for t in tasks {
        t.await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_extension_changes_the_device_from_apply() {
    nested_changes("linked", async || {
        Arc::new(Nested::default()) as Arc<dyn Extension>
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_extension_changes_the_device_from_apply() {
    nested_changes("remote", async || {
        common::remote("nested", Arc::new(Nested::default())).await
    })
    .await;
}
