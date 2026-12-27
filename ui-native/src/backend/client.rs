// SPDX-License-Identifier: MIT
//! The client API with types, over any [`Backend`]. One method per call of
//! `ogm_protocol::api`; the mixer has a client of its own.

use std::collections::BTreeMap;
use std::rc::Rc;

use futures::FutureExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use futures::future::LocalBoxFuture;
use ogm_plugin_api::{ApplyReport, DeviceDescriptor, DeviceId, Management, Value, Values};
use ogm_protocol::actions::{ActionsDocument, AutolinkProposal, AutolinkRequest, ProviderTypes};
use ogm_protocol::api::{
    ActionParams, ActionsPageParams, ActionsSetParams, DeviceParams, DeviceSummary,
    ExtensionCallParams, GetParams, ManageParams, PluginInfo, SetParams, Status,
};
use ogm_protocol::rpc::RpcError;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::mixer::MixerClient;
use super::plugins::PluginsClient;
use super::{Backend, Update};

/// A call on its way. It is sent when it is made, not when it is awaited; dropping this only
/// drops the answer.
pub type Call<R> = LocalBoxFuture<'static, Result<R, RpcError>>;

#[derive(Clone)]
pub struct Client(Rc<dyn Backend>);

impl Client {
    pub fn new(backend: Rc<dyn Backend>) -> Self {
        Self(backend)
    }

    pub fn updates(&self) -> UnboundedReceiver<Update> {
        self.0.updates()
    }

    pub fn can_log_out(&self) -> bool {
        self.0.can_log_out()
    }

    pub fn log_out(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        self.0.log_out()
    }

    pub fn can_start_service(&self) -> bool {
        self.0.can_start_service()
    }

    pub fn start_service(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        self.0.start_service()
    }

    fn call<R: DeserializeOwned + 'static>(&self, method: &str, params: impl Serialize) -> Call<R> {
        let call = serde_json::to_value(params).map(|p| self.0.call(method, p));
        async move {
            let value = call.map_err(RpcError::invalid_params)?.await?;
            serde_json::from_value(value).map_err(|e| RpcError::internal(e.to_string()))
        }
        .boxed_local()
    }

    pub fn status(&self) -> Call<Status> {
        self.call("status", ())
    }

    pub fn plugins(&self) -> Call<Vec<PluginInfo>> {
        self.call("plugins.list", ())
    }

    // ---- devices

    pub fn devices(&self) -> Call<Vec<DeviceSummary>> {
        self.call("devices.list", ())
    }

    pub fn rescan(&self) -> Call<Vec<DeviceSummary>> {
        self.call("devices.rescan", ())
    }

    /// Manage, pause, resume (= manage) or stop managing a device. Privileged.
    pub fn set_management(&self, device: DeviceId, management: Management) -> Call<DeviceSummary> {
        self.call("device.manage", ManageParams { device, management })
    }

    /// Fails with `NOT_MANAGED` for a device that is not managed or paused, as do the calls
    /// below.
    pub fn describe(&self, device: DeviceId) -> Call<DeviceDescriptor> {
        self.call("device.describe", DeviceParams { device })
    }

    /// All settings of a device.
    pub fn get(&self, device: DeviceId) -> Call<Values> {
        self.get_paths(device, Vec::new())
    }

    /// Some settings; no paths: all of them.
    pub fn get_paths(&self, device: DeviceId, paths: Vec<String>) -> Call<Values> {
        self.call("device.get", GetParams { device, paths })
    }

    /// Applies settings and saves them. What is wrong with which one: [`errors_by_path`].
    pub fn set(&self, device: DeviceId, values: Values) -> Call<ApplyReport> {
        let save = true;
        self.call(
            "device.set",
            SetParams {
                device,
                values,
                save,
            },
        )
    }

    /// Performs an action of the device. Without arguments: `Value::Null`.
    pub fn action(&self, device: DeviceId, action: &str, args: Value) -> Call<Value> {
        let action = action.to_owned();
        self.call(
            "device.action",
            ActionParams {
                device,
                action,
                args,
            },
        )
    }

    pub fn state(&self, device: DeviceId) -> Call<Values> {
        self.call("device.state", DeviceParams { device })
    }

    /// Reads the configuration files again and applies them. Returns warnings.
    pub fn reload_config(&self) -> Call<Vec<String>> {
        self.call("config.reload", ())
    }

    // ---- actions

    /// The action types of every loaded provider.
    pub fn actions_types(&self) -> Call<Vec<ProviderTypes>> {
        self.call("actions.types", ())
    }

    pub fn actions_get(&self) -> Call<ActionsDocument> {
        self.call("actions.get", ())
    }

    /// Replaces the whole document. Privileged.
    pub fn actions_set(&self, document: ActionsDocument) -> Call<()> {
        self.call("actions.set", ActionsSetParams { document })
    }

    /// Instance and links for dropping an action on a control. Changes nothing.
    pub fn actions_autolink(&self, request: AutolinkRequest) -> Call<AutolinkProposal> {
        self.call("actions.autolink", request)
    }

    /// Shows a page of a device now: its name, `next`, `previous`, or a number from 1.
    pub fn actions_page(&self, device: DeviceId, page: &str) -> Call<()> {
        let page = page.to_owned();
        self.call("actions.page", ActionsPageParams { device, page })
    }

    // ---- extensions, all privileged

    /// Installing plugins.
    pub fn plugin_store(&self) -> PluginsClient {
        PluginsClient(self.clone())
    }

    /// A method of an extension or action provider, untyped.
    pub fn extension_call(&self, extension: &str, method: &str, params: Value) -> Call<Value> {
        self.extension(extension, method, params)
    }

    pub(super) fn extension<R: DeserializeOwned + 'static>(
        &self,
        extension: &str,
        method: &str,
        params: impl Serialize,
    ) -> Call<R> {
        match serde_json::to_value(params) {
            Ok(params) => self.call(
                "extension.call",
                ExtensionCallParams {
                    extension: extension.to_owned(),
                    method: method.to_owned(),
                    params,
                },
            ),
            Err(e) => futures::future::ready(Err(RpcError::invalid_params(e))).boxed_local(),
        }
    }

    /// Asks for a settings page of a plugin: `component` (`<plugin>/<method>`) of the kind
    /// `web_component`, or of an action type's `settings_component`.
    pub fn component(&self, component: &str, params: Value) -> Call<PageAnswer> {
        match component.split_once('/') {
            Some((extension, method)) if !extension.is_empty() && !method.is_empty() => {
                self.extension(extension, method, params)
            }
            _ => {
                let e = RpcError::invalid_params(format!("bad component `{component}`"));
                futures::future::ready(Err(e)).boxed_local()
            }
        }
    }

    pub fn mixer(&self) -> MixerClient {
        MixerClient(self.clone())
    }
}

/// What a plugin answers when it is asked for a settings page: the page (`root`, `entry`,
/// `bootstrap`), why there is none (`message`), or a changed value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageAnswer {
    /// Folder on the daemon's machine; the page may load files from here only.
    pub root: Option<String>,
    /// The page, relative to `root`.
    pub entry: Option<String>,
    /// Script to run in the page once it is loaded.
    pub bootstrap: Option<String>,
    pub message: Option<String>,
    /// Keys to change in the struct that has the component.
    pub patch: Option<Values>,
    /// New settings of the action instance.
    pub settings: Option<Value>,
}

/// The reason per path in a `VALIDATION` error; empty for other errors.
pub fn errors_by_path(e: &RpcError) -> BTreeMap<String, String> {
    let list = e.data.as_ref().and_then(Value::as_array);
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    list.into_iter()
        .flatten()
        .filter(|v| v.is_object())
        .map(|v| {
            let reason = text(v, "reason").unwrap_or_else(|| "invalid".into());
            (text(v, "path").unwrap_or_default(), reason)
        })
        .collect()
}
