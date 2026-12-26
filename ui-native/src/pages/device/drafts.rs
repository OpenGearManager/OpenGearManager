// SPDX-License-Identifier: MIT
//! Changes to devices that were not applied yet. They stay here while the user looks at
//! other pages; the sidebar marks the devices that have some.

use std::collections::BTreeMap;

use gpui_kit::Context;
use ogm_plugin_api::{DeviceId, Value, Values};

/// Only what differs from the device, by the setting's path.
#[derive(Default)]
pub struct Drafts(BTreeMap<DeviceId, Values>);

impl Drafts {
    pub fn has(&self, device: &DeviceId) -> bool {
        self.0.contains_key(device)
    }

    /// How many settings of a device were changed.
    pub fn count(&self, device: &DeviceId) -> usize {
        self.0.get(device).map_or(0, Values::len)
    }

    pub fn of(&self, device: &DeviceId) -> Values {
        self.0.get(device).cloned().unwrap_or_default()
    }

    pub fn contains(&self, device: &DeviceId, path: &str) -> bool {
        (self.0.get(device)).is_some_and(|draft| draft.contains_key(path))
    }

    /// `None`: the setting is as the device has it.
    pub fn set(
        &mut self,
        device: &DeviceId,
        path: &str,
        value: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        match value {
            Some(value) => {
                let draft = self.0.entry(device.clone()).or_default();
                if draft.get(path) == Some(&value) {
                    return;
                }
                draft.insert(path.to_owned(), value);
            }
            None => {
                let Some(draft) = self.0.get_mut(device) else {
                    return;
                };
                if draft.remove(path).is_none() {
                    return;
                }
                if draft.is_empty() {
                    self.0.remove(device);
                }
            }
        }
        cx.notify();
    }

    /// The device took over `values`. What the user changed again meanwhile stays.
    pub fn applied(&mut self, device: &DeviceId, values: &Values, cx: &mut Context<Self>) {
        for (path, value) in values {
            let draft = self.0.get(device).and_then(|draft| draft.get(path));
            if draft == Some(value) {
                self.set(device, path, None, cx);
            }
        }
    }

    pub fn discard(&mut self, device: &DeviceId, cx: &mut Context<Self>) {
        if self.0.remove(device).is_some() {
            cx.notify();
        }
    }
}
