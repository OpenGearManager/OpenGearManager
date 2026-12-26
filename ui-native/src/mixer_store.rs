// SPDX-License-Identifier: MIT
//! The audio mixer for the pages (docs/MIXER.md of ogm-plugin-mixer §6, §8): whether it is there and on, its
//! document and its status. An entity that outlives the Mixer page.
//!
//! Unlike the rest of the app the mixer has no Apply. [`MixerStore::live`] and the `set_…`
//! methods change one control at once (faders, mutes, equalizer): call them for every step
//! of a drag. [`MixerStore::edit`] changes the structure, with the functions of
//! [`crate::model::mixer`]. [`MixerStore::document`] shows both without waiting for the
//! daemon; [`MixerSync`] keeps it in step.
//!
//! Observe the entity for everything it returns, and subscribe to it for [`MixerEvent`]:
//! what to tell the user in a message. The level meters have an entity of their own
//! ([`MixerStore::levels`]), as they change 15 times a second.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use futures::channel::oneshot;
use futures::future::join_all;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, Task, WeakEntity};
use ogm_mixer_model::DEVICE_ID;
use ogm_mixer_model::backend::{Device, Hrir, Levels, Probe};
use ogm_mixer_model::model::{
    Assign, Channel, Direction, Document, Effect, Op, Route, Status, StreamStatus,
};
use ogm_plugin_api::{DeviceDescriptor, DeviceId, Event, Management};
use ogm_protocol::api::DeviceSummary;
use ogm_protocol::rpc::RpcError;

use crate::backend::Call;
use crate::backend::mixer::MixerClient;
use crate::model::balance::{has_dial, has_mixer_screen};
use crate::model::mixer::{MixerError, errors_in, missing_parts, mixer_errors, stream_name};
use crate::model::mixer_sync::{Command, EditError, EditId, MixerSync};
use crate::store::{DaemonEvent, Store};

/// About 15 readings of the levels a second.
const LEVELS: Duration = Duration::from_millis(66);

/// What the Mixer page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// There is no mixer plugin, or no daemon.
    Absent,
    /// It is being read, or was just turned on.
    Loading,
    /// It does not answer; [`MixerStore::load_error`] says why.
    Failed,
    Off,
    /// On, with a document.
    On,
}

/// Something that is wrong, to show for as long as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub title: &'static str,
    pub details: Vec<String>,
    /// Nothing works, rather than not everything.
    pub severe: bool,
}

/// For a message to the user.
#[derive(Debug, Clone, PartialEq)]
pub enum MixerEvent {
    /// A change was refused, or a call failed.
    Failed(Failure),
    /// A program was sent to a channel. With `always` the message has a button "Always",
    /// which calls [`MixerStore::move_program`] once more with these and `remember`.
    Moved {
        text: String,
        always: Option<(StreamStatus, String)>,
    },
}

/// The errors of the last change, with the document they are about.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Failure {
    pub errors: Vec<MixerError>,
    document: Option<Rc<Document>>,
}

impl Failure {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            errors: vec![MixerError {
                path: String::new(),
                reason: text.into(),
            }],
            document: None,
        }
    }

    /// In plain language: "Game, equalizer, band 2, frequency: must be 20 to 20000, is 19".
    pub fn text(&self) -> String {
        self.text_without(&[]).unwrap_or_default()
    }

    /// The same without the errors at or below `paths`, which are shown at their fields
    /// ([`MixerStore::error_at`]). `None`: those were all.
    pub fn text_without(&self, paths: &[&str]) -> Option<String> {
        let shown = |e: &MixerError| paths.iter().any(|path| e.is_at(path));
        let rest: Vec<_> = (self.errors.iter())
            .filter(|e| !shown(e))
            .map(|e| e.text(self.document.as_deref()))
            .collect();
        (!rest.is_empty()).then(|| rest.join("; "))
    }
}

/// A device to choose in the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedDevice {
    pub id: DeviceId,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Switching {
    No,
    /// The device is being managed, or not any more.
    Calling,
    /// It was; the status is not read yet.
    Reading,
}

pub struct MixerStore {
    store: Entity<Store>,
    client: MixerClient,
    /// The plugin is loaded.
    available: bool,
    status: Option<Status>,
    load_error: Option<String>,
    start_error: Option<String>,
    switching: Switching,
    /// The mixer is on, as last heard.
    running: bool,
    sync: MixerSync,
    clock: Rc<dyn Fn() -> Duration>,
    /// Wakes `sync` at that time.
    wake: Option<(Duration, Task<()>)>,
    /// Who waits for an edit.
    waiting: HashMap<EditId, oneshot::Sender<bool>>,
    failure: Failure,
    /// One reading of the status at a time; what is asked for meanwhile is read after it.
    reading: bool,
    read_again: bool,
    /// Counts restarts: answers from before one are ignored.
    life: u64,
    hrirs: Option<Vec<Hrir>>,
    levels: WeakEntity<MixerLevels>,
    /// The open devices whose descriptions were asked for; `None`: nobody wants to know.
    described: Option<Vec<NamedDevice>>,
    dials: Vec<NamedDevice>,
    screens: Vec<NamedDevice>,
    describing: Task<()>,
}

impl EventEmitter<MixerEvent> for MixerStore {}

impl MixerStore {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, _, cx| this.store_changed(cx))
            .detach();
        cx.subscribe(&store, |this, _, e: &DaemonEvent, cx| this.event(&e.0, cx))
            .detach();
        // The executor's clock works in the browser, and tests move it.
        let executor = cx.background_executor().clone();
        let start = executor.now();
        let clock: Rc<dyn Fn() -> Duration> = Rc::new(move || executor.now() - start);
        let mut this = Self {
            client: store.read(cx).client().mixer(),
            store,
            available: false,
            status: None,
            load_error: None,
            start_error: None,
            switching: Switching::No,
            running: false,
            sync: MixerSync::new(clock.clone()),
            clock,
            wake: None,
            waiting: HashMap::new(),
            failure: Failure::default(),
            reading: false,
            read_again: false,
            life: 0,
            hrirs: None,
            levels: WeakEntity::new_invalid(),
            described: None,
            dials: Vec::new(),
            screens: Vec::new(),
            describing: Task::ready(()),
        };
        this.store_changed(cx);
        this
    }

    // ---- what there is to show

    pub fn stage(&self) -> Stage {
        match &self.status {
            _ if !self.available => Stage::Absent,
            Some(status) if !status.on => Stage::Off,
            Some(_) if self.document().is_some() => Stage::On,
            _ if self.load_error.is_some() => Stage::Failed,
            _ => Stage::Loading,
        }
    }

    /// Why the last reading failed. What was read before stays; [`Self::reload`] tries again.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// `None`: not read yet.
    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref()
    }

    pub fn is_on(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.on)
    }

    /// It is being turned on or off right now.
    pub fn is_switching(&self) -> bool {
        self.switching != Switching::No
    }

    /// The document with the changes on their way. `None` while the mixer is off or not read
    /// yet.
    pub fn document(&self) -> Option<&Rc<Document>> {
        self.sync.view()
    }

    pub fn channel(&self, id: &str) -> Option<&Channel> {
        self.document()?.channel(id)
    }

    /// Everything that is wrong now, the worst first.
    pub fn problems(&self) -> Vec<Problem> {
        let mut list = Vec::new();
        let mut add = |title, details: Vec<String>, severe| {
            if !details.is_empty() {
                list.push(Problem {
                    title,
                    details,
                    severe,
                });
            }
        };
        let load_error = self.load_error.iter().cloned().collect();
        add("The mixer does not answer", load_error, true);
        let Some(status) = &self.status else {
            return list;
        };
        let document = self.document().map(|d| &**d);
        let errors = status.errors.iter().flat_map(|e| errors_in(e));
        let errors: Vec<_> = errors.map(|e| e.text(document)).collect();
        if status.on {
            if status.probe.server.is_none() {
                let text = "The channels appear as soon as the audio server answers. The mixer \
                            keeps trying.";
                add("No connection to PipeWire", vec![text.into()], true);
            }
            add("Something does not work fully", errors, false);
        } else {
            let start_error = self.start_error.iter().cloned().collect();
            add("It could not start", start_error, true);
            add("The mixer's file cannot be used", errors, true);
            let missing = missing_parts(&status.probe);
            let missing = missing.into_iter().map(str::to_owned).collect();
            add("Missing on this system", missing, false);
        }
        list
    }

    /// What PipeWire here can do.
    pub fn probe(&self) -> Option<&Probe> {
        Some(&self.status.as_ref()?.probe)
    }

    /// The audio devices that are there now.
    pub fn devices(&self, direction: Direction) -> impl Iterator<Item = &Device> {
        self.all_devices()
            .iter()
            .filter(move |d| d.direction == direction)
    }

    fn all_devices(&self) -> &[Device] {
        self.status.as_ref().map_or(&[], |s| &s.devices)
    }

    /// The device of a route; `None`: it is not connected.
    pub fn route_device(&self, route: &Route) -> Option<&Device> {
        self.all_devices().iter().find(|d| d.name == route.device)
    }

    /// The device's name now, or the one it had.
    pub fn route_label<'a>(&'a self, route: &'a Route) -> &'a str {
        let now = self.route_device(route).map(|d| d.description.as_str());
        let names = [now.unwrap_or_default(), &route.label, &route.device];
        names.into_iter().find(|n| !n.is_empty()).unwrap_or("")
    }

    /// Why a route does not play, or plays without its surround effect.
    pub fn route_error(&self, channel: &str, route: &Route) -> Option<&str> {
        let mut channels = self.status.as_ref()?.channels.iter();
        let mut routes = channels.find(|c| c.id == channel)?.routes.iter();
        let status = routes.find(|r| r.device == route.device)?;
        status.error.as_deref()
    }

    /// The programs that play or record now.
    pub fn streams(&self) -> &[StreamStatus] {
        self.status.as_ref().map_or(&[], |s| &s.streams)
    }

    /// The error of the last change at `path` (`channels[0].name`) or below it.
    pub fn error_at(&self, path: &str) -> Option<&str> {
        let error = self.failure.errors.iter().find(|e| e.is_at(path))?;
        Some(&error.reason)
    }

    /// The files for virtual surround, also those that cannot be used. `None`: they cannot
    /// be listed.
    pub fn hrirs(&self) -> Option<&[Hrir]> {
        self.hrirs.as_deref()
    }

    /// Devices with a ChatMix dial, after [`Self::look_for_accessories`].
    pub fn dials(&self) -> &[NamedDevice] {
        &self.dials
    }

    /// Devices with a screen for the mixer, after [`Self::look_for_accessories`].
    pub fn screens(&self) -> &[NamedDevice] {
        &self.screens
    }

    /// The level meters. They are read while somebody keeps this handle, so keep it in the
    /// view that shows them, and drop it with that.
    pub fn levels(&mut self, cx: &mut Context<Self>) -> Entity<MixerLevels> {
        if let Some(levels) = self.levels.upgrade() {
            return levels;
        }
        let mixer = cx.weak_entity();
        let levels = cx.new(|cx| MixerLevels::new(mixer, cx));
        self.levels = levels.downgrade();
        levels
    }

    // ---- live changes

    /// Changes one control now. The page sees it at once; the daemon gets at most 30 values
    /// a second of each control, and always the last one.
    pub fn live(&mut self, op: Op, cx: &mut Context<Self>) {
        self.sync.live(op);
        self.pump(cx);
    }

    /// 0–1.
    pub fn set_volume(&mut self, channel: &str, value: f64, cx: &mut Context<Self>) {
        let channel = channel.into();
        self.live(Op::Volume { channel, value }, cx);
    }

    pub fn set_mute(&mut self, channel: &str, value: bool, cx: &mut Context<Self>) {
        let channel = channel.into();
        self.live(Op::Mute { channel, value }, cx);
    }

    /// `route` counts within the channel, as in [`Self::document`] now.
    pub fn set_route_volume(
        &mut self,
        channel: &str,
        route: usize,
        value: f64,
        cx: &mut Context<Self>,
    ) {
        let op = Op::RouteVolume {
            channel: channel.into(),
            route,
            value,
        };
        self.live(op, cx);
    }

    pub fn set_route_enabled(
        &mut self,
        channel: &str,
        route: usize,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        let op = Op::RouteEnabled {
            channel: channel.into(),
            route,
            value,
        };
        self.live(op, cx);
    }

    /// Replaces an effect of the channel, or with `route` of that route, by one of the same
    /// kind: a step of an equalizer drag, or another file for surround.
    pub fn set_effect(
        &mut self,
        channel: &str,
        route: Option<usize>,
        index: usize,
        effect: Effect,
        cx: &mut Context<Self>,
    ) {
        let op = Op::Effect {
            channel: channel.into(),
            route,
            index,
            effect,
        };
        self.live(op, cx);
    }

    /// Turns an effect on or off.
    pub fn set_effect_enabled(
        &mut self,
        channel: &str,
        route: Option<usize>,
        index: usize,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        let effects = self.channel(channel).and_then(|c| match route {
            Some(route) => c.routes.get(route).map(|r| &r.effects),
            None => Some(&c.effects),
        });
        // Together with the curve's own changes, so that neither overtakes the other.
        if let Some(effect @ Effect::Eq(_)) = effects.and_then(|e| e.get(index)) {
            let mut effect = effect.clone();
            effect.set_enabled(value);
            return self.set_effect(channel, route, index, effect, cx);
        }
        let op = Op::EffectEnabled {
            channel: channel.into(),
            route,
            index,
            value,
        };
        self.live(op, cx);
    }

    // ---- other changes

    /// Changes the structure, with the functions of [`crate::model::mixer`]. `change` may be
    /// called several times, on different documents: find things by id. The task ends when
    /// the daemon has answered; false: refused, and [`MixerEvent::Failed`] says why. The
    /// change goes on if the task is dropped.
    pub fn edit(
        &mut self,
        change: impl Fn(&mut Document) + 'static,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let (tx, rx) = oneshot::channel();
        let id = self.sync.edit(Rc::new(change));
        self.waiting.insert(id, tx);
        self.pump(cx);
        cx.spawn(async move |_, _| rx.await.unwrap_or(false))
    }

    /// Sends a program to a channel, for now or (`remember`) always, and tells how it went
    /// with a [`MixerEvent`].
    pub fn move_program(
        &mut self,
        stream: &StreamStatus,
        channel: &str,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.channel(channel) else {
            return;
        };
        let there = stream.channel.as_deref() == Some(channel);
        if there && !remember {
            return;
        }
        let (name, to) = (stream_name(stream), target.name.clone());
        let plays = stream.direction == Direction::Output;
        if target.direction != stream.direction {
            let text = if plays {
                format!("{name} plays sound; {to} is an input channel.")
            } else {
                format!("{name} records; {to} is an output channel.")
            };
            cx.emit(MixerEvent::Failed(Failure::plain(text)));
            return;
        }
        let verb = if plays { "plays in" } else { "records from" };
        let moved = if remember {
            MixerEvent::Moved {
                text: format!("{name} always {verb} {to}."),
                always: None,
            }
        } else {
            MixerEvent::Moved {
                text: format!("{name} {verb} {to} for now."),
                always: Some((stream.clone(), channel.to_owned())),
            }
        };
        let call = self.client.assign(&Assign {
            stream: Some(stream.id),
            channel: channel.to_owned(),
            remember,
            ..Assign::default()
        });
        cx.spawn(async move |this, cx| {
            let answer = call.await;
            let _ = this.update(cx, |this, cx| match answer {
                Ok(_) => cx.emit(moved),
                Err(e) => {
                    let failure = this.failure_of(&e, None);
                    cx.emit(MixerEvent::Failed(failure));
                }
            });
        })
        .detach();
    }

    /// Turns the mixer on or off, by managing its device or not.
    pub fn power(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.is_switching() {
            return;
        }
        self.switching = Switching::Calling;
        let management = if on {
            Management::Managed
        } else {
            Management::Unmanaged
        };
        let id = DeviceId::from_raw(DEVICE_ID);
        let call = self.store.update(cx, |store, cx| {
            match store.device(&id).cloned() {
                Some(device) => store.set_management(&device, management, cx),
                // The list was not read yet.
                None => {
                    let call = store.client().set_management(id, management);
                    cx.spawn(async move |_, _| call.await)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let answer = call.await;
            let _ = this.update(cx, |this, cx| this.switched(on, answer, cx));
        })
        .detach();
        cx.notify();
    }

    fn switched(
        &mut self,
        on: bool,
        answer: Result<DeviceSummary, RpcError>,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(summary) => {
                if let Some(error) = summary.error.filter(|_| on) {
                    let text = format!("The mixer could not start: {error}");
                    cx.emit(MixerEvent::Failed(Failure::plain(text)));
                }
                if self.switching == Switching::Calling {
                    self.switching = Switching::Reading;
                }
                self.read_status(cx);
            }
            Err(e) => {
                self.switching = Switching::No;
                cx.emit(MixerEvent::Failed(Failure::plain(e.message)));
            }
        }
        cx.notify();
    }

    /// Reads everything again, after an error.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.available {
            self.restart(cx);
        }
    }

    /// Looks for the surround files again: somebody may have put one there.
    pub fn load_hrirs(&mut self, cx: &mut Context<Self>) {
        let call = self.client.hrirs();
        cx.spawn(async move |this, cx| {
            let answer = call.await.ok();
            let _ = this.update(cx, |this, cx| {
                if this.hrirs != answer {
                    this.hrirs = answer;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Finds out which devices have a dial or a screen, for the settings, and follows
    /// devices that come and go from then on.
    pub fn look_for_accessories(&mut self, cx: &mut Context<Self>) {
        let open = self.open_devices(cx);
        let client = self.store.read(cx).client().clone();
        let calls = open.iter().map(|d| client.describe(d.id.clone()));
        let calls = join_all(calls.collect::<Vec<_>>());
        self.described = Some(open.clone());
        self.describing = cx.spawn(async move |this, cx| {
            let answers = calls.await;
            let with = |fits: fn(&DeviceDescriptor) -> bool| {
                let both = open.iter().zip(&answers);
                both.filter(|(_, d)| d.as_ref().is_ok_and(fits))
                    .map(|(device, _)| device.clone())
                    .collect::<Vec<_>>()
            };
            let (dials, screens) = (with(has_dial), with(has_mixer_screen));
            let _ = this.update(cx, |this, cx| {
                if (&this.dials, &this.screens) != (&dials, &screens) {
                    this.dials = dials;
                    this.screens = screens;
                    cx.notify();
                }
            });
        });
    }

    fn open_devices(&self, cx: &Context<Self>) -> Vec<NamedDevice> {
        let devices = self.store.read(cx).devices().iter();
        let named = devices.filter(|d| d.open).map(|d| NamedDevice {
            id: d.info.id.clone(),
            name: d.info.name.clone(),
        });
        named.collect()
    }

    // ---- following the daemon

    fn store_changed(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let available = store.has_mixer();
        let device = store.device(&DeviceId::from_raw(DEVICE_ID));
        let start_error = device.and_then(|d| d.error.clone());
        if self.start_error != start_error {
            self.start_error = start_error;
            cx.notify();
        }
        if (self.described.as_ref()).is_some_and(|open| *open != self.open_devices(cx)) {
            self.look_for_accessories(cx);
        }
        if available == self.available {
            return;
        }
        self.available = available;
        if available {
            self.restart(cx);
        } else {
            self.forget();
            self.status = None;
            self.load_error = None;
            self.hrirs = None;
            self.switching = Switching::No;
            self.pump(cx);
        }
        cx.notify();
    }

    fn event(&mut self, event: &Event, cx: &mut Context<Self>) {
        if !self.available {
            return;
        }
        match event {
            Event::DeviceAdded { info } if info.id.as_str() == DEVICE_ID => self.restart(cx),
            Event::DeviceRemoved { device } | Event::ManagementChanged { device, .. }
                if device.as_str() == DEVICE_ID =>
            {
                self.restart(cx);
            }
            Event::StateChanged { device, values } if device.as_str() == DEVICE_ID => {
                if values.contains_key("world") {
                    self.read_status(cx);
                }
                if let Some(revision) = values.get("revision").filter(|_| self.running) {
                    let revision = revision.as_i64().and_then(|n| u64::try_from(n).ok());
                    self.sync.announce(revision);
                    self.pump(cx);
                }
            }
            _ => {}
        }
    }

    /// Nothing known about the old engine holds.
    fn forget(&mut self) {
        self.life += 1;
        self.reading = false;
        self.read_again = false;
        self.running = false;
        self.failure = Failure::default();
        self.sync.reset();
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        self.forget();
        self.pump(cx);
        self.read_status(cx);
    }

    fn read_status(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.read_again = true;
            return;
        }
        self.reading = true;
        self.read_again = false;
        let (call, life) = (self.client.status(), self.life);
        cx.spawn(async move |this, cx| {
            let answer = call.await;
            let _ = this.update(cx, |this, cx| {
                if this.life == life {
                    this.status_read(answer, cx);
                }
            });
        })
        .detach();
    }

    fn status_read(&mut self, answer: Result<Status, RpcError>, cx: &mut Context<Self>) {
        self.reading = false;
        match answer {
            Ok(status) => {
                if status.on != self.running {
                    self.running = status.on;
                    if status.on {
                        self.sync.load();
                        self.load_hrirs(cx);
                    } else {
                        self.sync.reset();
                    }
                }
                self.status = Some(status);
                self.load_error = None;
            }
            Err(e) => self.load_error = Some(self.failure_of(&e, None).text()),
        }
        if self.read_again {
            self.read_status(cx);
        } else if self.switching == Switching::Reading {
            self.switching = Switching::No;
        }
        self.pump(cx);
        cx.notify();
    }

    // ---- driving `sync`

    /// Without a `document` the errors are about the one shown.
    fn failure_of(&self, e: &RpcError, document: Option<Rc<Document>>) -> Failure {
        Failure {
            errors: mixer_errors(e),
            document: document.or_else(|| self.document().cloned()),
        }
    }

    fn fail(&mut self, failure: Failure, cx: &mut Context<Self>) {
        self.failure = failure.clone();
        cx.emit(MixerEvent::Failed(failure));
        cx.notify();
    }

    /// Does what `sync` asks for. To be called after everything that is told to it.
    fn pump(&mut self, cx: &mut Context<Self>) {
        while let Some(command) = self.sync.next_command() {
            match command {
                Command::Get(life) => {
                    let call = self.client.get();
                    self.answer(call, cx, move |sync, r| sync.got(life, r));
                }
                Command::Set {
                    life,
                    document,
                    revision,
                } => {
                    let call = self.client.set(&document, Some(revision));
                    self.answer(call, cx, move |sync, r| {
                        sync.set_done(life, r.map(|r| r.revision));
                    });
                }
                Command::Patch { life, key, op } => {
                    let call = self.client.patch(std::slice::from_ref(&op));
                    self.answer(call, cx, move |sync, r| {
                        sync.patched(life, &key, op, r.map(|r| r.revision));
                    });
                }
                Command::Changed => {
                    if self.document().is_some() {
                        self.load_error = None;
                    }
                    cx.notify();
                }
                Command::Failed(e) => {
                    let failure = self.failure_of(&e, None);
                    // Without a document there is nothing to show but the reason.
                    if self.document().is_none() {
                        self.load_error = Some(failure.text());
                    }
                    self.fail(failure, cx);
                }
                Command::EditDone { id, result } => self.edit_done(id, result, cx),
            }
        }
        let next = self.sync.next_wake();
        if next != self.wake.as_ref().map(|(at, _)| *at) {
            self.wake = next.map(|at| {
                let wait = at.saturating_sub((self.clock)());
                let timer = cx.background_executor().timer(wait);
                let task = cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |this, cx| {
                        this.wake = None;
                        this.sync.tick();
                        this.pump(cx);
                    });
                });
                (at, task)
            });
        }
    }

    /// Gives the answer of a call to `sync`.
    fn answer<R: 'static>(
        &self,
        call: Call<R>,
        cx: &mut Context<Self>,
        give: impl FnOnce(&mut MixerSync, Result<R, RpcError>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let answer = call.await;
            let _ = this.update(cx, |this, cx| {
                give(&mut this.sync, answer);
                this.pump(cx);
            });
        })
        .detach();
    }

    fn edit_done(&mut self, id: EditId, result: Result<(), EditError>, cx: &mut Context<Self>) {
        let ok = result.is_ok();
        match result {
            Ok(()) => {
                self.failure = Failure::default();
                cx.notify();
            }
            Err(EditError::Refused { error, document }) => {
                let failure = self.failure_of(&error, Some(Rc::new(*document)));
                self.fail(failure, cx);
            }
            Err(EditError::NotReady) => {
                self.fail(Failure::plain("The mixer is not ready."), cx);
            }
            Err(EditError::Interrupted) => {
                let text = "The mixer was turned off or restarted. Your last change may be lost.";
                self.fail(Failure::plain(text), cx);
            }
        }
        if let Some(waiting) = self.waiting.remove(&id) {
            // Nobody may care any more.
            let _ = waiting.send(ok);
        }
    }
}

/// The levels as measured last, read about 15 times a second for as long as this exists and
/// [is seen](Self::seen).
/// Give them to [`crate::widgets::meter::Meter`], which lets the bars fall.
pub struct MixerLevels {
    levels: Levels,
    mixer: WeakEntity<MixerStore>,
    /// `None`: nobody sees them.
    poll: Option<Task<()>>,
}

impl MixerLevels {
    fn new(mixer: WeakEntity<MixerStore>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            levels: Levels::new(),
            mixer,
            poll: None,
        };
        this.seen(true, cx);
        this
    }

    /// Whether the window that shows them can be seen: not in a hidden browser tab, nor
    /// minimized. If not, nothing is read, and the levels stay as they were.
    pub fn seen(&mut self, seen: bool, cx: &mut Context<Self>) {
        if seen == self.poll.is_some() {
            return;
        }
        self.poll = seen.then(|| Self::poll(self.mixer.clone(), cx));
    }

    fn poll(mixer: WeakEntity<MixerStore>, cx: &mut Context<Self>) -> Task<()> {
        let clock = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            // Timers are late by themselves, so each aims at a fixed point in time.
            let mut due = clock.now();
            loop {
                let call = mixer.read_with(cx, |m, _| m.running.then(|| m.client.levels()));
                let levels = match call {
                    Ok(Some(call)) => call.await.unwrap_or_default(),
                    Ok(None) => Levels::new(),
                    Err(_) => break,
                };
                if this.update(cx, |this, cx| this.set(levels, cx)).is_err() {
                    break;
                }
                let now = clock.now();
                while due <= now {
                    due += LEVELS;
                }
                clock.timer(due - now).await;
            }
        })
    }

    fn set(&mut self, levels: Levels, cx: &mut Context<Self>) {
        if self.levels != levels {
            self.levels = levels;
            cx.notify();
        }
    }

    /// Linear peaks (1 is full scale) in the order of the layout's audio channels; empty
    /// until the channel is measured.
    pub fn of(&self, channel: &str) -> &[f32] {
        self.levels.get(channel).map_or(&[], Vec::as_slice)
    }
}
