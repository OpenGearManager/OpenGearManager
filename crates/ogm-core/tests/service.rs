// SPDX-License-Identifier: MIT
//! `Service`: for clients, not for plugins.

mod common;

use std::sync::{Arc, OnceLock, Weak};

use async_trait::async_trait;
use ogm_core::{Core, CoreOptions, CoreParts, Extension, Service};
use ogm_plugin_api::schema::{DeviceDescriptor, Group};
use ogm_plugin_api::{ApplyReport, DeviceId, DeviceInfo, Value, Values};
use ogm_plugin_host::PluginHost;
use ogm_protocol::api::{Api, ApiResult};
use ogm_protocol::rpc::RpcError;
use serde_json::json;

struct Echo;

#[async_trait]
impl Service for Echo {
    fn name(&self) -> &str {
        "ogm.echo"
    }

    async fn call(&self, method: &str, params: Value) -> ApiResult<Value> {
        Ok(json!([method, params]))
    }
}

/// A plugin that keeps the API it gets.
#[derive(Default)]
struct Nosy(OnceLock<Weak<dyn Api>>);

#[async_trait]
impl Extension for Nosy {
    fn id(&self) -> &str {
        "nosy"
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

    async fn start(&self, api: Weak<dyn Api>) {
        let _ = self.0.set(api);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_reach_services_and_plugins_do_not() {
    let nosy = Arc::new(Nosy::default());
    // The same behind a library.
    let far = Arc::new(Nosy::default());
    let core = Core::with_parts(
        PluginHost::new(),
        CoreOptions {
            paths: common::temp_paths("service", "x:1"),
            mode: "test".into(),
        },
        CoreParts {
            extensions: vec![nosy.clone(), common::remote("far", far.clone()).await],
            services: vec![Arc::new(Echo)],
            ..CoreParts::default()
        },
    );
    core.start().await;
    let answer = core.extension_call("ogm.echo", "hi", json!(1)).await;
    assert_eq!(answer.unwrap(), json!(["hi", 1]));
    assert!(
        core.extension_call("ogm.none", "hi", json!(1))
            .await
            .is_err()
    );

    for plugin in [nosy, far] {
        let api = plugin.0.get().unwrap().upgrade().unwrap();
        let refused = api.extension_call("ogm.echo", "hi", json!(1)).await;
        assert_eq!(refused.unwrap_err().code, RpcError::PERMISSION_DENIED);
    }
}
