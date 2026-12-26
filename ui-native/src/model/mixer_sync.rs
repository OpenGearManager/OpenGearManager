// SPDX-License-Identifier: MIT
//! Keeps a local mixer document in step with the plugin's (docs/MIXER.md of ogm-plugin-mixer §8).
//!
//! What the user sees is `view` = the last document of the plugin (`base`), then structural
//! edits on their way, then live operations on their way. An operation leaves the list only
//! when `base` contains it, so the echo of an older value never moves a fader under the hand.
//!
//! - Live operations ([`MixerSync::live`]) are sent with `patch`, per control at most every
//!   [`INTERVAL`] and one at a time; the last value is always sent.
//! - Structural edits ([`MixerSync::edit`]) are functions. They are sent with `set` and the
//!   known revision, one after the other, with live operations held back meanwhile (these
//!   name positions). If somebody else was faster, the document is read again and the edit
//!   made once more.
//!
//! This is a state machine that does nothing by itself: [`MixerSync::next_command`] tells what to
//! send or say, the answers come in with [`MixerSync::got`], [`MixerSync::set_done`] and
//! [`MixerSync::patched`], and [`MixerSync::tick`] is to be called at
//! [`MixerSync::next_wake`]. [`crate::mixer_store`] does so.

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use ogm_mixer_model::model::{Channel, Document, Effect, Op, Route, Snapshot};
use ogm_protocol::rpc::RpcError;

use super::mixer::{is_stale, op_key};

/// 30 changes a second.
pub const INTERVAL: Duration = Duration::from_millis(34);

/// The time since any fixed moment.
pub type Clock = Rc<dyn Fn() -> Duration>;

/// A change of the structure. It may be made several times, on different documents.
pub type Edit = Rc<dyn Fn(&mut Document)>;

/// Names an edit in [`Command::EditDone`].
pub type EditId = u64;

/// A request belongs to the life of the document it was made in: answers from before a
/// [`MixerSync::reset`] are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Life(u64);

/// What the owner has to do next.
#[derive(Debug)]
pub enum Command {
    /// Call `get`, then [`MixerSync::got`].
    Get(Life),
    /// Call `set`, then [`MixerSync::set_done`].
    Set {
        life: Life,
        document: Document,
        revision: u64,
    },
    /// Call `patch`, then [`MixerSync::patched`].
    Patch { life: Life, key: String, op: Op },
    /// The view, or whether there is one, changed.
    Changed,
    /// A live operation was refused, or the document cannot be read.
    Failed(RpcError),
    EditDone {
        id: EditId,
        result: Result<(), EditError>,
    },
}

/// Why an edit was not made.
#[derive(Debug, Clone, PartialEq)]
pub enum EditError {
    /// There is no document: the mixer is off or was not read yet.
    NotReady,
    /// The mixer went away before it answered.
    Interrupted,
    /// The plugin said no. `document` is what it was given, for the paths in the error.
    Refused {
        error: RpcError,
        document: Box<Document>,
    },
}

struct LiveOp {
    key: String,
    op: Op,
    /// What the positions in `op` meant.
    anchor: Anchor,
    /// `op` has a value that was not sent yet.
    dirty: bool,
    sending: bool,
    /// Revision that contains the last value sent.
    acked: Option<u64>,
    /// When to send, if it is waiting for that.
    timer: Option<Duration>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Anchor {
    device: Option<String>,
    effect: Option<String>,
}

struct PendingEdit {
    id: EditId,
    change: Edit,
    phase: Phase,
    retried: bool,
}

/// Where the first edit of the queue is.
enum Phase {
    /// Waits for the edits before it.
    Queued,
    /// Waits for live operations on their way.
    Quiet,
    /// Waits for the answer to `set`.
    Sent(Box<Document>),
    /// Was stale. Waits for a reading on its way, which may be from before the change.
    OldReading,
    /// Waits for the reading after that.
    Reading,
}

/// Which route and effect an operation names.
fn target(op: &Op) -> (Option<usize>, Option<usize>) {
    match op {
        Op::Volume { .. } | Op::Mute { .. } => (None, None),
        Op::RouteVolume { route, .. } | Op::RouteEnabled { route, .. } => (Some(*route), None),
        Op::Effect { route, index, .. } | Op::EffectEnabled { route, index, .. } => {
            (*route, Some(*index))
        }
    }
}

fn anchor_of(d: &Document, op: &Op) -> Anchor {
    let Some(channel) = d.channel(op.channel()) else {
        return Anchor::default();
    };
    let (route, index) = target(op);
    let route = route.map(|n| channel.routes.get(n));
    let effects = effects_of(channel, route);
    Anchor {
        device: route.flatten().map(|r| r.device.clone()),
        effect: index.and_then(|n| Some(effects.get(n)?.kind().to_owned())),
    }
}

/// The effects of the channel, or of the route if the operation names one.
fn effects_of<'a>(channel: &'a Channel, route: Option<Option<&'a Route>>) -> &'a [Effect] {
    match route {
        None => &channel.effects,
        Some(route) => route.map_or(&[], |r| &r.effects),
    }
}

/// The operation with the positions its target has in `d` now; `None` if that is gone.
fn retarget(d: &Document, op: &Op, anchor: &Anchor) -> Option<Op> {
    let channel = d.channel(op.channel())?;
    let mut next = op.clone();
    let (old_route, old_index) = target(op);
    let new_route = match old_route {
        Some(_) => {
            Some((channel.routes.iter()).position(|r| Some(&r.device) == anchor.device.as_ref())?)
        }
        None => None,
    };
    let effects = effects_of(channel, new_route.map(|n| channel.routes.get(n)));
    let is_it = |e: &Effect| Some(e.kind()) == anchor.effect.as_deref();
    let new_index = match old_index {
        Some(n) if effects.get(n).is_some_and(is_it) => Some(n),
        Some(_) => Some(effects.iter().position(is_it)?),
        None => None,
    };
    match &mut next {
        Op::Volume { .. } | Op::Mute { .. } => {}
        Op::RouteVolume { route, .. } | Op::RouteEnabled { route, .. } => *route = new_route?,
        Op::Effect { route, index, .. } | Op::EffectEnabled { route, index, .. } => {
            *route = new_route;
            *index = new_index?;
        }
    }
    Some(next)
}

/// Applies an operation to where its target is now, if it is there.
fn apply(d: &mut Document, o: &LiveOp) {
    if let Some(op) = retarget(d, &o.op, &o.anchor) {
        // It cannot fail: the target was found.
        let _ = d.apply(&op);
    }
}

pub struct MixerSync {
    clock: Clock,
    base: Option<Document>,
    revision: u64,
    shown: Option<Rc<Document>>,
    /// In the order in which the controls were first touched.
    ops: Vec<LiveOp>,
    /// When a value was last sent, by control. Kept beyond the operation: the daemon mostly
    /// answers before the next value comes.
    sent: BTreeMap<String, Duration>,
    /// Operations by the revision they made, waiting for the ones before.
    made: BTreeMap<u64, Op>,
    edits: VecDeque<PendingEdit>,
    last_edit: EditId,
    /// The newest revision heard of.
    wanted: u64,
    /// Read again whatever the revision.
    again: bool,
    /// A reading is on its way; `wanted` when it began.
    fetching: Option<u64>,
    /// Counts resets.
    life: u64,
    commands: VecDeque<Command>,
}

impl MixerSync {
    pub fn new(clock: Clock) -> Self {
        Self {
            clock,
            base: None,
            revision: 0,
            shown: None,
            ops: Vec::new(),
            sent: BTreeMap::new(),
            made: BTreeMap::new(),
            edits: VecDeque::new(),
            last_edit: 0,
            wanted: 0,
            again: false,
            fetching: None,
            life: 0,
            commands: VecDeque::new(),
        }
    }

    /// The document with the changes on their way. It stays the same `Rc` while nothing
    /// changes.
    pub fn view(&self) -> Option<&Rc<Document>> {
        self.shown.as_ref()
    }

    pub fn known_revision(&self) -> u64 {
        self.revision
    }

    /// What to do next; `None`: nothing until something happens.
    pub fn next_command(&mut self) -> Option<Command> {
        self.commands.pop_front()
    }

    /// When to call [`Self::tick`].
    pub fn next_wake(&self) -> Option<Duration> {
        self.ops.iter().filter_map(|o| o.timer).min()
    }

    /// Forgets everything: the mixer was turned off, or the connection is a new one.
    pub fn reset(&mut self) {
        self.life += 1;
        self.ops.clear();
        self.sent.clear();
        self.made.clear();
        self.base = None;
        self.revision = 0;
        self.wanted = 0;
        self.again = false;
        self.fetching = None;
        // What was not picked up yet would ask in vain.
        self.commands.retain(|command| {
            !matches!(
                command,
                Command::Get(_) | Command::Set { .. } | Command::Patch { .. }
            )
        });
        for edit in std::mem::take(&mut self.edits) {
            self.finish(edit.id, Err(EditError::Interrupted));
        }
        self.publish();
    }

    /// Reads the document now.
    pub fn load(&mut self) {
        if self.fetching.is_none() {
            self.again = false;
            self.fetching = Some(self.wanted);
            self.commands.push_back(Command::Get(Life(self.life)));
        }
    }

    /// The plugin says that its document has this revision; without one: it may have changed.
    pub fn announce(&mut self, revision: Option<u64>) {
        match revision {
            None => self.again = true,
            Some(revision) => self.wanted = self.wanted.max(revision),
        }
        self.follow();
    }

    /// A change of one control, shown at once.
    pub fn live(&mut self, op: Op) {
        let Some(shown) = &self.shown else { return };
        let anchor = anchor_of(shown, &op);
        let key = op_key(&op);
        match self.ops.iter_mut().find(|o| o.key == key) {
            Some(old) => {
                old.op = op;
                old.anchor = anchor;
                old.dirty = true;
                old.acked = None;
            }
            None => self.ops.push(LiveOp {
                key: key.clone(),
                op,
                anchor,
                dirty: true,
                sending: false,
                acked: None,
                timer: None,
            }),
        }
        self.publish();
        self.schedule(&key);
    }

    /// A structural edit, shown at once. [`Command::EditDone`] tells how it went.
    pub fn edit(&mut self, change: Edit) -> EditId {
        self.last_edit += 1;
        let id = self.last_edit;
        if self.base.is_none() {
            self.finish(id, Err(EditError::NotReady));
            return id;
        }
        self.edits.push_back(PendingEdit {
            id,
            change,
            phase: Phase::Queued,
            retried: false,
        });
        self.publish();
        self.advance();
        id
    }

    /// Sends what waited for its time.
    pub fn tick(&mut self) {
        let now = (self.clock)();
        let mut due = Vec::new();
        for o in &mut self.ops {
            if o.timer.is_some_and(|at| at <= now) {
                o.timer = None;
                due.push(o.key.clone());
            }
        }
        if self.edits.is_empty() {
            for key in due {
                self.flush(&key);
            }
        }
    }

    // ---- answers

    /// The answer to [`Command::Get`].
    pub fn got(&mut self, life: Life, answer: Result<Snapshot, RpcError>) {
        if life.0 != self.life {
            return;
        }
        let wanted = self.fetching.take().unwrap_or_default();
        match answer {
            Ok(s) => {
                self.adopt(s.document, s.revision);
                // Read once more only if it changed while it was read.
                if self.wanted == wanted {
                    self.wanted = self.revision;
                }
                self.follow();
            }
            Err(e) => {
                self.wanted = self.revision;
                self.commands.push_back(Command::Failed(e));
            }
        }
        self.advance();
    }

    /// The answer to [`Command::Set`].
    pub fn set_done(&mut self, life: Life, answer: Result<u64, RpcError>) {
        if life.0 != self.life {
            return;
        }
        let Some(mut edit) = self.edits.pop_front() else {
            return;
        };
        let Phase::Sent(document) = edit.phase else {
            self.edits.push_front(edit);
            return;
        };
        let result = match answer {
            Ok(revision) => {
                self.adopt(*document, revision);
                Ok(())
            }
            Err(e) if is_stale(&e) && !edit.retried => {
                edit.retried = true;
                edit.phase = Phase::OldReading;
                self.edits.push_front(edit);
                self.advance();
                return;
            }
            Err(error) => Err(EditError::Refused { error, document }),
        };
        self.publish();
        self.finish(edit.id, result);
        if self.edits.is_empty() {
            let keys: Vec<_> = self.ops.iter().map(|o| o.key.clone()).collect();
            for key in keys {
                self.schedule(&key);
            }
        }
        self.follow();
        self.advance();
    }

    /// The answer to [`Command::Patch`].
    pub fn patched(&mut self, life: Life, key: &str, op: Op, answer: Result<u64, RpcError>) {
        if life.0 != self.life {
            return;
        }
        let Some(o) = self.ops.iter_mut().find(|o| o.key == key) else {
            return;
        };
        o.sending = false;
        match answer {
            Ok(revision) => {
                if !o.dirty {
                    o.acked = Some(revision);
                }
                if revision > self.revision {
                    self.made.insert(revision, op);
                    self.wanted = self.wanted.max(revision);
                }
                self.settle();
                self.schedule(key);
                self.follow();
            }
            Err(e) => {
                // A newer value may still be good.
                if !o.dirty {
                    self.ops.retain(|o| o.key != key);
                }
                self.publish();
                self.schedule(key);
                self.commands.push_back(Command::Failed(e));
                self.announce(None);
            }
        }
        self.advance();
    }

    // ---- structural edits

    fn finish(&mut self, id: EditId, result: Result<(), EditError>) {
        self.commands.push_back(Command::EditDone { id, result });
    }

    /// Takes the first edit of the queue as far as it goes now.
    fn advance(&mut self) {
        loop {
            let busy = self.busy();
            let fetching = self.fetching.is_some();
            let Some(edit) = self.edits.front_mut() else {
                return;
            };
            match edit.phase {
                // What was changed before this edit goes first.
                Phase::Queued => {
                    edit.phase = Phase::Quiet;
                    let keys: Vec<_> = self.ops.iter().map(|o| o.key.clone()).collect();
                    for key in keys {
                        self.flush(&key);
                    }
                }
                Phase::Quiet if !busy => {
                    let change = edit.change.clone();
                    let Some(mut document) = self.current() else {
                        return;
                    };
                    change(&mut document);
                    self.commands.push_back(Command::Set {
                        life: Life(self.life),
                        document: document.clone(),
                        revision: self.revision,
                    });
                    self.edits[0].phase = Phase::Sent(Box::new(document));
                }
                Phase::OldReading if !fetching => {
                    edit.phase = Phase::Reading;
                    self.load();
                }
                Phase::Reading if !fetching => edit.phase = Phase::Quiet,
                _ => return,
            }
        }
    }

    /// The document with the operations the plugin has, but `base` does not show yet.
    fn current(&self) -> Option<Document> {
        let mut d = self.base.clone()?;
        for o in &self.ops {
            if o.acked.is_some() && !o.dirty {
                apply(&mut d, o);
            }
        }
        Some(d)
    }

    // ---- live operations

    /// Sends the control's value now or when its time has come.
    fn schedule(&mut self, key: &str) {
        let now = (self.clock)();
        let held_back = !self.edits.is_empty();
        let Some(o) = self.ops.iter_mut().find(|o| o.key == key) else {
            return;
        };
        if !o.dirty || o.sending || o.timer.is_some() || held_back {
            return;
        }
        match self.sent.get(key).map(|at| *at + INTERVAL) {
            Some(at) if at > now => o.timer = Some(at),
            _ => self.flush(key),
        }
    }

    fn flush(&mut self, key: &str) {
        let Some(n) = self.ops.iter().position(|o| o.key == key) else {
            return;
        };
        let o = &mut self.ops[n];
        if !o.dirty || o.sending {
            return;
        }
        o.timer = None;
        let place = |d: &Document| retarget(d, &o.op, &o.anchor);
        let Some(op) = self.base.as_ref().and_then(place) else {
            // It may be about something that an edit on its way adds.
            let comes =
                !self.edits.is_empty() && self.shown.as_ref().is_some_and(|d| place(d).is_some());
            if !comes {
                self.ops.remove(n);
                self.publish();
            }
            return;
        };
        o.dirty = false;
        o.sending = true;
        let now = (self.clock)();
        self.sent.retain(|_, at| *at + INTERVAL > now);
        self.sent.insert(key.to_owned(), now);
        self.commands.push_back(Command::Patch {
            life: Life(self.life),
            key: key.to_owned(),
            op,
        });
    }

    fn busy(&self) -> bool {
        self.ops.iter().any(|o| o.sending)
    }

    // ---- the document

    /// Reads the document if a newer one is known, once nothing of ours is on its way.
    fn follow(&mut self) {
        let newer = self.again || self.wanted > self.revision;
        if newer && self.fetching.is_none() && !self.busy() && self.edits.is_empty() {
            self.load();
        }
    }

    fn adopt(&mut self, document: Document, revision: u64) {
        if revision >= self.revision {
            self.base = Some(document);
            self.revision = revision;
        }
        self.settle();
    }

    /// Takes over what is ours alone, and drops operations `base` contains.
    fn settle(&mut self) {
        self.made.retain(|revision, _| *revision > self.revision);
        // One more than the known revision: nothing but this operation changed.
        while let Some(op) = self.made.get(&(self.revision + 1)) {
            let applied = self.base.as_mut().is_some_and(|d| d.apply(op).is_ok());
            if !applied {
                break;
            }
            self.revision += 1;
            self.made.remove(&self.revision);
        }
        let revision = self.revision;
        self.ops
            .retain(|o| o.dirty || o.sending || o.acked.is_none_or(|acked| acked > revision));
        self.publish();
    }

    fn publish(&mut self) {
        let view = self.base.clone().map(|mut d| {
            for edit in &self.edits {
                (edit.change)(&mut d);
            }
            for o in &self.ops {
                apply(&mut d, o);
            }
            d
        });
        if view.as_ref() != self.shown.as_deref() {
            self.shown = view.map(Rc::new);
            self.commands.push_back(Command::Changed);
        }
    }
}

#[cfg(test)]
#[path = "mixer_sync_tests.rs"]
mod tests;
