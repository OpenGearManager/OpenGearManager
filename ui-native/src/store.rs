// SPDX-License-Identifier: MIT
//! The state all pages share: the connection, the devices, the plugins and the route shown.
//! Kept current by the daemon's events. Views observe it; pages that need the events
//! themselves (state, settings, input) subscribe to it.

use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::{Context, EventEmitter, Task};
use ogm_mixer_model as mixer;
use ogm_plugin_api::{DeviceId, Event, Management};
use ogm_protocol::api::{DeviceSummary, PluginInfo};
use ogm_protocol::rpc::RpcError;

use crate::backend::{Client, Connection, Update};
use crate::platform;
use crate::route::Route;

/// Devices that opened or failed do not send an event, so the list is also read again.
const POLL: Duration = Duration::from_secs(5);

/// A daemon event, for pages (`cx.subscribe(&store, ..)`).
pub struct DaemonEvent(pub Event);

pub struct Store {
    client: Client,
    connection: Connection,
    locked: bool,
    devices: Vec<DeviceSummary>,
    /// The list was read since the connection was made (an empty list means no devices).
    loaded: bool,
    plugins: Vec<PluginInfo>,
    route: Route,
    /// Pages to go back and forward to. The browser has a history of its own.
    back: Vec<Route>,
    forward: Vec<Route>,
    refresh: Task<()>,
    refresh_plugins: Task<()>,
    _updates: Task<()>,
    _poll: Task<()>,
}

impl EventEmitter<DaemonEvent> for Store {}

impl Store {
    /// Starts on `route`.
    pub fn new(client: Client, route: Route, cx: &mut Context<Self>) -> Self {
        let mut updates = client.updates();
        Self {
            client,
            connection: Connection::Connecting,
            locked: false,
            devices: Vec::new(),
            loaded: false,
            plugins: Vec::new(),
            route,
            back: Vec::new(),
            forward: Vec::new(),
            refresh: Task::ready(()),
            refresh_plugins: Task::ready(()),
            _updates: cx.spawn(async move |this, cx| {
                while let Some(update) = updates.next().await {
                    if this.update(cx, |this, cx| this.apply(update, cx)).is_err() {
                        break;
                    }
                }
            }),
            _poll: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(POLL).await;
                    if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                        break;
                    }
                }
            }),
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The user must log in first; the shell shows nothing meanwhile.
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn devices(&self) -> &[DeviceSummary] {
        &self.devices
    }

    pub fn device(&self, id: &DeviceId) -> Option<&DeviceSummary> {
        self.devices.iter().find(|d| d.info.id == *id)
    }

    /// The devices to list. The mixer's virtual device has a section of its own instead.
    pub fn listed_devices(&self) -> impl Iterator<Item = &DeviceSummary> {
        let mixer = self.has_mixer();
        let devices = self.devices.iter();
        devices.filter(move |d| !mixer || d.info.id.as_str() != mixer::DEVICE_ID)
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// The loaded plugins; empty until they were read.
    pub fn plugins(&self) -> &[PluginInfo] {
        &self.plugins
    }

    pub fn has_plugin(&self, id: &str) -> bool {
        self.plugins.iter().any(|p| p.manifest.id == id)
    }

    /// The mixer plugin is there, on or off.
    pub fn has_mixer(&self) -> bool {
        self.has_plugin(mixer::PLUGIN_ID)
    }

    // ---- which page

    pub fn route(&self) -> &Route {
        &self.route
    }

    /// Goes to a page. Another tab or selection of the page shown replaces the entry in the
    /// history, so that "back" leads to the page before.
    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if route == self.route {
            return;
        }
        let new_page = !route.same_page(&self.route);
        platform::set_location(&route.to_string(), new_page);
        let before = std::mem::replace(&mut self.route, route);
        if new_page && !platform::HAS_HISTORY {
            self.back.push(before);
            self.forward.clear();
        }
        cx.notify();
    }

    /// The browser went to an address by itself.
    pub fn show_address(&mut self, address: &str, cx: &mut Context<Self>) {
        self.route = Route::parse(address).unwrap_or_default();
        cx.notify();
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(route) = self.back.pop() {
            self.forward.push(std::mem::replace(&mut self.route, route));
            cx.notify();
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(route) = self.forward.pop() {
            self.back.push(std::mem::replace(&mut self.route, route));
            cx.notify();
        }
    }

    // ---- devices

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Connection(connection) => {
                self.connection = connection;
                self.loaded = false;
                self.devices.clear();
                self.plugins.clear();
                self.refresh(cx);
                self.refresh_plugins(cx);
                cx.notify();
            }
            Update::Locked(locked) => {
                self.locked = locked;
                cx.notify();
            }
            Update::Event(event) => {
                if matches!(
                    event,
                    Event::DeviceAdded { .. }
                        | Event::DeviceRemoved { .. }
                        | Event::ManagementChanged { .. }
                ) {
                    self.refresh(cx);
                }
                cx.emit(DaemonEvent(event));
            }
        }
    }

    /// Read the device list again. A newer read replaces one that is still running.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.connection.is_ready() {
            self.refresh = Task::ready(());
            return;
        }
        let devices = self.client.devices();
        self.refresh = cx.spawn(async move |this, cx| {
            let result = devices.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(devices) => this.set_devices(devices, cx),
                Err(e) => tracing::warn!("cannot list devices: {e}"),
            });
        });
    }

    /// Plugins are loaded when the daemon starts, so once per connection is enough.
    fn refresh_plugins(&mut self, cx: &mut Context<Self>) {
        if !self.connection.is_ready() {
            self.refresh_plugins = Task::ready(());
            return;
        }
        let plugins = self.client.plugins();
        self.refresh_plugins = cx.spawn(async move |this, cx| {
            let result = plugins.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(plugins) => {
                    this.plugins = plugins;
                    cx.notify();
                }
                Err(e) => tracing::warn!("cannot list plugins: {e}"),
            });
        });
    }

    /// Views render again only if something changed: the poll mostly finds nothing.
    fn set_devices(&mut self, devices: Vec<DeviceSummary>, cx: &mut Context<Self>) {
        if !self.loaded || self.devices != devices {
            self.loaded = true;
            self.devices = devices;
            cx.notify();
        }
    }

    /// Look for devices now.
    pub fn rescan(&mut self, cx: &mut Context<Self>) -> Task<Result<(), RpcError>> {
        let devices = self.client.rescan();
        cx.spawn(async move |this, cx| {
            let devices = devices.await?;
            let _ = this.update(cx, |this, cx| this.set_devices(devices, cx));
            Ok(())
        })
    }

    /// Manage, pause, resume (= manage) or stop managing a device.
    pub fn set_management(
        &mut self,
        device: &DeviceSummary,
        management: Management,
        cx: &mut Context<Self>,
    ) -> Task<Result<DeviceSummary, RpcError>> {
        let call = self
            .client
            .set_management(device.info.id.clone(), management);
        cx.spawn(async move |this, cx| {
            let summary = call.await?;
            let _ = this.update(cx, |this, cx| this.refresh(cx));
            Ok(summary)
        })
    }
}
