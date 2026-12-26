// SPDX-License-Identifier: MIT
//! The mixer's store over the mock mixer, with a daemon that takes a while to answer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use futures::FutureExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use futures::future::LocalBoxFuture;
use gpui_kit::{AppContext as _, BackgroundExecutor, Entity, TestAppContext};
use ogm_mixer_model::DEVICE_ID;
use ogm_mixer_model::model::{Assign, Direction, Document, Effect, Eq, Layout, Op, StreamStatus};
use ogm_plugin_api::DeviceId;
use ogm_protocol::rpc::RpcError;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::mock::mixer::STATION;
use ogm_ui::backend::{Backend, Client, Connection, Update};
use ogm_ui::mixer_store::{MixerEvent, MixerStore, Stage};
use ogm_ui::model::mixer::{add_channel, delete_channel, new_channel, update_channel};
use ogm_ui::route::Route;
use ogm_ui::store::Store;
use ogm_ui::widgets::meter::{Meter, height};
use serde_json::{Value, json};

type Rewrite = Box<dyn Fn(&mut Value)>;

/// The mock, whose answers arrive after `latency`.
struct SlowBackend {
    mock: Rc<MockBackend>,
    executor: BackgroundExecutor,
    latency: Cell<Duration>,
    /// Changes the answers of one method, named as in [`MockBackend::calls`].
    rewrite: RefCell<Option<(&'static str, Rewrite)>>,
}

impl Backend for SlowBackend {
    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> LocalBoxFuture<'static, Result<Value, RpcError>> {
        let name = match (&params["extension"], &params["method"]) {
            (Value::String(extension), Value::String(method)) => format!("{extension}/{method}"),
            _ => method.to_owned(),
        };
        let mut answer = self.mock.call(method, params).now_or_never();
        if let (Some(Ok(value)), Some((of, change))) = (&mut answer, &*self.rewrite.borrow())
            && *of == name
        {
            change(value);
        }
        let timer = self.executor.timer(self.latency.get());
        async move {
            timer.await;
            answer.expect("the mock answers at once")
        }
        .boxed_local()
    }

    fn updates(&self) -> UnboundedReceiver<Update> {
        self.mock.updates()
    }
}

struct Setup {
    mock: Rc<MockBackend>,
    backend: Rc<SlowBackend>,
    mixer: Entity<MixerStore>,
    events: Rc<RefCell<Vec<MixerEvent>>>,
    _subscription: gpui_kit::Subscription,
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Lets time pass in small steps, so that timers which follow each other all run.
fn pass(cx: &TestAppContext, time: u64) {
    cx.run_until_parked();
    for _ in 0..time {
        cx.executor().advance_clock(ms(1));
        cx.run_until_parked();
    }
}

/// Nothing was read yet.
fn made(mock: MockBackend, cx: &mut TestAppContext) -> Setup {
    let mock = Rc::new(mock);
    let backend = Rc::new(SlowBackend {
        mock: mock.clone(),
        executor: cx.executor(),
        latency: Cell::new(ms(4)),
        rewrite: RefCell::default(),
    });
    let client = Client::new(backend.clone());
    let events = Rc::new(RefCell::new(Vec::new()));
    let seen = events.clone();
    let (mixer, subscription) = cx.update(|cx| {
        let store = cx.new(|cx| Store::new(client, Route::Devices, cx));
        let mixer = cx.new(|cx| MixerStore::new(store, cx));
        let subscription = cx.subscribe(&mixer, move |_, e: &MixerEvent, _| {
            seen.borrow_mut().push(e.clone());
        });
        (mixer, subscription)
    });
    Setup {
        mock,
        backend,
        mixer,
        events,
        _subscription: subscription,
    }
}

/// On, with everything read.
fn setup(cx: &mut TestAppContext) -> Setup {
    let s = made(MockBackend::demo(), cx);
    pass(cx, 30);
    s
}

impl Setup {
    fn read<R>(&self, cx: &TestAppContext, f: impl FnOnce(&MixerStore) -> R) -> R {
        self.mixer.read_with(cx, |m, _| f(m))
    }

    fn document(&self, cx: &TestAppContext) -> Document {
        self.read(cx, |m| (**m.document().expect("a document")).clone())
    }

    fn stage(&self, cx: &TestAppContext) -> Stage {
        self.read(cx, MixerStore::stage)
    }

    /// Makes an edit, waits for it and says whether it was made.
    fn edit(&self, cx: &mut TestAppContext, change: impl Fn(&mut Document) + 'static) -> bool {
        let task = self.mixer.update(cx, |m, cx| m.edit(change, cx));
        pass(cx, 50);
        task.now_or_never().expect("done")
    }

    fn power(&self, cx: &mut TestAppContext, on: bool) {
        self.mixer.update(cx, |m, cx| m.power(on, cx));
    }

    /// The messages shown so far.
    fn messages(&self) -> Vec<String> {
        let text = |e: MixerEvent| match e {
            MixerEvent::Failed(failure) => failure.text(),
            MixerEvent::Moved { text, .. } => text,
        };
        self.events.take().into_iter().map(text).collect()
    }

    fn stream(&self, cx: &TestAppContext, id: u64) -> StreamStatus {
        let find = |m: &MixerStore| m.streams().iter().find(|s| s.id == id).cloned();
        self.read(cx, find).expect("the stream")
    }

    /// The parameters of every call of a method of the mixer so far.
    fn sent(&self, method: &str) -> Vec<Value> {
        let calls = self.mock.calls(&format!("mixer/{method}"));
        calls.into_iter().map(|mut p| p["params"].take()).collect()
    }

    fn titles(&self, cx: &TestAppContext) -> Vec<&'static str> {
        let problems = self.read(cx, MixerStore::problems);
        problems.iter().map(|p| p.title).collect()
    }
}

fn refused(message: &str) -> RpcError {
    RpcError::new(RpcError::UNSUPPORTED, message)
}

#[gpui_kit::test]
fn reads_status_document_and_files(cx: &mut TestAppContext) {
    let s = made(MockBackend::demo(), cx);
    assert_eq!(s.stage(cx), Stage::Absent);
    pass(cx, 5);
    assert_eq!(s.stage(cx), Stage::Loading);
    pass(cx, 30);
    assert_eq!(s.stage(cx), Stage::On);
    let wanted = s.mock.with_mixer(|m| m.document().clone());
    assert_eq!(s.document(cx), wanted);
    assert_eq!(s.read(cx, |m| m.hrirs().map(<[_]>::len)), Some(4));
    assert_eq!(s.read(cx, |m| m.devices(Direction::Output).count()), 3);
    assert!(s.titles(cx).is_empty());
    s.read(cx, |m| {
        let route = &m.document().unwrap().channels[0].routes[0];
        assert_eq!(m.route_label(route), "Arctis Nova Pro Wireless");
        assert!(m.route_device(route).is_some());
        assert_eq!(m.route_error("game", route), None);
    });
    for method in ["status", "get", "hrirs"] {
        assert_eq!(s.mock.calls(&format!("mixer/{method}")).len(), 1);
    }
}

#[gpui_kit::test]
fn a_drag_shows_at_once_and_is_sent_30_times_a_second(cx: &mut TestAppContext) {
    let s = setup(cx);
    for i in 0..=50 {
        let value = f64::from(i) / 100.0;
        s.mixer.update(cx, |m, cx| m.set_volume("game", value, cx));
        assert_eq!(s.document(cx).channels[0].volume, value);
        pass(cx, 10);
        // Its own echo does not pull it back.
        assert_eq!(s.document(cx).channels[0].volume, value);
    }
    pass(cx, 60);
    let sent = s.sent("patch");
    assert!((10..=18).contains(&sent.len()), "{}", sent.len());
    let last = json!({"ops": [{"op": "volume", "channel": "game", "value": 0.5}]});
    assert_eq!(sent.last(), Some(&last));
    let theirs = s.mock.with_mixer(|m| m.document().clone());
    assert_eq!(theirs.channels[0].volume, 0.5);
    assert_eq!(s.document(cx), theirs);
    assert_eq!(s.mock.calls("mixer/get").len(), 1);
    assert!(s.messages().is_empty());
}

#[gpui_kit::test]
fn changes_from_elsewhere_arrive(cx: &mut TestAppContext) {
    let s = setup(cx);
    s.mock.with_mixer(|m| {
        m.change(|d| update_channel(d, "chat", |c| c.name = "Voice".into()));
    });
    pass(cx, 30);
    assert_eq!(s.document(cx).channels[1].name, "Voice");
}

#[gpui_kit::test]
fn an_edit_is_made_or_refused_in_plain_words(cx: &mut TestAppContext) {
    let s = setup(cx);
    let d = s.document(cx);
    let web = new_channel(&d, "Web", Direction::Output, Layout::Stereo, None);
    assert!(s.edit(cx, move |d| add_channel(d, web.clone())));
    assert_eq!(s.document(cx).channels[4].id, "web");

    let nameless = |d: &mut Document| {
        delete_channel(d, "chat");
        update_channel(d, "web", |c| c.volume = 2.0);
    };
    assert!(!s.edit(cx, nameless));
    // The document is as before, but the text knows the one that was refused.
    assert_eq!(s.document(cx).channels.len(), 5);
    let [MixerEvent::Failed(failure)] = &s.events.take()[..] else {
        panic!("one message");
    };
    assert_eq!(failure.text(), "Web, volume: must be 0 to 1, is 2");
    assert_eq!(failure.text_without(&["channels[3]"]), None);
    assert!(failure.text_without(&["channels[2]"]).is_some());
    let at = |cx: &TestAppContext| {
        let error = |m: &MixerStore| m.error_at("channels[3].volume").map(str::to_owned);
        s.read(cx, error)
    };
    assert_eq!(at(cx).as_deref(), Some("must be 0 to 1, is 2"));
    assert!(s.edit(cx, |d| d.take_default = false));
    assert_eq!(at(cx), None);
}

#[gpui_kit::test]
fn a_refused_control_goes_back(cx: &mut TestAppContext) {
    let s = setup(cx);
    s.mock
        .fail_next("mixer/patch", refused("invalid: ops[0]: no channel `chat`"));
    s.mixer.update(cx, |m, cx| m.set_mute("chat", true, cx));
    assert!(s.document(cx).channels[1].mute);
    pass(cx, 30);
    assert!(!s.document(cx).channels[1].mute);
    assert_eq!(s.messages(), ["no channel `chat`"]);
}

/// The equalizer's switch travels with its bands; other effects have a switch of their own.
#[gpui_kit::test]
fn effects_are_switched(cx: &mut TestAppContext) {
    let s = setup(cx);
    let eq = Effect::Eq(Eq {
        enabled: true,
        preamp_db: -3.0,
        bands: Vec::new(),
    });
    let later: Effect = serde_json::from_value(json!({"type": "reverb"})).unwrap();
    let both = vec![eq, later];
    assert!(s.edit(cx, move |d| d.channels[2].effects = both.clone()));
    s.mixer.update(cx, |m, cx| {
        m.set_effect_enabled("media", None, 0, false, cx);
        m.set_effect_enabled("media", None, 1, false, cx);
        m.set_route_enabled("media", 0, false, cx);
        m.set_route_volume("media", 0, 0.5, cx);
    });
    pass(cx, 30);
    let sent = s.sent("patch");
    let ops: Vec<_> = sent.iter().map(|p| p["ops"][0]["op"].clone()).collect();
    let names = ["effect", "effect_enabled", "route_enabled", "route_volume"];
    assert_eq!(ops, names);
    assert_eq!(sent[0]["ops"][0]["effect"]["preamp_db"], -3.0);
    assert_eq!(s.mock.with_mixer(|m| m.document().clone()), s.document(cx));
    // An effect that this version does not know is a problem, in words.
    let problems = s.read(cx, MixerStore::problems);
    assert_eq!(problems[0].title, "Something does not work fully");
    assert_eq!(
        problems[0].details,
        ["Media, effect 2: effect type `reverb` is not known, skipped"]
    );
}

#[gpui_kit::test]
fn is_turned_off_and_on(cx: &mut TestAppContext) {
    let s = setup(cx);
    s.power(cx, false);
    assert!(s.read(cx, MixerStore::is_switching));
    pass(cx, 40);
    assert!(!s.read(cx, MixerStore::is_switching));
    assert_eq!(s.stage(cx), Stage::Off);
    assert!(s.read(cx, |m| m.document().is_none()));
    assert!(!s.edit(cx, |d| d.channels.clear()));
    assert_eq!(s.messages(), ["The mixer is not ready."]);

    s.power(cx, true);
    pass(cx, 40);
    assert_eq!(s.stage(cx), Stage::On);
    assert!(!s.read(cx, MixerStore::is_switching));
    let sent = s.mock.calls("device.manage");
    let one = |management| json!({ "device": DEVICE_ID, "management": management });
    assert_eq!(sent, [one("unmanaged"), one("managed")]);

    s.mock.fail_next("device.manage", refused("not allowed"));
    s.power(cx, false);
    pass(cx, 40);
    assert_eq!(s.stage(cx), Stage::On);
    assert!(!s.read(cx, MixerStore::is_switching));
    assert_eq!(s.messages(), ["not allowed"]);
}

#[gpui_kit::test]
fn says_why_it_does_not_start(cx: &mut TestAppContext) {
    let s = setup(cx);
    s.power(cx, false);
    pass(cx, 40);
    let broken: Rewrite = Box::new(|v| v["error"] = "no PipeWire".into());
    s.backend.rewrite.replace(Some(("device.manage", broken)));
    s.power(cx, true);
    pass(cx, 40);
    assert_eq!(s.messages(), ["The mixer could not start: no PipeWire"]);
}

#[gpui_kit::test]
fn tells_what_is_missing(cx: &mut TestAppContext) {
    let s = setup(cx);
    let alone: Rewrite = Box::new(|v| v["probe"]["server"] = Value::Null);
    s.backend.rewrite.replace(Some(("mixer/status", alone)));
    s.mixer.update(cx, |m, cx| m.reload(cx));
    pass(cx, 30);
    assert_eq!(s.titles(cx), ["No connection to PipeWire"]);

    let bare: Rewrite = Box::new(|v| {
        v["probe"] = json!({"server": null, "sofa": false, "convolver": false});
        v["errors"] = json!(["channels[0].name: must not be empty"]);
    });
    s.backend.rewrite.replace(Some(("mixer/status", bare)));
    s.power(cx, false);
    pass(cx, 40);
    let titles = ["The mixer's file cannot be used", "Missing on this system"];
    assert_eq!(s.titles(cx), titles);
    let problems = s.read(cx, MixerStore::problems);
    assert_eq!(problems[0].details, ["Channel 1, name: must not be empty"]);
    assert_eq!(problems[1].details.len(), 3);
}

#[gpui_kit::test]
fn a_browser_without_rights_learns_why(cx: &mut TestAppContext) {
    let mut mock = MockBackend::demo();
    mock.read_only = true;
    let s = made(mock, cx);
    pass(cx, 30);
    assert_eq!(s.stage(cx), Stage::Failed);
    assert_eq!(s.titles(cx), ["The mixer does not answer"]);
    let error = s.read(cx, |m| m.load_error().map(str::to_owned));
    assert!(error.unwrap().contains("administrator"));
}

/// The old page showed its placeholder for ever.
#[gpui_kit::test]
fn a_document_that_cannot_be_read_is_an_error(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    mock.fail_next("mixer/get", refused("failed: busy"));
    let s = made(mock, cx);
    pass(cx, 30);
    assert_eq!(s.stage(cx), Stage::Failed);
    let problems = s.read(cx, MixerStore::problems);
    assert_eq!(problems[0].details, ["busy"]);
    s.mixer.update(cx, |m, cx| m.reload(cx));
    pass(cx, 30);
    assert_eq!(s.stage(cx), Stage::On);
    assert!(s.titles(cx).is_empty());
}

#[gpui_kit::test]
fn starts_anew_with_a_new_connection(cx: &mut TestAppContext) {
    let s = setup(cx);
    // An edit and a slow reading are on their way when the daemon goes away.
    s.backend.latency.set(ms(500));
    let edit = s.mixer.update(cx, |m, cx| m.edit(|d| d.rules.clear(), cx));
    s.mock
        .with_mixer(|m| m.plug(ogm_ui::backend::mock::mixer::HEADSET, false));
    pass(cx, 5);
    s.mock.connection(Connection::Disconnected("gone".into()));
    pass(cx, 5);
    assert_eq!(s.stage(cx), Stage::Absent);
    assert!(s.read(cx, |m| m.document().is_none()));
    assert_eq!(edit.now_or_never(), Some(false));
    assert_eq!(s.messages().len(), 1);
    s.backend.latency.set(ms(4));
    s.mock.connection(Connection::Demo);
    pass(cx, 40);
    assert_eq!(s.stage(cx), Stage::On);
    // The old reading comes too late.
    let readings = s.mock.calls("mixer/status").len();
    pass(cx, 600);
    assert_eq!(s.mock.calls("mixer/status").len(), readings);
    assert_eq!(s.stage(cx), Stage::On);
}

#[gpui_kit::test]
fn programs_are_moved_for_now_or_always(cx: &mut TestAppContext) {
    let s = setup(cx);
    let send = |id, channel: &str, remember, cx: &mut TestAppContext| {
        let stream = s.stream(cx, id);
        s.mixer.update(cx, |m, cx| {
            m.move_program(&stream, channel, remember, cx);
        });
        pass(cx, 40);
    };
    send(101, "mic", false, cx);
    let wrong = "Firefox plays sound; Microphone is an input channel.";
    assert_eq!(s.messages(), [wrong]);
    // It is there already.
    send(101, "media", false, cx);
    assert!(s.messages().is_empty());
    send(101, "chat", false, cx);
    assert_eq!(s.stream(cx, 101).channel.as_deref(), Some("chat"));
    let events = s.events.take();
    let [MixerEvent::Moved { text, always }] = &events[..] else {
        panic!("{events:?}");
    };
    assert_eq!(text, "Firefox plays in Chat for now.");
    let (stream, channel) = always.clone().unwrap();
    s.mixer
        .update(cx, |m, cx| m.move_program(&stream, &channel, true, cx));
    pass(cx, 40);
    assert_eq!(s.messages(), ["Firefox always plays in Chat."]);
    assert_eq!(s.stream(cx, 101).rule, Some(0));
    assert_eq!(s.document(cx).rules.len(), 1);
}

#[gpui_kit::test]
fn levels_are_read_while_somebody_looks(cx: &mut TestAppContext) {
    let s = setup(cx);
    let count = || s.mock.calls("mixer/levels").len();
    pass(cx, 200);
    assert_eq!(count(), 0);
    let levels = s.mixer.update(cx, MixerStore::levels);
    let same = s.mixer.update(cx, MixerStore::levels);
    assert_eq!(levels, same);
    pass(cx, 1000);
    let second = count();
    assert!((15..=17).contains(&second), "{second}");
    assert_eq!(levels.read_with(cx, |l, _| l.of("game").len()), 8);
    assert!(levels.read_with(cx, |l, _| l.of("nope").is_empty()));

    // The window is hidden, and comes back.
    levels.update(cx, |l, cx| l.seen(false, cx));
    pass(cx, 100);
    let before = count();
    pass(cx, 1000);
    assert_eq!(count(), before);
    levels.update(cx, |l, cx| l.seen(true, cx));
    pass(cx, 1000);
    assert!(count() > before + 13);

    // An answer that takes longer than a round: no second question meanwhile.
    s.backend.latency.set(ms(100));
    let before = count();
    pass(cx, 1000);
    let slow = count() - before;
    assert!((7..=9).contains(&slow), "{slow}");
    s.backend.latency.set(ms(4));

    drop(levels);
    pass(cx, 200);
    let before = count();
    pass(cx, 200);
    assert!(count() > before, "the other handle is still there");
    cx.update(|_| drop(same));
    pass(cx, 10);
    let before = count();
    pass(cx, 500);
    assert_eq!(count(), before);

    // Somebody looks again, and the mixer goes off.
    let levels = s.mixer.update(cx, MixerStore::levels);
    pass(cx, 100);
    assert!(count() > before);
    s.power(cx, false);
    pass(cx, 200);
    let before = count();
    pass(cx, 200);
    assert_eq!(count(), before);
    assert!(levels.read_with(cx, |l, _| l.of("game").is_empty()));
}

#[gpui_kit::test]
fn finds_devices_with_a_dial_or_a_screen(cx: &mut TestAppContext) {
    let s = setup(cx);
    let found = |cx: &TestAppContext| {
        s.read(cx, |m| {
            let has = |list: &[ogm_ui::mixer_store::NamedDevice]| {
                list.iter().any(|d| d.id.as_str() == STATION)
            };
            (has(m.dials()), has(m.screens()))
        })
    };
    assert_eq!(found(cx), (false, false));
    s.mixer.update(cx, |m, cx| m.look_for_accessories(cx));
    pass(cx, 30);
    assert_eq!(found(cx), (true, true));
    s.mock.remove(&DeviceId::from_raw(STATION));
    pass(cx, 30);
    assert_eq!(found(cx), (false, false));
}

/// The last test of the old UI's `mockMixer.test.ts`.
#[gpui_kit::test]
fn the_client_sends_what_the_documentation_says(cx: &mut TestAppContext) {
    let s = setup(cx);
    let mixer = Client::new(s.mock.clone()).mixer();
    let document = Document::starter(None, None);
    let mute = Op::Mute {
        channel: "game".into(),
        value: true,
    };
    let assign = Assign {
        stream: Some(5),
        channel: "game".into(),
        remember: true,
        ..Assign::default()
    };
    drop((mixer.get(), mixer.patch(&[mute]), mixer.assign(&assign)));
    drop(mixer.set(&document, Some(7)));
    let call = s.mock.calls("mixer/get").pop().unwrap();
    let whole = json!({"extension": "mixer", "method": "get", "params": null});
    assert_eq!(call, whole);
    let last = |method: &str| s.sent(method).pop();
    let set = json!({"document": document, "revision": 7});
    assert_eq!(last("set"), Some(set));
    let patch = json!({"ops": [{"op": "mute", "channel": "game", "value": true}]});
    assert_eq!(last("patch"), Some(patch));
    let assign = json!({"stream": 5, "channel": "game", "remember": true});
    assert_eq!(last("assign"), Some(assign));
}

// ---- the meters of the old UI's `mixer.test.ts`, which are in the widget now

#[test]
fn meters_are_even_in_db() {
    assert_eq!([0.0, 1.0, 2.0, 0.0001].map(height), [0.0, 1.0, 1.0, 0.0]);
    assert!((height(0.031_622_8) - 0.5).abs() < 5e-5);
}

#[gpui_kit::test]
fn meters_rise_at_once_fall_slowly_and_hold_the_peak(cx: &mut TestAppContext) {
    let meter = cx.update(|cx| cx.new(|cx| Meter::new(&["FL"], cx)));
    let set = |level: f32, cx: &mut TestAppContext| {
        meter.update(cx, |m, cx| {
            m.set(&[level], cx);
            m.bars().next().unwrap()
        })
    };
    assert_eq!(set(1.0, cx), (1.0, 1.0));
    cx.executor().advance_clock(ms(1));
    set(0.0, cx);
    cx.executor().advance_clock(ms(499));
    let (level, peak) = set(0.0, cx);
    assert!((level - 2.0 / 3.0).abs() < 1e-3, "{level}");
    assert_eq!(peak, 1.0);
    cx.executor().advance_clock(ms(1001));
    let (level, peak) = set(0.0, cx);
    assert!(level.abs() < 1e-6 && peak < 1.0, "{level} {peak}");
}
