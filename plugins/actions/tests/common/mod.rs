// SPDX-License-Identifier: MIT
//! Fakes for driving a provider without the core: the router's sink, the client API and
//! the desktop.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use ogm_plugin_api::{ApplyReport, DeviceDescriptor, DeviceId, Event, Management, Value, Values};
use ogm_plugin_sdk::actions::{
    ActionHost, ActionSink, ActionsDocument, Api, ApiResult, AppState, Attached, Attachment,
    AttachmentCaps, Delivery, Desktop, DesktopAction, DesktopQuery, Draw, LightCaps, LightValue,
    NowPlaying, PartKind, PortRef, ScreenCaps, SettingsUpdate,
};
use ogm_plugin_sdk::extension::{DeviceSummary, PluginInfo, RpcError, Status};
use tokio::sync::mpsc;

/// What the provider sent to the router.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Draw {
        instance: String,
        attachment: String,
        image: Option<String>,
    },
    Light {
        instance: String,
        attachment: String,
        value: Option<LightValue>,
    },
    Settings {
        instance: String,
        settings: Value,
    },
    TypesChanged,
}

#[derive(Default)]
pub struct Sink(pub Mutex<Vec<Out>>);

impl Sink {
    pub fn all(&self) -> Vec<Out> {
        self.0.lock().unwrap().clone()
    }

    /// Images drawn on `attachment`, in order.
    pub fn draws(&self, attachment: &str) -> Vec<String> {
        self.all()
            .into_iter()
            .filter_map(|o| match o {
                Out::Draw {
                    attachment: a,
                    image,
                    ..
                } if a == attachment => Some(image.unwrap_or_default()),
                _ => None,
            })
            .collect()
    }

    /// Values set on light `attachment`, in order.
    pub fn lights(&self, attachment: &str) -> Vec<Option<LightValue>> {
        self.all()
            .into_iter()
            .filter_map(|o| match o {
                Out::Light {
                    attachment: a,
                    value,
                    ..
                } if a == attachment => Some(value),
                _ => None,
            })
            .collect()
    }
}

impl ActionSink for Sink {
    fn draw(&self, d: Draw) {
        self.0.lock().unwrap().push(Out::Draw {
            instance: d.instance,
            attachment: d.attachment,
            image: d.image,
        });
    }

    fn light(&self, l: ogm_plugin_sdk::actions::Light) {
        self.0.lock().unwrap().push(Out::Light {
            value: l.value().unwrap(),
            instance: l.instance,
            attachment: l.attachment,
        });
    }

    fn settings(&self, s: SettingsUpdate) {
        self.0.lock().unwrap().push(Out::Settings {
            instance: s.instance,
            settings: s.settings,
        });
    }

    fn types_changed(&self) {
        self.0.lock().unwrap().push(Out::TypesChanged);
    }
}

/// Records desktop actions; fails them when `fail` is set.
#[derive(Default)]
pub struct Recorder {
    pub done: Mutex<Vec<DesktopAction>>,
    pub fail: AtomicBool,
    /// Installed programs, by name (the id is the name in lower case).
    pub apps: Mutex<Vec<&'static str>>,
    /// Every program's state.
    pub state: Mutex<AppState>,
    pub playing: Mutex<Option<NowPlaying>>,
    pub covers: AtomicUsize,
}

#[async_trait]
impl Desktop for Recorder {
    async fn perform(&self, action: DesktopAction) -> Result<(), String> {
        self.done.lock().unwrap().push(action);
        if self.fail.load(Ordering::SeqCst) {
            Err("refused".into())
        } else {
            Ok(())
        }
    }

    async fn query(&self, query: DesktopQuery) -> Result<Value, String> {
        Ok(match query {
            DesktopQuery::Apps => self
                .apps
                .lock()
                .unwrap()
                .iter()
                .map(|n| serde_json::json!({"id": n.to_lowercase(), "name": n}))
                .collect(),
            DesktopQuery::AppStates(apps) => {
                serde_json::json!(vec![*self.state.lock().unwrap(); apps.len()])
            }
            DesktopQuery::AppIcon(_) => "".into(),
            DesktopQuery::NowPlaying(_) => serde_json::json!(*self.playing.lock().unwrap()),
            DesktopQuery::PlayerArt(_) => {
                self.covers.fetch_add(1, Ordering::SeqCst);
                "".into()
            }
        })
    }
}

/// The core as far as providers use it: device settings, device actions, the actions
/// document and its pages, events.
#[derive(Default)]
pub struct FakeApi {
    pub values: Mutex<HashMap<(DeviceId, String), Value>>,
    pub sets: Mutex<Vec<(DeviceId, Values)>>,
    /// How many of them were to be saved.
    pub saves: AtomicUsize,
    pub actions: Mutex<Vec<(DeviceId, String, Value)>>,
    pub gets: AtomicUsize,
    pub doc: Mutex<ActionsDocument>,
    pub doc_reads: AtomicUsize,
    pub types: Mutex<Vec<ogm_plugin_sdk::actions::ProviderTypes>>,
    pub descriptor: Mutex<DeviceDescriptor>,
    /// The connected device, if any, and its state.
    pub device: Mutex<Option<DeviceSummary>>,
    pub state: Mutex<Values>,
    pub state_reads: AtomicUsize,
    pub events: Mutex<Vec<mpsc::UnboundedSender<Event>>>,
}

impl FakeApi {
    pub fn emit(&self, e: Event) {
        for tx in self.events.lock().unwrap().iter() {
            let _ = tx.send(e.clone());
        }
    }
}

fn nope<T>() -> ApiResult<T> {
    Err(RpcError::new(RpcError::UNSUPPORTED, "not in this fake"))
}

#[async_trait]
impl Api for FakeApi {
    async fn status(&self) -> ApiResult<Status> {
        nope()
    }
    async fn plugins(&self) -> ApiResult<Vec<PluginInfo>> {
        nope()
    }
    async fn devices(&self) -> ApiResult<Vec<DeviceSummary>> {
        Ok(self.device.lock().unwrap().iter().cloned().collect())
    }
    async fn rescan(&self) -> ApiResult<Vec<DeviceSummary>> {
        nope()
    }
    async fn describe(&self, _: &DeviceId) -> ApiResult<DeviceDescriptor> {
        Ok(self.descriptor.lock().unwrap().clone())
    }
    async fn get(&self, device: &DeviceId, paths: &[String]) -> ApiResult<Values> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        let values = self.values.lock().unwrap();
        Ok(paths
            .iter()
            .filter_map(|p| Some((p.clone(), values.get(&(device.clone(), p.clone()))?.clone())))
            .collect())
    }
    async fn set(&self, device: &DeviceId, values: &Values, save: bool) -> ApiResult<ApplyReport> {
        self.saves.fetch_add(usize::from(save), Ordering::SeqCst);
        for (k, v) in values {
            self.values
                .lock()
                .unwrap()
                .insert((device.clone(), k.clone()), v.clone());
        }
        self.sets
            .lock()
            .unwrap()
            .push((device.clone(), values.clone()));
        self.emit(Event::SettingsChanged {
            device: device.clone(),
            values: values.clone(),
            by_device: false,
        });
        Ok(ApplyReport::default())
    }
    async fn action(&self, device: &DeviceId, action: &str, args: Value) -> ApiResult<Value> {
        self.actions
            .lock()
            .unwrap()
            .push((device.clone(), action.into(), args));
        Ok(Value::Null)
    }
    async fn state(&self, _: &DeviceId) -> ApiResult<Values> {
        self.state_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.state.lock().unwrap().clone())
    }
    async fn reload_config(&self) -> ApiResult<Vec<String>> {
        nope()
    }
    async fn set_management(&self, _: &DeviceId, _: Management) -> ApiResult<DeviceSummary> {
        nope()
    }
    async fn subscribe(&self) -> ApiResult<mpsc::UnboundedReceiver<Event>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.events.lock().unwrap().push(tx);
        Ok(rx)
    }
    async fn extension_call(&self, _: &str, _: &str, _: Value) -> ApiResult<Value> {
        nope()
    }
    async fn actions_types(&self) -> ApiResult<Vec<ogm_plugin_sdk::actions::ProviderTypes>> {
        Ok(self.types.lock().unwrap().clone())
    }
    async fn actions_get(&self) -> ApiResult<ActionsDocument> {
        self.doc_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.doc.lock().unwrap().clone())
    }
    async fn actions_set(&self, document: &ActionsDocument) -> ApiResult<()> {
        *self.doc.lock().unwrap() = document.clone();
        self.emit(Event::ActionsChanged);
        Ok(())
    }
    async fn actions_page(&self, device: &DeviceId, page: &str) -> ApiResult<()> {
        {
            let mut doc = self.doc.lock().unwrap();
            let pages = doc.pages.get_mut(device).ok_or_else(|| {
                RpcError::new(RpcError::INVALID_PARAMS, "no pages on this device")
            })?;
            pages.current = Some(page.to_owned());
        }
        self.emit(Event::ActionsChanged);
        Ok(())
    }
}

/// A sink, an API and a desktop, and the host made of them.
pub struct World {
    pub sink: Arc<Sink>,
    pub api: Arc<FakeApi>,
    pub desktop: Arc<Recorder>,
    pub host: ActionHost,
}

impl World {
    pub fn new() -> World {
        let sink = Arc::new(Sink::default());
        let api = Arc::new(FakeApi::default());
        let desktop = Arc::new(Recorder::default());
        let weak: std::sync::Weak<dyn Api> = Arc::downgrade(&api) as std::sync::Weak<dyn Api>;
        let host = ActionHost::new(sink.clone(), weak, desktop.clone());
        World {
            sink,
            api,
            desktop,
            host,
        }
    }
}

pub fn dev() -> DeviceId {
    DeviceId::new("dummy", "virtual", "D1")
}

pub fn screen(id: &str, port: PortRef, control: &str, caps: ScreenCaps) -> Attachment {
    Attachment {
        id: id.into(),
        port,
        device: dev(),
        control: control.into(),
        caps: AttachmentCaps::Screen(caps),
    }
}

pub fn input(id: &str, port: PortRef, control: &str, delivery: Delivery) -> Attachment {
    Attachment {
        id: id.into(),
        port,
        device: dev(),
        control: control.into(),
        caps: AttachmentCaps::Input {
            delivery,
            source: PartKind::Press,
            gesture: Some("press".into()),
        },
    }
}

pub fn light(id: &str, port: PortRef, control: &str, caps: LightCaps) -> Attachment {
    Attachment {
        id: id.into(),
        port,
        device: dev(),
        control: control.into(),
        caps: AttachmentCaps::Light(caps),
    }
}

pub fn attached(instance: &str, action: &str, settings: Value, att: Vec<Attachment>) -> Attached {
    Attached {
        instance: instance.into(),
        action: action.into(),
        settings,
        slots: Default::default(),
        attachments: att,
    }
}

/// Width and height of a drawn `data:` image.
pub fn size_of(uri: &str) -> (u32, u32) {
    let (_, data) = uri.split_once(',').unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let img = image::load_from_memory(&bytes).unwrap();
    (img.width(), img.height())
}

/// Generous: the first label drawn in a process scans the system's fonts, which takes many
/// seconds in a debug build on a cold Windows machine.
pub async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Let spawned work run, for checks that something did not happen.
pub async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}
