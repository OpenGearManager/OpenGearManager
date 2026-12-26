// SPDX-License-Identifier: MIT
//! The mock's audio mixer: behaves towards a client as the plugin does (docs/MIXER.md of ogm-plugin-mixer §6),
//! with a few audio devices and programs that exist only here. Document, checks and rules
//! are the plugin's own code (`ogm_mixer_model`).

use std::collections::{BTreeMap, BTreeSet};

use ogm_mixer_model::backend::{Device, Hrir, HrirKind, Levels, Probe, Stream};
use ogm_mixer_model::model::{
    Assign, Balance, Channel, ChannelStatus, Direction, Document, Effect, Layout, Op, Program,
    Route, RouteStatus, ScreenStatus, Snapshot, Status, StreamStatus, join,
};
use ogm_mixer_model::{DEVICE_ID, PLUGIN_ID, rules};
use ogm_plugin_api::schema::{Action, Control, DeviceClass, Field, Kind, ScreenCaps, Unit};
use ogm_plugin_api::{
    Connection, DeviceDescriptor, DeviceId, DeviceInfo, Event, Management, Platform, PluginKind,
    PluginManifest, PluginSource, Values,
};
use ogm_protocol::api::PluginInfo;
use ogm_protocol::rpc::{RpcError, to_value};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::MockDevice;
use crate::model::mixer::{identity, remember_program};

/// The headset of the mock, by `node.name`.
pub const HEADSET: &str = "alsa_output.usb-SteelSeries_Arctis_Nova_Pro_Wireless-00.analog-stereo";
pub const SPEAKERS: &str = "alsa_output.pci-0000_00_1f.3.analog-surround-51";
pub const MICROPHONE: &str = "alsa_input.usb-SteelSeries_Arctis_Nova_Pro_Wireless-00.mono-fallback";
/// A headset with a dial and a screen in its base station.
pub const STATION: &str = "steelseries:arctis-nova-pro-wireless:0";

fn audio_devices() -> Vec<Device> {
    use Direction::{Input, Output};
    let stereo = Layout::Stereo.positions();
    let device = |name: &str, description: &str, direction, positions: &[&str]| Device {
        name: name.into(),
        description: description.into(),
        direction,
        positions: positions.iter().map(|p| (*p).to_owned()).collect(),
        is_virtual: name == "rnnoise_source",
        follows_default: false,
    };
    vec![
        device(HEADSET, "Arctis Nova Pro Wireless", Output, stereo),
        device(
            SPEAKERS,
            "Built-in Audio Analog Surround 5.1",
            Output,
            Layout::Surround51.positions(),
        ),
        device(
            "alsa_output.pci-0000_01_00.1.hdmi-stereo",
            "HDMI Monitor",
            Output,
            stereo,
        ),
        device(
            MICROPHONE,
            "Arctis Nova Pro Wireless Microphone",
            Input,
            &["MONO"],
        ),
        device(
            "alsa_input.usb-046d_HD_Pro_Webcam_C920-02.analog-stereo",
            "HD Pro Webcam C920",
            Input,
            stereo,
        ),
        device("rnnoise_source", "Noise Canceling Source", Input, &["MONO"]),
    ]
}

fn streams() -> Vec<Stream> {
    use Direction::{Input, Output};
    let stream = |id, pid, app: &str, binary: &str, direction| Stream {
        id,
        direction,
        node_name: app.into(),
        program: Program {
            binary: Some(binary.into()),
            app: Some(app.into()),
            ..Program::default()
        },
        target: None,
        pid: Some(pid),
        monitor: false,
        link_group: false,
        capture_sink: false,
    };
    let mut list = vec![
        stream(101, 4242, "Firefox", "firefox", Output),
        stream(102, 4310, "Spotify", "spotify", Output),
        stream(103, 4400, "WEBRTC VoiceEngine", "Discord", Output),
        stream(104, 5120, "Counter-Strike 2", "cs2", Output),
        stream(105, 4400, "WEBRTC VoiceEngine", "Discord", Input),
        stream(106, 6001, "OBS Studio", "obs", Input),
    ];
    list[1].program.flatpak = Some("com.spotify.Client".into());
    list[3].program.steam_app = Some("730".into());
    list
}

fn hrirs() -> Vec<Hrir> {
    let own = "/home/user/.local/share/opengearmanager/plugins/mixer/hrir";
    let file = |path: String, name: &str, kind, error: Option<&str>| Hrir {
        path,
        name: name.into(),
        kind,
        error: error.map(str::to_owned),
    };
    let sofa = |name: &str| {
        let path = format!("/usr/share/libmysofa/{name}.sofa");
        file(path, name, HrirKind::Sofa, None)
    };
    let wav = |name: &str, error| file(format!("{own}/{name}.wav"), name, HrirKind::HeSuVi, error);
    vec![
        sofa("default"),
        sofa("MIT_KEMAR_normal_pinna"),
        wav("gsx", None),
        wav("song", Some("has 2 channels; a HeSuVi file has 14")),
    ]
}

/// The mixer's entry in the plugin list.
pub fn plugin() -> PluginInfo {
    PluginInfo {
        manifest: PluginManifest {
            id: PLUGIN_ID.into(),
            name: "Audio mixer".into(),
            version: "0.1.0".into(),
            license: "MIT".into(),
            description: "Channels with their own volume, equalizer and output devices \
                          (PipeWire)"
                .into(),
            platforms: vec![Platform::from_os("linux")],
            usb_ids: Vec::new(),
            api_version: 1,
            kinds: vec![PluginKind::Driver, PluginKind::Actions],
        },
        source: Some(PluginSource::builtin()),
    }
}

/// The device [`STATION`], for the mixer's settings.
pub fn station() -> MockDevice {
    let percent = |key: &str, label: &str| {
        Field::new(key, label, Kind::int_with(0, 100, 1, Some(Unit::Percent)))
    };
    MockDevice {
        info: DeviceInfo {
            id: DeviceId::from_raw(STATION),
            plugin: "steelseries".into(),
            model: "arctis-nova-pro-wireless".into(),
            name: "Arctis Nova Pro Wireless".into(),
            vendor: "SteelSeries".into(),
            class: DeviceClass::Headset,
            serial: None,
            connection: Connection::Virtual,
        },
        management: Management::Managed,
        descriptor: DeviceDescriptor {
            class: DeviceClass::Headset,
            state: vec![
                percent("chatmix_game", "ChatMix game"),
                percent("chatmix_chat", "ChatMix chat"),
            ],
            controls: vec![
                Control::new("screen", "Screen").screen(ScreenCaps::new(128, 64).mono()),
            ],
            actions: vec![
                Action::new("control.draw", "Draw on a control"),
                Action::new("control.show", "Show on a control for a while"),
            ],
            ..DeviceDescriptor::default()
        },
        values: Values::new(),
        state: Values::from([
            ("chatmix_game".into(), 100.into()),
            ("chatmix_chat".into(), 100.into()),
        ]),
        error: None,
    }
}

/// As the core answers for a provider: always one code, and a text that begins with the kind.
fn refuse(kind: &str, text: impl std::fmt::Display) -> RpcError {
    RpcError::new(RpcError::UNSUPPORTED, format!("{kind}: {text}"))
}

fn params<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| refuse("invalid", format!("params: {e}")))
}

pub struct MockMixer {
    document: Document,
    on: bool,
    /// Without ever having been on there is no file, only what it would start with.
    stored: bool,
    revision: u64,
    world: u64,
    present: BTreeSet<String>,
    /// The parts of PipeWire there are.
    probe: Probe,
    /// What is wrong beside the document's own warnings.
    errors: Vec<String>,
    /// Streams sent somewhere by hand, until their program has a rule.
    by_hand: BTreeMap<u64, String>,
    last_status: Status,
    dial: Balance,
    /// The last [`Self::values`].
    values: Values,
    events: Vec<Event>,
    /// Stands for time in the meters, which are read about 15 times a second.
    reads: u32,
}

impl MockMixer {
    /// Off, and never turned on.
    pub fn new() -> Self {
        let devices = audio_devices();
        let find = |name| devices.iter().find(|d| d.name == name);
        let mut mixer = Self {
            document: Document::starter(find(HEADSET), find(MICROPHONE)),
            on: false,
            stored: false,
            revision: 1,
            world: 1,
            present: devices.iter().map(|d| d.name.clone()).collect(),
            probe: Probe {
                server: Some("PipeWire 1.6.12".into()),
                sofa: true,
                convolver: true,
            },
            errors: Vec::new(),
            by_hand: BTreeMap::new(),
            last_status: Status::default(),
            // As a headset says when it is connected.
            dial: Balance {
                game: 100,
                chat: 100,
            },
            values: Values::new(),
            events: Vec::new(),
            reads: 0,
        };
        mixer.values = mixer.values();
        mixer
    }

    pub fn running() -> Self {
        let mut mixer = Self::new();
        mixer.power(true);
        mixer
    }

    /// The virtual device as it is now.
    pub fn device(&self) -> MockDevice {
        let counter = |key: &str, label: &str| Field::new(key, label, Kind::int(0, i64::MAX));
        let mut state = vec![
            counter("revision", "Document revision"),
            counter("world", "Status revision"),
        ];
        for c in &self.document.channels {
            let volume = Kind::int_with(0, 100, 1, Some(Unit::Percent));
            let (id, name) = (&c.id, &c.name);
            state.push(Field::new(
                format!("{id}_volume"),
                format!("{name} volume"),
                volume,
            ));
            state.push(Field::new(
                format!("{id}_mute"),
                format!("{name} muted"),
                Kind::Bool,
            ));
        }
        MockDevice {
            info: DeviceInfo {
                id: DeviceId::from_raw(DEVICE_ID),
                plugin: PLUGIN_ID.into(),
                model: "mixer".into(),
                name: "Audio mixer".into(),
                vendor: "OpenGearManager".into(),
                class: DeviceClass::Other,
                serial: None,
                connection: Connection::Virtual,
            },
            management: if self.on {
                Management::Managed
            } else {
                Management::Unmanaged
            },
            descriptor: DeviceDescriptor {
                state,
                ..DeviceDescriptor::default()
            },
            values: Values::new(),
            state: self.values(),
            error: None,
        }
    }

    fn values(&self) -> Values {
        let mut values = Values::from([
            ("revision".into(), self.revision.into()),
            ("world".into(), self.world.into()),
        ]);
        for c in &self.document.channels {
            let percent = (c.volume * 100.0).round() as i64;
            values.insert(format!("{}_volume", c.id), percent.into());
            values.insert(format!("{}_mute", c.id), c.mute.into());
        }
        values
    }

    pub(super) fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    // ---- what tests do to it

    pub fn document(&self) -> &Document {
        &self.document
    }

    /// What managing and unmanaging the device does.
    pub fn power(&mut self, on: bool) {
        if on == self.on {
            return;
        }
        self.on = on;
        self.stored = true;
        self.by_hand.clear();
        // The revision goes on, so that an old number is never taken for a new one.
        if on {
            self.revision += 1;
        }
        self.world = 1;
        self.last_status = self.status();
        self.values = self.values();
    }

    /// Plugs an audio device in or out.
    pub fn plug(&mut self, name: &str, present: bool) {
        if present {
            self.present.insert(name.to_owned());
        } else {
            self.present.remove(name);
        }
        self.world_changed();
    }

    /// Another PipeWire: without a connection, or without some of its filters.
    pub fn set_probe(&mut self, probe: Probe) {
        self.probe = probe;
        self.world_changed();
    }

    /// What is wrong: while off, with the file of the mixer.
    pub fn set_errors(&mut self, errors: Vec<String>) {
        self.errors = errors;
        self.world_changed();
    }

    /// Turns the ChatMix dial.
    pub fn turn(&mut self, dial: Balance) {
        self.dial = dial;
        self.world_changed();
    }

    fn world_changed(&mut self) {
        if self.on {
            self.settle(false);
        }
    }

    /// Changes the document as another client or the file would. Panics if it is invalid.
    pub fn change(&mut self, change: impl FnOnce(&mut Document)) {
        let mut document = self.document.clone();
        change(&mut document);
        self.commit(document).expect("a valid change");
    }

    // ---- the plugin's side

    fn status(&self) -> Status {
        let mut probe = self.probe.clone();
        // Without a connection only the filters on disk are known.
        if !self.on {
            probe.server = None;
            return Status {
                probe,
                errors: self.errors.clone(),
                ..Status::default()
            };
        }
        let mut devices = audio_devices();
        devices.retain(|d| self.present.contains(&d.name));
        let streams = streams().into_iter().map(|s| {
            let by_hand =
                (self.by_hand.get(&s.id)).filter(|id| self.document.channel(id).is_some());
            let choice = rules::choose(&self.document, &s);
            let (channel, rule) = match (by_hand, choice) {
                (Some(id), _) => (Some(id.clone()), None),
                (None, Some(choice)) => (Some(choice.channel.to_owned()), choice.rule),
                (None, None) => (None, None),
            };
            StreamStatus {
                id: s.id,
                pid: s.pid,
                program: s.program,
                direction: s.direction,
                channel,
                rule,
            }
        });
        let channels = self.document.channels.iter().map(|c| {
            let way = match c.direction {
                Direction::Output => "ch",
                Direction::Input => "in",
            };
            ChannelStatus {
                id: c.id.clone(),
                node: Some(format!("ogm.{way}.{}", c.id)),
                routes: c.routes.iter().map(|r| self.route(c, r)).collect(),
            }
        });
        let screen = &self.document.screen.device;
        let ready = screen == STATION;
        Status {
            on: true,
            probe,
            devices,
            streams: streams.collect(),
            channels: channels.collect(),
            balance: self.document.balance.enabled.then_some(self.dial),
            screen: (!screen.is_empty()).then(|| ScreenStatus {
                ready,
                error: (!ready).then(|| "the device is not connected".into()),
            }),
            errors: (self.document.warnings().iter())
                .map(ToString::to_string)
                .chain(self.errors.iter().cloned())
                .collect(),
        }
    }

    fn route(&self, channel: &Channel, route: &Route) -> RouteStatus {
        let present = self.present.contains(&route.device);
        let on = present && route.enabled;
        let wrong_way = Self::wrong_way(channel, route).filter(|_| on);
        RouteStatus {
            device: route.device.clone(),
            present,
            active: on && wrong_way.is_none(),
            error: match wrong_way {
                Some(text) => Some(text.into()),
                None if on => Self::no_surround(channel, route),
                None => None,
            },
        }
    }

    /// Why a route does not play at all.
    fn wrong_way(channel: &Channel, route: &Route) -> Option<&'static str> {
        let wanted = route.device_direction(channel.direction);
        let device = audio_devices().into_iter().find(|d| d.name == route.device);
        if device.is_none_or(|d| d.direction == wanted) {
            return None;
        }
        Some(match wanted {
            Direction::Output => "this device is an input, not an output",
            Direction::Input => {
                "this device is an output: only `listen` leads from an input channel to one"
            }
        })
    }

    /// Why a route plays without its surround effect.
    fn no_surround(channel: &Channel, route: &Route) -> Option<String> {
        let effects = channel.effects.iter().chain(&route.effects);
        let mut surround = effects.filter_map(|e| match e {
            Effect::Surround(s) if s.enabled => Some(s),
            _ => None,
        });
        let path = &surround.next()?.hrir;
        let error = match hrirs().into_iter().find(|h| h.path == *path) {
            Some(file) => file.error?,
            None => "No such file or directory (os error 2)".into(),
        };
        Some(format!("no surround: {path}: {error}"))
    }

    /// Counts what changed and tells the clients.
    fn settle(&mut self, document_changed: bool) {
        if document_changed {
            self.revision += 1;
        }
        let status = self.status();
        if status != self.last_status {
            self.last_status = status;
            self.world += 1;
        }
        let now = self.values();
        let changed: Values = (now.iter())
            .filter(|(k, v)| self.values.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.values = now;
        if !changed.is_empty() {
            self.events.push(Event::StateChanged {
                device: DeviceId::from_raw(DEVICE_ID),
                values: changed,
            });
        }
    }

    fn commit(&mut self, document: Document) -> Result<(), RpcError> {
        if let Err(errors) = document.validate() {
            return Err(refuse("invalid", join(&errors)));
        }
        if document == self.document {
            return Ok(());
        }
        let shape = |d: &Document| -> Vec<_> {
            let channels = d.channels.iter();
            channels.map(|c| (c.id.clone(), c.name.clone())).collect()
        };
        let reshaped = shape(&document) != shape(&self.document);
        self.document = document;
        if !self.on {
            self.revision += 1;
            self.values = self.values();
            return Ok(());
        }
        self.settle(true);
        if reshaped {
            let device = DeviceId::from_raw(DEVICE_ID);
            self.events.push(Event::DescriptorChanged { device });
        }
        Ok(())
    }

    /// A method of the extension `mixer`.
    pub fn call(&mut self, method: &str, p: Value) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        struct Set {
            document: Document,
            #[serde(default)]
            revision: Option<u64>,
        }
        #[derive(Deserialize)]
        struct Patch {
            ops: Vec<Op>,
        }
        let known = ["get", "set", "patch", "status", "assign", "levels", "hrirs"];
        if !known.contains(&method) {
            return Err(refuse("unsupported", format!("unknown method `{method}`")));
        }
        match method {
            "status" => return to_value(self.status()),
            "hrirs" => return to_value(hrirs()),
            "levels" if !self.on => return Ok(json!({})),
            "assign" if !self.on => {
                return Err(refuse("off", "the mixer is off: turn it on first"));
            }
            "get" if !self.stored => {
                return to_value(Snapshot {
                    document: Document::starter(None, None),
                    revision: self.revision,
                });
            }
            _ if !self.stored => {
                let text = "the mixer was never turned on: turn it on first, which routes its \
                            channels to the default devices";
                return Err(refuse("off", text));
            }
            _ => {}
        }
        match method {
            "get" => {
                return to_value(Snapshot {
                    document: self.document.clone(),
                    revision: self.revision,
                });
            }
            "levels" => return to_value(self.levels()),
            "set" => {
                let Set { document, revision } = params(p)?;
                let current = self.revision;
                if let Some(given) = revision.filter(|r| *r != current) {
                    let text = format!(
                        "the document has changed: revision {given} was given, {current} is \
                         current"
                    );
                    return Err(refuse("stale", text));
                }
                self.commit(document)?;
            }
            "patch" => {
                let Patch { ops } = params(p)?;
                let mut document = self.document.clone();
                for (n, op) in ops.iter().enumerate() {
                    let applied = document.apply(op);
                    applied.map_err(|e| refuse("invalid", format!("ops[{n}]: {e}")))?;
                }
                self.commit(document)?;
            }
            _ => self.assign(params(p)?)?,
        }
        Ok(json!({ "revision": self.revision }))
    }

    fn assign(&mut self, a: Assign) -> Result<(), RpcError> {
        let bad = |text: String| refuse("invalid", text);
        let direction = (self.document.channel(&a.channel))
            .ok_or_else(|| bad(format!("no channel `{}`", a.channel)))?
            .direction;
        let mut program = a.program;
        let mut ids = Vec::new();
        if let Some(id) = a.stream {
            let stream = (streams().into_iter())
                .find(|s| s.id == id)
                .ok_or_else(|| bad(format!("no stream {id}")))?;
            if stream.direction != direction {
                let text = "one plays, the other records";
                let channel = &a.channel;
                return Err(bad(format!(
                    "stream {id} does not fit channel `{channel}`: {text}"
                )));
            }
            ids.push(id);
            if program.is_empty() {
                program = identity(&stream.program);
            }
        }
        let by_program = a.remember || ids.is_empty();
        if by_program {
            if program.is_empty() {
                let text = "the program is not known: give one of binary, app, flatpak";
                return Err(bad(text.into()));
            }
            let same =
                |s: &Stream| s.direction == direction && rules::matches(&program, &s.program);
            ids.extend(streams().into_iter().filter(same).map(|s| s.id));
        }
        if !a.remember {
            for id in ids {
                self.by_hand.insert(id, a.channel.clone());
            }
            self.settle(false);
            return Ok(());
        }
        for id in ids {
            self.by_hand.remove(&id);
        }
        let mut document = self.document.clone();
        remember_program(&mut document, program, a.channel);
        let before = self.revision;
        self.commit(document)?;
        if self.revision == before {
            self.settle(false);
        }
        Ok(())
    }

    fn levels(&mut self) -> Levels {
        self.reads = self.reads.wrapping_add(1);
        let t = f64::from(self.reads) / 15.0;
        let streams = self.status().streams;
        let level = |c: &Channel, n: usize| {
            let used = streams.iter().any(|s| s.channel.as_ref() == Some(&c.id));
            if c.mute || !(used || c.direction == Direction::Input) {
                return 0.0;
            }
            // A beat, something slower above it, and a flicker.
            let n = n as f64;
            let beat = (-((t * 2.0 + n * 0.02) % 1.0) * 4.0).exp();
            let swell = 0.5 + 0.5 * (t * 0.7 + c.id.len() as f64 + n).sin();
            let flicker = (t * 91.7 + n * 13.1).sin().abs();
            let level = (0.12 + 0.55 * beat * swell + 0.1 * flicker) * c.volume.powi(3);
            level.min(1.0) as f32
        };
        let channels = self.document.channels.iter();
        channels
            .map(|c| {
                let positions = c.layout.positions().len();
                (c.id.clone(), (0..positions).map(|n| level(c, n)).collect())
            })
            .collect()
    }
}

impl Default for MockMixer {
    fn default() -> Self {
        Self::new()
    }
}
