// SPDX-License-Identifier: MIT
//! The core asks an extension for its groups once per driver descriptor, and again when
//! the driver's descriptor changes, the device is opened again or the extension says its
//! groups changed (linked in, and behind the plugin protocol); clients hear of each change.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use common::temp_paths;
use ogm_core::{Core, CoreOptions, Extension, GroupsChanged};
use ogm_plugin_api::schema::{DeviceClass, Group, Kind, Setting};
use ogm_plugin_api::{
    API_VERSION, ApplyReport, Connection, Device, DeviceContext, DeviceDescriptor, DeviceId,
    DeviceInfo, Event, Management, Plugin, PluginContext, PluginError, PluginManifest, Value,
    Values,
};
use ogm_plugin_host::PluginHost;
use ogm_protocol::api::Api;
use serde_json::json;
use tokio::sync::mpsc;

/// A driver with one device whose descriptor grows a group on the action `grow`.
struct Growing;

fn info() -> DeviceInfo {
    DeviceInfo {
        id: DeviceId::new("growing", "g", "1"),
        plugin: "growing".into(),
        model: "g".into(),
        name: "G".into(),
        vendor: "V".into(),
        class: DeviceClass::Other,
        serial: None,
        connection: Connection::Virtual,
    }
}

fn descriptor(groups: usize) -> DeviceDescriptor {
    let mut d = DeviceDescriptor::default();
    for i in 0..groups {
        d.groups.push(
            Group::new(format!("g{i}"), "G")
                .setting(Setting::new("on", "On", Kind::Bool).default_value(false)),
        );
    }
    d.actions
        .push(ogm_plugin_api::schema::Action::new("grow", "Grow"));
    d
}

#[async_trait]
impl Plugin for Growing {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            id: "growing".into(),
            name: "Growing".into(),
            version: "1".into(),
            license: "MIT".into(),
            description: String::new(),
            platforms: vec![],
            usb_ids: vec![],
            api_version: API_VERSION,
            kinds: vec![],
        }
    }

    async fn discover(&self, _: &PluginContext) -> ogm_plugin_api::Result<Vec<DeviceInfo>> {
        Ok(vec![info()])
    }

    async fn open(
        &self,
        _: &DeviceInfo,
        ctx: DeviceContext,
    ) -> ogm_plugin_api::Result<Box<dyn Device>> {
        Ok(Box::new(GrowingDevice {
            info: info(),
            groups: Mutex::new(1),
            ctx,
        }))
    }
}

struct GrowingDevice {
    info: DeviceInfo,
    groups: Mutex<usize>,
    ctx: DeviceContext,
}

#[async_trait]
impl Device for GrowingDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn descriptor(&self) -> DeviceDescriptor {
        descriptor(*self.groups.lock().unwrap())
    }

    async fn get(&self, _: &[String]) -> ogm_plugin_api::Result<Values> {
        Ok(Values::new())
    }

    async fn apply(&self, changes: &Values) -> ogm_plugin_api::Result<ApplyReport> {
        Ok(ApplyReport {
            applied: changes.keys().cloned().collect(),
            ..Default::default()
        })
    }

    async fn invoke(&self, action: &str, _: Value) -> ogm_plugin_api::Result<Value> {
        match action {
            "grow" => {
                *self.groups.lock().unwrap() += 1;
                self.ctx.emit_descriptor_changed();
                Ok(Value::Null)
            }
            other => Err(PluginError::UnknownAction(other.into())),
        }
    }

    async fn read_state(&self) -> ogm_plugin_api::Result<Values> {
        Ok(Values::new())
    }
}

/// Counts how often it is asked for groups; its one group's label is its version.
#[derive(Default)]
struct Counting {
    asked: AtomicUsize,
    version: AtomicUsize,
    changed: OnceLock<GroupsChanged>,
}

impl Counting {
    /// A new version of the groups, announced.
    fn bump(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
        self.changed.get().expect("watched").all();
    }
}

#[async_trait]
impl Extension for Counting {
    fn id(&self) -> &str {
        "counting"
    }

    async fn groups(&self, _: &DeviceInfo, driver: &DeviceDescriptor) -> Vec<Group> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let label = format!(
            "v{} of {}",
            self.version.load(Ordering::SeqCst),
            driver.groups.len()
        );
        vec![
            Group::new("counting", label)
                .setting(Setting::new("x", "X", Kind::Bool).default_value(false)),
        ]
    }

    async fn apply(&self, _: &DeviceInfo, _: &DeviceDescriptor, values: &Values) -> ApplyReport {
        ApplyReport {
            applied: values.keys().cloned().collect(),
            ..Default::default()
        }
    }

    async fn get(&self, _: &DeviceId) -> Values {
        Values::new()
    }

    fn watch_groups(&self, changed: GroupsChanged) {
        let _ = self.changed.set(changed);
    }
}

async fn label(core: &Core) -> String {
    let d = core.describe(&info().id).await.unwrap();
    let g = d.groups.iter().find(|g| g.key == "counting").unwrap();
    serde_json::to_value(&g.label)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

/// The next `DescriptorChanged` of the device.
async fn descriptor_changed(events: &mut mpsc::UnboundedReceiver<Event>) {
    let wait = async {
        loop {
            if let Some(Event::DescriptorChanged { device }) = events.recv().await
                && device == info().id
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("DescriptorChanged");
}

async fn cached_groups(name: &str, remote: bool) {
    let counting = Arc::new(Counting::default());
    let ext: Arc<dyn Extension> = if remote {
        common::remote("counting", counting.clone()).await
    } else {
        counting.clone()
    };
    let paths = temp_paths(&format!("groups-{name}"), info().id.as_str());
    let mut host = PluginHost::new();
    host.register(Arc::new(Growing)).unwrap();
    let opts = CoreOptions {
        paths: paths.clone(),
        mode: "test".into(),
    };
    let core = Core::with_extensions(host, opts, vec![ext]);
    let mut events = core.subscribe().await.unwrap();
    assert!(core.start().await.is_empty());
    let asked = || counting.asked.load(Ordering::SeqCst);
    let after_start = asked();
    assert_eq!(after_start, 1, "once while opening");

    // Describing, reading and changing the device use the groups they have.
    let mut v = Values::new();
    v.insert("counting.x".into(), json!(true));
    v.insert("g0.on".into(), json!(true));
    for _ in 0..10 {
        assert_eq!(label(&core).await, "v0 of 1");
        core.get(&info().id, &[]).await.unwrap();
        core.set(&info().id, &v, true).await.unwrap();
    }
    assert_eq!(asked(), after_start);

    // The driver's descriptor changes: asked again, with the new one.
    core.action(&info().id, "grow", Value::Null).await.unwrap();
    descriptor_changed(&mut events).await;
    assert_eq!(label(&core).await, "v0 of 2");
    assert_eq!(asked(), after_start + 1);

    // The extension's groups change: clients hear of it, and the core asks again.
    counting.bump();
    descriptor_changed(&mut events).await;
    assert_eq!(label(&core).await, "v1 of 2");
    assert_eq!(asked(), after_start + 2);

    // Closed and opened again: asked again (the driver starts with one group again).
    core.set_management(&info().id, Management::Unmanaged)
        .await
        .unwrap();
    core.set_management(&info().id, Management::Managed)
        .await
        .unwrap();
    assert_eq!(asked(), after_start + 3);
    assert_eq!(label(&core).await, "v1 of 1");
    assert_eq!(asked(), after_start + 3);
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_extension_groups_are_cached() {
    cached_groups("linked", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_extension_groups_are_cached() {
    cached_groups("remote", true).await;
}

/// A client that hears of a new descriptor and describes the device at once gets the new
/// one, not the one from before the change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn descriptor_is_current_when_clients_hear_of_it() {
    let paths = temp_paths("groups-current", info().id.as_str());
    let mut host = PluginHost::new();
    host.register(Arc::new(Growing)).unwrap();
    let opts = CoreOptions {
        paths: paths.clone(),
        mode: "test".into(),
    };
    let core = Core::with_extensions(host, opts, vec![Arc::new(Counting::default())]);
    let mut events = core.subscribe().await.unwrap();
    assert!(core.start().await.is_empty());
    for groups in 2..=200 {
        core.action(&info().id, "grow", Value::Null).await.unwrap();
        descriptor_changed(&mut events).await;
        let d = core.describe(&info().id).await.unwrap();
        // The driver's groups, the extension's one, and the extension saw the new driver
        // descriptor.
        assert_eq!(d.groups.len(), groups + 1, "after growing to {groups}");
        assert_eq!(label(&core).await, format!("v0 of {groups}"));
    }
    std::fs::remove_dir_all(paths.config_dir.parent().unwrap()).ok();
}
