// SPDX-License-Identifier: MIT
//! The mock's mixer behaves as the plugin's (from the old UI's `mockMixer.test.ts`).

use std::rc::Rc;

use futures::executor::block_on;
use futures::{FutureExt as _, StreamExt as _};
use ogm_mixer_model::DEVICE_ID;
use ogm_mixer_model::backend::Device;
use ogm_mixer_model::model::{
    Assign, Balance, Direction, Document, Effect, Op, Program, Route, Status, StreamStatus,
    Surround,
};
use ogm_plugin_api::{DeviceId, Event, Management};
use ogm_ui::backend::mixer::MixerClient;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::mock::mixer::{HEADSET, MICROPHONE, MockMixer};
use ogm_ui::backend::{Client, Update};
use serde_json::{Value, json};

struct Setup {
    mock: Rc<MockBackend>,
    client: Client,
    mixer: MixerClient,
    updates: futures::channel::mpsc::UnboundedReceiver<Update>,
}

fn setup() -> Setup {
    let mock = Rc::new(MockBackend::demo());
    let client = Client::new(mock.clone());
    Setup {
        mixer: client.mixer(),
        updates: client.updates(),
        client,
        mock,
    }
}

impl Setup {
    fn status(&self) -> Status {
        block_on(self.mixer.status()).unwrap()
    }

    fn stream(&self, id: u64) -> StreamStatus {
        let streams = self.status().streams;
        streams.into_iter().find(|s| s.id == id).unwrap()
    }

    fn revision(&self) -> u64 {
        block_on(self.mixer.get()).unwrap().revision
    }

    fn events(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(Some(update)) = self.updates.next().now_or_never() {
            if let Update::Event(event) = update {
                events.push(event);
            }
        }
        events
    }
}

fn volume(channel: &str, value: f64) -> Op {
    let channel = channel.into();
    Op::Volume { channel, value }
}

/// `serde_json::to_string(&Document::starter(…))` of ogm-mixer-model, and a
/// status: the types here must read and write the same JSON.
#[test]
fn the_types_fit_the_plugin() {
    let device = |name: &str, description: &str, direction| Device {
        name: name.into(),
        description: description.into(),
        direction,
        positions: vec![],
        is_virtual: false,
        follows_default: false,
    };
    let document = Document::starter(
        Some(&device("speakers", "Speakers", Direction::Output)),
        Some(&device("webcam", "Webcam", Direction::Input)),
    );
    let text = serde_json::to_string(&document).unwrap();
    assert!(text.starts_with(
        r#"{"version":1,"default_output":"media","default_input":"","take_default":true,"channels":[{"id":"game","name":"Game","direction":"output","layout":"7.1","volume":1.0,"mute":false,"icon":"gamepad","routes":[{"device":"speakers","label":"Speakers","enabled":true,"volume":1.0}]}"#
    ));
    let status = json!({
        "on": true,
        "probe": {"server": null, "sofa": true, "convolver": false},
        "devices": [{"name": "a", "description": "A", "direction": "input", "positions": ["MONO"], "virtual": true}],
        "streams": [{"id": 1, "pid": null, "binary": "x", "direction": "output", "channel": null}],
        "channels": [{"id": "game", "routes": [{"device": "a", "present": true, "active": false, "error": "e"}]}],
        "balance": {"game": 100, "chat": 40},
        "errors": [],
    });
    let read: Status = serde_json::from_value(status.clone()).unwrap();
    assert_eq!(serde_json::to_value(read).unwrap(), status);
}

#[test]
fn tells_where_the_dial_stands() {
    let mut s = setup();
    let dial = Balance {
        game: 40,
        chat: 100,
    };
    s.mock.with_mixer(|m| m.turn(dial));
    assert!(matches!(
        &s.events()[..],
        [Event::StateChanged { values, .. }] if values.contains_key("world")
    ));
    assert_eq!(s.status().balance, Some(dial));
    s.mock
        .with_mixer(|m| m.change(|d| d.balance.enabled = false));
    assert_eq!(s.status().balance, None);
}

#[test]
fn is_off_until_its_device_is_managed() {
    let mut mixer = MockMixer::new();
    let get = mixer.call("get", Value::Null).unwrap();
    assert!(get["document"]["channels"][0].get("routes").is_none());
    let e = mixer.call("patch", json!({"ops": []})).unwrap_err();
    assert!(e.message.starts_with("off: "), "{e}");

    let s = setup();
    let device = || DeviceId::from_raw(DEVICE_ID);
    let snapshot = block_on(s.mixer.get()).unwrap();
    assert!(
        snapshot
            .document
            .channels
            .iter()
            .all(|c| c.routes.len() == 1)
    );
    // Off, the file can still be read; the revision goes on.
    block_on(s.client.set_management(device(), Management::Unmanaged)).unwrap();
    let status = s.status();
    assert!(!status.on && status.devices.is_empty() && status.channels.is_empty());
    assert_eq!(block_on(s.mixer.get()).unwrap(), snapshot);
    assert!(block_on(s.mixer.levels()).unwrap().is_empty());
    block_on(s.client.set_management(device(), Management::Managed)).unwrap();
    assert!(s.revision() > snapshot.revision);
}

#[test]
fn counts_revisions_and_announces_them() {
    let mut s = setup();
    let before = s.revision();
    let mute = Op::Mute {
        channel: "chat".into(),
        value: true,
    };
    let ops = [volume("game", 0.5), mute];
    for _ in 0..2 {
        assert_eq!(block_on(s.mixer.patch(&ops)).unwrap().revision, before + 1);
    }
    let events = s.events();
    let [Event::StateChanged { device, values }] = &events[..] else {
        panic!("{events:?}");
    };
    assert_eq!(device.as_str(), DEVICE_ID);
    let expected = json!({"revision": before + 1, "game_volume": 50, "chat_mute": true});
    assert_eq!(serde_json::to_value(values).unwrap(), expected);
    let state = block_on(s.client.state(device.clone())).unwrap();
    assert_eq!(state["game_volume"], 50);
    assert_eq!(state["media_volume"], 100);
}

#[test]
fn refuses_what_the_plugin_refuses() {
    let s = setup();
    let before = block_on(s.mixer.get()).unwrap();
    let (old, now) = (before.revision - 1, before.revision);
    let stale = block_on(s.mixer.set(&before.document, Some(old))).unwrap_err();
    assert_eq!(
        stale.message,
        format!("stale: the document has changed: revision {old} was given, {now} is current")
    );
    let ops = [volume("game", 0.1), volume("nope", 0.1)];
    let e = block_on(s.mixer.patch(&ops)).unwrap_err();
    assert_eq!(e.message, "invalid: ops[1]: no channel `nope`");
    let e = block_on(s.mixer.patch(&[volume("game", 2.0)])).unwrap_err();
    assert_eq!(
        e.message,
        "invalid: channels[0].volume: must be 0 to 1, is 2"
    );
    let e = block_on(s.mixer.assign(&Assign {
        stream: Some(105),
        channel: "game".into(),
        ..Assign::default()
    }))
    .unwrap_err();
    assert!(
        e.message.starts_with("invalid: stream 105 does not fit"),
        "{e}"
    );
    let e = block_on(s.client.extension_call("mixer", "nope", Value::Null)).unwrap_err();
    assert!(e.message.starts_with("unsupported: "), "{e}");
    assert_eq!(block_on(s.mixer.get()).unwrap(), before);
}

#[test]
fn moves_programs_for_now_or_by_rule() {
    let s = setup();
    assert_eq!(s.stream(101).channel.as_deref(), Some("media"));
    let revision = s.revision();
    let assign = |stream, program, remember, channel: &str| {
        let channel = channel.into();
        let a = Assign {
            stream,
            program,
            channel,
            remember,
        };
        block_on(s.mixer.assign(&a)).unwrap().revision
    };
    let anyone = Program::default;
    assert_eq!(assign(Some(101), anyone(), false, "chat"), revision);
    assert_eq!(s.stream(101).channel.as_deref(), Some("chat"));
    assign(Some(102), anyone(), true, "chat");
    let rules = block_on(s.mixer.get()).unwrap().document.rules;
    assert_eq!(
        rules[0].program.flatpak.as_deref(),
        Some("com.spotify.Client")
    );
    assert_eq!(s.stream(102).rule, Some(0));
    let firefox = Program {
        binary: Some("firefox".into()),
        ..anyone()
    };
    assign(None, firefox, true, "game");
    assert_eq!(s.stream(101).channel.as_deref(), Some("game"));
    assert_eq!(s.stream(102).rule, Some(1));
}

#[test]
fn notices_devices_that_come_and_go() {
    let mut s = setup();
    let count = s.status().devices.len();
    s.mock.with_mixer(|m| m.plug(HEADSET, false));
    assert_eq!(s.status().devices.len(), count - 1);
    let route = &s.status().channels[0].routes[0];
    assert!(!route.present && !route.active);
    assert_eq!(s.events().len(), 1);
    s.mock.with_mixer(|m| m.plug(HEADSET, true));
    let route = &s.status().channels[0].routes[0];
    assert!(route.present && route.active);
}

#[test]
fn says_why_a_route_is_dry_or_does_not_play() {
    let s = setup();
    let surround = |hrir: &str| {
        let effect = Effect::Surround(Surround {
            enabled: true,
            hrir: hrir.into(),
            gain_db: 0.0,
        });
        s.mock
            .with_mixer(|m| m.change(|d| d.channels[0].routes[0].effects = vec![effect]));
        s.status().channels[0].routes[0].clone()
    };
    assert_eq!(surround("/usr/share/libmysofa/default.sofa").error, None);
    let dry = surround("/nowhere.sofa");
    assert!(dry.active && dry.error.unwrap().contains("no surround: /nowhere.sofa"));
    // Listening takes the word for it.
    for (listen, active) in [(false, false), (true, true)] {
        let route = Route {
            device: HEADSET.into(),
            listen,
            label: String::new(),
            enabled: true,
            volume: 1.0,
            effects: vec![],
        };
        s.mock.with_mixer(|m| {
            m.change(|d| {
                d.channels[3].routes.retain(|r| r.device == MICROPHONE);
                d.channels[3].routes.push(route);
            })
        });
        let status = &s.status().channels[3].routes[1];
        assert_eq!(status.active, active);
        assert_eq!(status.error.is_none(), active);
    }
}

#[test]
fn has_levels_for_every_audio_channel() {
    let s = setup();
    let mute = Op::Mute {
        channel: "media".into(),
        value: true,
    };
    block_on(s.mixer.patch(&[mute])).unwrap();
    let levels = block_on(s.mixer.levels()).unwrap();
    let counts: Vec<_> = levels
        .iter()
        .map(|(id, l)| (id.as_str(), l.len()))
        .collect();
    assert_eq!(counts, [("chat", 2), ("game", 8), ("media", 2), ("mic", 2)]);
    assert_eq!(levels["media"], [0.0, 0.0]);
    assert!(levels["mic"].iter().all(|l| *l > 0.0 && *l <= 1.0));
    assert_eq!(block_on(s.mixer.hrirs()).unwrap().len(), 4);
}
