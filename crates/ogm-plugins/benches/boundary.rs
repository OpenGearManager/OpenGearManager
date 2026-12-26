// SPDX-License-Identifier: MIT
//! Cost of the plugin library boundary for a driver: the dummy plugin linked into the program
//! and the same plugin loaded as a library (C ABI, plugin protocol), called through the same
//! `Plugin` / `Device` traits. Not part of `cargo test`; run in a release build:
//!
//! ```text
//! cargo bench -p ogm-plugins --bench boundary --bench boundary_extension
//! ```
//!
//! Prints a Markdown table (median and mean per call).

#[macro_use]
mod common;

use std::sync::Arc;

use ogm_plugin_api::{
    Device, DeviceContext, DeviceDescriptor, DeviceInfo, Event, EventSink, Plugin, PluginContext,
    PluginInit, Values,
};
use ogm_plugin_dummy::DummyPlugin;
use ogm_plugins::Library;
use ogm_protocol::plugin::RemotePlugin;
use serde_json::json;
use tokio::sync::mpsc;

const N: usize = 5_000;

struct Opened {
    device: Box<dyn Device>,
    events: mpsc::UnboundedReceiver<Event>,
}

async fn open(plugin: &dyn Plugin) -> (DeviceInfo, Opened) {
    let ctx = PluginContext {
        events: EventSink::noop(),
        data_dir: None,
    };
    let info = plugin.discover(&ctx).await.unwrap().remove(0);
    let (tx, events) = mpsc::unbounded_channel();
    let ctx = DeviceContext {
        device: info.id.clone(),
        events: EventSink::new(move |e| {
            let _ = tx.send(e);
        }),
        data_dir: None,
    };
    let device = plugin.open(&info, ctx).await.unwrap();
    (info, Opened { device, events })
}

async fn press(o: &mut Opened) {
    o.device
        .invoke("sim.press", json!({ "control": "k1" }))
        .await
        .unwrap();
    for _ in 0..2 {
        o.events.recv().await.unwrap();
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let file = ogm_plugins::testing::plugin_library("ogm-plugin-dummy");
    let library = Library::open(&file).unwrap();
    let remote: Arc<RemotePlugin> = Arc::new(
        library
            .create(PluginInit {
                config: json!({ "devices": 1 }),
                ..Default::default()
            })
            .await
            .unwrap(),
    );
    let linked = DummyPlugin::new(1);
    let (info, mut a) = open(&linked).await;
    let (_, mut b) = open(remote.as_ref()).await;

    println!("dummy plugin, {N} calls per case (image: {} calls)", N / 5);
    common::header();

    let paths = vec!["pointer.dpi".to_string()];
    let x = measure!(N, a.device.get(&paths).await.unwrap());
    let y = measure!(N, b.device.get(&paths).await.unwrap());
    common::row("`get` one value", x, y);

    let mut values = Values::new();
    values.insert("pointer.dpi".into(), json!(800));
    let x = measure!(N, a.device.apply(&values).await.unwrap());
    let y = measure!(N, b.device.apply(&values).await.unwrap());
    common::row("`apply` one value", x, y);
    // `apply` reports the change as an event; drop those.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    while a.events.try_recv().is_ok() {}
    while b.events.try_recv().is_ok() {}

    // `sim.press` sends two input events (down, up) to the host; a run ends when both arrived.
    let x = measure!(N, press(&mut a).await);
    let y = measure!(N, press(&mut b).await);
    common::row("`invoke` + 2 events to the host", x, y);

    let x = measure!(N, std::hint::black_box(a.device.descriptor()));
    let y = measure!(N, {
        let d: DeviceDescriptor = remote
            .peer()
            .call_typed("device.descriptor", json!({ "device": info.id }))
            .await
            .unwrap();
        std::hint::black_box(d)
    });
    common::row("full descriptor", x, y);

    let args = json!({ "control": "k1", "image": common::key_image() });
    let x = measure!(N / 5, a.device.invoke("echo", args.clone()).await.unwrap());
    let y = measure!(N / 5, b.device.invoke("echo", args.clone()).await.unwrap());
    common::row("`invoke` with a 20 KB image (echoed back)", x, y);

    drop((a, b, remote));
}
