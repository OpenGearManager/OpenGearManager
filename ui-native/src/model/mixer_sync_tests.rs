// SPDX-License-Identifier: MIT
//! From the old TypeScript UI's `mixerSync.test.ts` (removed), with the same cases, times and numbers. The clock is
//! made up: [`World::advance`] is vitest's `advanceTimersByTimeAsync`.

use std::cell::Cell;

use ogm_mixer_model::model::Eq;

use super::*;
use crate::model::mixer::{self, add_route, move_channel, update_channel, update_effects};

const LATENCY: u64 = 10;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// A request on its way to the plugin, or its answer on the way back.
enum Mail {
    Get(Life),
    Set(Life, Document, u64),
    Patch(Life, String, Op),
    Got(Life, Result<Snapshot, RpcError>),
    SetDone(Life, Result<u64, RpcError>),
    Patched(Life, String, Op, Result<u64, RpcError>),
}

/// A plugin that answers after a while and counts revisions, and the sync that talks to it.
struct World {
    now: Rc<Cell<Duration>>,
    sync: MixerSync,
    mail: Vec<(Duration, Mail)>,
    // The plugin.
    document: Document,
    revision: u64,
    refuse: Option<String>,
    patches: Vec<(Duration, Op)>,
    sets: Vec<u64>,
    gets: u32,
    // What the sync told.
    /// Volume of the first channel with every change.
    seen: Vec<f64>,
    errors: Vec<RpcError>,
    edits: Vec<(EditId, Result<(), EditError>)>,
}

fn refused(message: &str) -> RpcError {
    RpcError::new(RpcError::UNSUPPORTED, message)
}

fn starter() -> Document {
    let mut d = Document::starter(None, None);
    for c in &mut d.channels[..3] {
        for device in ["a", "b"] {
            c.routes.push(Route {
                device: device.into(),
                listen: false,
                label: device.to_uppercase(),
                enabled: true,
                volume: 1.0,
                effects: Vec::new(),
            });
        }
    }
    d
}

impl World {
    /// With the document read.
    fn start() -> Self {
        let now = Rc::new(Cell::new(ms(1000)));
        let clock = now.clone();
        let mut w = Self {
            now,
            sync: MixerSync::new(Rc::new(move || clock.get())),
            mail: Vec::new(),
            document: starter(),
            revision: 1,
            refuse: None,
            patches: Vec::new(),
            sets: Vec::new(),
            gets: 0,
            seen: Vec::new(),
            errors: Vec::new(),
            edits: Vec::new(),
        };
        w.sync.load();
        w.advance(LATENCY);
        w.seen.clear();
        w
    }

    /// A change by somebody else.
    fn change(&mut self, change: impl FnOnce(&mut Document)) {
        change(&mut self.document);
        self.revision += 1;
    }

    fn send(&mut self, mail: Mail) {
        self.mail.push((self.now.get() + ms(LATENCY / 2), mail));
    }

    fn pump(&mut self) {
        while let Some(command) = self.sync.next_command() {
            match command {
                Command::Get(life) => {
                    self.gets += 1;
                    self.send(Mail::Get(life));
                }
                Command::Set {
                    life,
                    document,
                    revision,
                } => {
                    self.sets.push(revision);
                    self.send(Mail::Set(life, document, revision));
                }
                Command::Patch { life, key, op } => {
                    self.patches.push((self.now.get(), op.clone()));
                    self.send(Mail::Patch(life, key, op));
                }
                Command::Changed => {
                    if let Some(d) = self.sync.view() {
                        self.seen.push(d.channels[0].volume);
                    }
                }
                Command::Failed(e) => self.errors.push(e),
                Command::EditDone { id, result } => self.edits.push((id, result)),
            }
        }
    }

    fn plugin<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        match &self.refuse {
            Some(message) => Err(refused(message)),
            None => f(self),
        }
    }

    fn deliver(&mut self, mail: Mail) {
        match mail {
            Mail::Get(life) => {
                let snapshot = Snapshot {
                    document: self.document.clone(),
                    revision: self.revision,
                };
                self.send(Mail::Got(life, Ok(snapshot)));
            }
            Mail::Set(life, document, given) => {
                let answer = self.plugin(|w| {
                    let current = w.revision;
                    if given != current {
                        return Err(refused(&format!(
                            "stale: the document has changed: revision {given} was given, \
                             {current} is current"
                        )));
                    }
                    w.change(|d| *d = document);
                    Ok(w.revision)
                });
                self.send(Mail::SetDone(life, answer));
            }
            Mail::Patch(life, key, op) => {
                let answer = self.plugin(|w| {
                    let mut next = w.document.clone();
                    next.apply(&op).map_err(|e| refused(&e))?;
                    if next != w.document {
                        w.change(|d| *d = next);
                    }
                    Ok(w.revision)
                });
                self.send(Mail::Patched(life, key, op, answer));
            }
            Mail::Got(life, answer) => self.sync.got(life, answer),
            Mail::SetDone(life, answer) => self.sync.set_done(life, answer),
            Mail::Patched(life, key, op, answer) => self.sync.patched(life, &key, op, answer),
        }
    }

    fn advance(&mut self, by: u64) {
        let end = self.now.get() + ms(by);
        self.pump();
        loop {
            let mail = self.mail.iter().map(|(at, _)| *at).min();
            let wake = self.sync.next_wake();
            let Some(at) = mail.into_iter().chain(wake).min().filter(|at| *at <= end) else {
                break;
            };
            self.now.set(at.max(self.now.get()));
            match self.mail.iter().position(|(t, _)| *t <= at) {
                Some(n) => {
                    let (_, mail) = self.mail.remove(n);
                    self.deliver(mail);
                }
                None => self.sync.tick(),
            }
            self.pump();
        }
        self.now.set(end);
    }

    fn live(&mut self, op: Op) {
        self.sync.live(op);
        self.pump();
    }

    fn volume(&mut self, channel: &str, value: f64) {
        self.live(volume(channel, value));
    }

    fn edit(&mut self, change: impl Fn(&mut Document) + 'static) -> EditId {
        let id = self.sync.edit(Rc::new(change));
        self.pump();
        id
    }

    fn announce(&mut self, revision: u64) {
        self.sync.announce(Some(revision));
        self.pump();
    }

    fn view(&self) -> &Document {
        self.sync.view().expect("a document")
    }

    fn shown(&self) -> f64 {
        self.view().channels[0].volume
    }

    fn result(&self, id: EditId) -> &Result<(), EditError> {
        let found = self.edits.iter().find(|(n, _)| *n == id);
        &found.expect("the edit is done").1
    }

    /// The message an edit was refused with.
    fn refusal(&self, id: EditId) -> &str {
        match self.result(id) {
            Err(EditError::Refused { error, .. }) => &error.message,
            other => panic!("{other:?}"),
        }
    }
}

fn volume(channel: &str, value: f64) -> Op {
    let channel = channel.into();
    Op::Volume { channel, value }
}

fn route_volume(route: usize, value: f64) -> Op {
    let channel = "game".into();
    Op::RouteVolume {
        channel,
        route,
        value,
    }
}

fn rename(name: &'static str) -> impl Fn(&mut Document) {
    move |d| update_channel(d, "game", |c| c.name = name.into())
}

fn mute_chat(d: &mut Document) {
    update_channel(d, "chat", |c| c.mute = true);
}

// ---- live operations

#[test]
fn live_operations_show_at_once_and_are_sent() {
    let mut w = World::start();
    w.volume("game", 0.5);
    assert_eq!(w.shown(), 0.5);
    w.advance(LATENCY);
    assert_eq!(w.document.channels[0].volume, 0.5);
    assert_eq!(w.sync.known_revision(), 2);
    // The echo of our own change needs no reading.
    w.announce(2);
    w.advance(100);
    assert_eq!(w.gets, 1);
}

#[test]
fn live_operations_are_throttled_per_control_and_the_last_value_always_arrives() {
    let mut w = World::start();
    let t0 = w.now.get();
    for i in 0..=100 {
        w.volume("game", f64::from(i) / 100.0);
        w.volume("chat", 1.0 - f64::from(i) / 100.0);
        w.advance(5);
    }
    w.volume("game", 0.123);
    w.advance(200);
    let game: Vec<_> = (w.patches.iter())
        .filter(|(_, op)| op.channel() == "game")
        .map(|(at, _)| *at)
        .collect();
    let seconds = (w.now.get() - ms(200) - t0).as_secs_f64();
    assert!(game.len() <= (seconds * 30.0).ceil() as usize + 2);
    assert!(game.len() > 8, "{}", game.len());
    assert!(game.windows(2).all(|t| t[1] - t[0] >= INTERVAL));
    let volumes = [0, 1].map(|n| w.document.channels[n].volume);
    assert_eq!(volumes, [0.123, 0.0]);
    assert_eq!(w.shown(), 0.123);
}

#[test]
fn live_operations_are_not_pulled_back_by_their_echo() {
    let mut w = World::start();
    for i in 1..=40 {
        w.volume("game", f64::from(i) / 40.0);
        // Every change is announced as it happens, in the middle of the drag.
        w.announce(w.revision);
        w.advance(7);
    }
    w.advance(200);
    assert!(w.seen.is_sorted(), "{:?}", w.seen);
    assert_eq!(w.seen.last(), Some(&1.0));
    assert_eq!(w.document.channels[0].volume, 1.0);
}

#[test]
fn live_operations_let_changes_from_elsewhere_in_but_not_over_the_control_in_hand() {
    let mut w = World::start();
    w.volume("game", 0.5);
    w.change(|d| {
        d.channels[0].volume = 0.9;
        mute_chat(d);
    });
    w.volume("game", 0.4);
    w.announce(w.revision);
    for _ in 0..30 {
        w.advance(5);
        assert_eq!(w.shown(), 0.4);
    }
    assert!(w.view().channels[1].mute);
    // Afterwards the control follows again.
    w.change(|d| d.channels[0].volume = 0.7);
    w.announce(w.revision);
    w.advance(LATENCY);
    assert_eq!(w.shown(), 0.7);
}

#[test]
fn live_operations_go_back_when_they_are_refused() {
    let mut w = World::start();
    w.refuse = Some("invalid: ops[0]: no".into());
    w.volume("game", 0.5);
    w.advance(100);
    assert_eq!(w.shown(), 1.0);
    assert_eq!(w.errors.len(), 1);
    assert_eq!(w.gets, 2);
}

#[test]
fn live_operations_follow_a_route_that_moved() {
    let mut w = World::start();
    w.live(route_volume(1, 0.5));
    w.advance(2);
    w.live(route_volume(1, 0.25));
    // Meanwhile the first route is removed.
    w.edit(|d| mixer::remove_route(d, "game", "a"));
    w.advance(200);
    let routes: Vec<_> = (w.document.channels[0].routes.iter())
        .map(|r| (r.device.as_str(), r.volume))
        .collect();
    assert_eq!(routes, [("b", 0.25)]);
    assert_eq!(*w.view(), w.document);
}

// ---- structural edits

#[test]
fn edits_are_sent_with_the_revision_one_after_the_other() {
    let mut w = World::start();
    let first = w.edit(rename("A"));
    let second = w.edit(|d| move_channel(d, "game", mixer::Step::Later));
    let names: Vec<_> = w.view().channels[..2].iter().map(|c| &c.name).collect();
    assert_eq!(names, ["Chat", "A"]);
    w.advance(100);
    assert!(w.result(first).is_ok() && w.result(second).is_ok());
    assert_eq!(w.sets, [1, 2]);
    let ids: Vec<_> = w.document.channels.iter().map(|c| &c.id).collect();
    assert_eq!(ids, ["chat", "game", "media", "mic"]);
    assert_eq!(*w.view(), w.document);
    assert_eq!(w.gets, 1);
}

#[test]
fn edits_come_after_the_live_changes_made_before_them() {
    let mut w = World::start();
    w.volume("game", 0.5);
    w.volume("game", 0.3);
    let id = w.edit(rename("A"));
    w.volume("game", 0.2);
    w.advance(200);
    assert!(w.result(id).is_ok());
    let game = &w.document.channels[0];
    assert_eq!((game.name.as_str(), game.volume), ("A", 0.2));
}

#[test]
fn edits_read_again_and_retry_once_when_stale() {
    let mut w = World::start();
    w.change(mute_chat);
    let id = w.edit(rename("A"));
    w.advance(100);
    assert!(w.result(id).is_ok());
    assert_eq!(w.sets, [1, 2]);
    assert_eq!(w.document.channels[0].name, "A");
    assert!(w.document.channels[1].mute);
}

#[test]
fn edits_fail_when_stale_again_or_refused() {
    let mut w = World::start();
    let stale = "stale: the document has changed: revision 1 was given, 9 is current";
    w.refuse = Some(stale.into());
    let id = w.edit(rename("A"));
    w.advance(100);
    assert_eq!(w.refusal(id), stale);
    assert_eq!(w.sets.len(), 2);
    let invalid = "invalid: channels[0].name: must not be empty";
    w.refuse = Some(invalid.into());
    let id = w.edit(rename(""));
    assert_eq!(w.view().channels[0].name, "");
    w.advance(100);
    assert_eq!(w.refusal(id), invalid);
    assert_eq!(w.sets.len(), 3);
    assert_eq!(w.view().channels[0].name, "Game");
    // The queue goes on.
    w.refuse = None;
    let id = w.edit(rename("B"));
    w.advance(100);
    assert!(w.result(id).is_ok());
    assert_eq!(w.document.channels[0].name, "B");
}

#[test]
fn forgets_everything_on_reset() {
    let mut w = World::start();
    w.volume("game", 0.5);
    w.sync.reset();
    w.pump();
    assert!(w.sync.view().is_none());
    w.advance(100);
    assert!(w.sync.view().is_none());
    // The next engine counts from the start.
    w.revision = 1;
    w.sync.load();
    w.advance(LATENCY);
    assert_eq!((w.sync.known_revision(), w.shown()), (1, 0.5));
}

/// The old test was about `share`, which kept equal parts of the document identical for
/// Solid. Here the whole document stays the same `Rc`, and no change is told.
#[test]
fn keeps_what_stayed_the_same() {
    let mut w = World::start();
    let before = w.sync.view().unwrap().clone();
    w.sync.announce(None);
    w.advance(LATENCY);
    assert_eq!(w.gets, 2);
    assert!(Rc::ptr_eq(&before, w.sync.view().unwrap()));
    assert!(w.seen.is_empty());
    w.volume("game", 0.5);
    assert!(!Rc::ptr_eq(&before, w.sync.view().unwrap()));
    assert_eq!(w.seen, [0.5]);
}

// ---- not in the old tests

/// The old UI dropped such a value.
#[test]
fn a_live_change_of_something_still_being_added_is_kept() {
    let mut w = World::start();
    w.edit(rename("A"));
    w.edit(|d| add_route(d, "game", "c", "C", false));
    w.live(route_volume(2, 0.5));
    assert_eq!(w.view().channels[0].routes[2].volume, 0.5);
    w.advance(200);
    assert_eq!(w.document.channels[0].routes[2].volume, 0.5);
    assert_eq!(*w.view(), w.document);
}

/// The old UI called it a success.
#[test]
fn an_edit_interrupted_by_a_reset_did_not_succeed() {
    let mut w = World::start();
    let ids = [w.edit(rename("A")), w.edit(rename("B"))];
    w.sync.reset();
    let late = w.edit(rename("C"));
    w.advance(100);
    for id in ids {
        assert_eq!(*w.result(id), Err(EditError::Interrupted));
    }
    assert_eq!(*w.result(late), Err(EditError::NotReady));
    assert!(w.sync.view().is_none());
}

/// The old UI forgot when it last sent a value once that was answered, so a daemon on the
/// same machine got every single step of a slow drag.
#[test]
fn live_operations_are_throttled_also_when_answers_are_quick() {
    let mut w = World::start();
    for i in 0..=30 {
        w.volume("game", f64::from(i) / 30.0);
        w.advance(16);
    }
    w.advance(100);
    let times: Vec<_> = w.patches.iter().map(|(at, _)| *at).collect();
    assert!(times.len() > 8);
    assert!(times.windows(2).all(|t| t[1] - t[0] >= INTERVAL));
    assert_eq!(w.document.channels[0].volume, 1.0);
    assert_eq!(*w.view(), w.document);
}

/// Both the effect's place and its route changed since the control was touched.
#[test]
fn live_changes_find_their_effect_or_are_dropped() {
    let mut w = World::start();
    let eq = |preamp_db| {
        Effect::Eq(Eq {
            enabled: true,
            preamp_db,
            bands: Vec::new(),
        })
    };
    w.edit(move |d| update_effects(d, "game", Some("b"), |e| e.push(eq(0.0))));
    w.advance(100);
    let preamp = |value| Op::Effect {
        channel: "game".into(),
        route: Some(1),
        index: 0,
        effect: eq(value),
    };
    w.live(preamp(-1.0));
    w.live(preamp(-2.0));
    w.edit(|d| mixer::remove_route(d, "game", "a"));
    w.advance(100);
    assert_eq!(w.document.channels[0].routes[0].effects, [eq(-2.0)]);
    assert_eq!(*w.view(), w.document);
    // Somebody else removes the route while a value waits for its time.
    let preamp = |value| Op::Effect {
        channel: "game".into(),
        route: Some(0),
        index: 0,
        effect: eq(value),
    };
    w.live(preamp(-3.0));
    w.advance(LATENCY);
    w.live(preamp(-4.0));
    w.change(|d| mixer::remove_route(d, "game", "b"));
    w.announce(w.revision);
    let sent = w.patches.len();
    w.advance(200);
    assert_eq!(w.patches.len(), sent);
    assert_eq!(*w.view(), w.document);
    assert_eq!(w.errors, []);
}
