// SPDX-License-Identifier: MIT
//! Input: `control` events into pulses and button down/up (docs/ACTIONS.md §2.2a; the rules
//! are on [`crate::Router::input`]).
//!
//! **Order and time.** The core hands `control` events to the router's input queue
//! ([`crate::InputSender`]) as the plugin host receives them, each stamped with the time it
//! arrived. Gesture timers do not act when they run out: they put a [`Msg::Timer`] into the
//! same queue, under the same lock that stamps events. So the queue is ordered by time, and
//! an event that arrived before a deadline is handled before that deadline's timer, however
//! late the queue is processed. Hold and double are decided on the stamps, never on the time
//! of processing: a press whose up is stamped before its hold time is a press even if it is
//! handled late, and an up stamped after the hold time fires the hold first if its timer
//! has not run yet.

use std::sync::Weak;
use std::time::Duration;

use ogm_plugin_api::DeviceId;
use ogm_protocol::actions::{Delivery, PartKind, gestures};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::resolve::{ControlKey, InputLink};
use crate::{ControlEvent, Inner, State};

/// Most queued messages handled under one lock.
const BATCH: usize = 256;

/// What a control's `press` part is doing.
#[derive(Debug)]
pub(crate) struct PressState {
    down: bool,
    /// When the press in progress went down.
    down_at: Instant,
    /// Of the press in progress (hold timers carry it), or of the last up.
    token: u64,
    /// Hold links (`instance`, `attachment`) that fired during this press.
    holds_fired: Vec<(String, String)>,
    /// This press was the second of a double: it fires no press.
    consumed: bool,
    /// A deferred press waits for the double time to run out (the timer carries the
    /// token).
    pending: Option<u64>,
    released: Option<Instant>,
}

impl PressState {
    fn new(at: Instant) -> Self {
        Self {
            down: false,
            down_at: at,
            token: 0,
            holds_fired: Vec::new(),
            consumed: false,
            pending: None,
            released: None,
        }
    }
}

/// A gesture timer that ran out.
#[derive(Debug)]
pub(crate) enum Timer {
    /// The hold time of one link.
    Hold {
        instance: String,
        attachment: String,
    },
    /// The double time after an up.
    Double,
}

/// What the input queue carries, in time order.
#[derive(Debug)]
pub(crate) enum Msg {
    /// A `control` event and when the host received it.
    Input {
        device: DeviceId,
        event: ControlEvent,
        at: Instant,
    },
    /// A gesture timer ran out.
    Timer {
        key: ControlKey,
        token: u64,
        timer: Timer,
    },
}

/// Merge runs of `turn` events of the same control and direction into one with the steps
/// added up (a backlog of dial steps is one pulse, not hundreds). Nothing else is merged,
/// dropped or moved.
pub(crate) fn coalesce(batch: Vec<Msg>) -> Vec<Msg> {
    let mut out: Vec<Msg> = Vec::with_capacity(batch.len());
    for m in batch {
        if let (
            Some(Msg::Input {
                device: d0,
                event: e0,
                ..
            }),
            Msg::Input { device, event, .. },
        ) = (out.last_mut(), &m)
            && e0.part == PartKind::Turn
            && event.part == PartKind::Turn
            && d0 == device
            && e0.control == event.control
            && e0.gesture == event.gesture
        {
            let steps = |e: &ControlEvent| e.count.unwrap_or(1).max(1);
            e0.count = Some(steps(e0).saturating_add(steps(event)));
            continue;
        }
        out.push(m);
    }
    out
}

/// Handle the input queue until the router is gone or stopped.
pub(crate) async fn run_queue(me: Weak<Inner>, mut rx: mpsc::UnboundedReceiver<Msg>) {
    let mut batch = Vec::new();
    while let Some(first) = rx.recv().await {
        // The whole backlog, so runs of dial steps merge; handled in chunks, so the lock
        // is not held long.
        batch.push(first);
        while let Ok(m) = rx.try_recv() {
            batch.push(m);
        }
        let mut msgs = coalesce(std::mem::take(&mut batch)).into_iter().peekable();
        while msgs.peek().is_some() {
            let Some(inner) = me.upgrade() else {
                return;
            };
            let mut st = inner.lock();
            if st.stopped {
                return;
            }
            for m in msgs.by_ref().take(BATCH) {
                match m {
                    Msg::Input { device, event, at } => {
                        if st.started {
                            st.input(&me, &device, event, at);
                        }
                    }
                    Msg::Timer { key, token, timer } => st.timer(&key, token, timer),
                }
            }
        }
    }
}

fn pulses<'a>(
    links: &'a [InputLink],
    part: PartKind,
    gesture: &'a str,
) -> impl Iterator<Item = &'a InputLink> + 'a {
    links.iter().filter(move |l| l.is_pulse(part, gesture))
}

fn hold_time(l: &InputLink) -> Duration {
    Duration::from_millis(u64::from(l.hold_ms))
}

impl State {
    pub(crate) fn input(
        &mut self,
        me: &Weak<Inner>,
        device: &DeviceId,
        ev: ControlEvent,
        at: Instant,
    ) {
        let key: ControlKey = (device.clone(), ev.control.clone());
        let Some(links) = self.inputs.get(&key).cloned() else {
            return;
        };
        match ev.part {
            PartKind::Press => match ev.is_down() {
                Some(true) => self.press_down(me, key, &links, at),
                Some(false) => self.press_up(me, key, &links, at),
                None => {
                    tracing::debug!(device = %device, control = %ev.control, "press event without phase")
                }
            },
            PartKind::Turn | PartKind::Touch => {
                let count = if ev.part == PartKind::Turn {
                    ev.count.unwrap_or(1).max(1)
                } else {
                    1
                };
                for l in links
                    .iter()
                    .filter(|l| l.part == ev.part && l.gesture == ev.gesture)
                {
                    match l.delivery {
                        Delivery::Button => {
                            for _ in 0..count {
                                self.send_button(l, true);
                                self.send_button(l, false);
                            }
                        }
                        _ => self.send_pulse(l, &ev.gesture, count),
                    }
                }
            }
            _ => {}
        }
    }

    /// Forget the press state of the controls `which` selects; a control that is down gets
    /// `button` up on its button links (as they are now), so nothing stays held. Pending
    /// holds and deferred presses are dropped without firing.
    pub(crate) fn release(&mut self, which: impl Fn(&ControlKey) -> bool) {
        let keys: Vec<ControlKey> = self.gestures.keys().filter(|k| which(k)).cloned().collect();
        for key in keys {
            let Some(state) = self.gestures.remove(&key) else {
                continue;
            };
            if !state.down {
                continue;
            }
            let Some(links) = self.inputs.get(&key).cloned() else {
                continue;
            };
            for l in links
                .iter()
                .filter(|l| l.part == PartKind::Press && l.delivery == Delivery::Button)
            {
                self.send_button(l, false);
            }
        }
    }

    /// A timer for `deadline`: when it runs out, a [`Msg::Timer`] goes into the input
    /// queue, behind every event received before it.
    fn spawn_timer(
        &self,
        me: &Weak<Inner>,
        key: ControlKey,
        token: u64,
        deadline: Instant,
        timer: Timer,
    ) {
        let me = me.clone();
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(inner) = me.upgrade() {
                inner.enqueue(|_| Msg::Timer { key, token, timer });
            }
        });
    }

    fn press_down(&mut self, me: &Weak<Inner>, key: ControlKey, links: &[InputLink], at: Instant) {
        let token = self.token();
        let state = self
            .gestures
            .entry(key.clone())
            .or_insert_with(|| PressState::new(at));
        if state.down {
            return;
        }
        state.down = true;
        state.down_at = at;
        state.token = token;
        state.holds_fired.clear();
        state.consumed = false;
        let pending = state.pending.take();
        let released = state.released;

        for l in links
            .iter()
            .filter(|l| l.part == PartKind::Press && l.delivery == Delivery::Button)
        {
            self.send_button(l, true);
        }
        let holds: Vec<&InputLink> = pulses(links, PartKind::Press, gestures::HOLD).collect();
        let doubles: Vec<&InputLink> = pulses(links, PartKind::Press, gestures::DOUBLE).collect();
        let deferred = !holds.is_empty() || !doubles.is_empty();

        if pending.is_some() {
            let since = released.map_or(Duration::MAX, |r| at.saturating_duration_since(r));
            let in_time: Vec<&&InputLink> = doubles
                .iter()
                .filter(|l| since <= Duration::from_millis(u64::from(l.double_ms)))
                .collect();
            if in_time.is_empty() {
                // The double time ran out before this down: the first press is a press.
                for l in pulses(links, PartKind::Press, gestures::PRESS) {
                    self.send_pulse(l, gestures::PRESS, 1);
                }
            } else {
                for l in in_time {
                    self.send_pulse(l, gestures::DOUBLE, 1);
                }
                if let Some(state) = self.gestures.get_mut(&key) {
                    state.consumed = true;
                }
                return;
            }
        }
        if !deferred {
            for l in pulses(links, PartKind::Press, gestures::PRESS) {
                self.send_pulse(l, gestures::PRESS, 1);
            }
        }
        for l in holds {
            self.spawn_timer(
                me,
                key.clone(),
                token,
                at + hold_time(l),
                Timer::Hold {
                    instance: l.instance.clone(),
                    attachment: l.attachment.clone(),
                },
            );
        }
    }

    fn press_up(&mut self, me: &Weak<Inner>, key: ControlKey, links: &[InputLink], at: Instant) {
        let token = self.token();
        let Some(state) = self.gestures.get_mut(&key).filter(|s| s.down) else {
            return;
        };
        let consumed = state.consumed;
        // Holds whose time ran out before this up, and whose timer has not been handled
        // yet: they happened while the control was down.
        let late: Vec<InputLink> = if consumed {
            Vec::new()
        } else {
            pulses(links, PartKind::Press, gestures::HOLD)
                .filter(|l| {
                    state.down_at + hold_time(l) <= at
                        && !state
                            .holds_fired
                            .iter()
                            .any(|(i, a)| *i == l.instance && *a == l.attachment)
                })
                .cloned()
                .collect()
        };
        state.down = false;
        // Hold timers of this press see another token now.
        state.token = token;
        for l in &late {
            state
                .holds_fired
                .push((l.instance.clone(), l.attachment.clone()));
        }
        let hold_fired = !state.holds_fired.is_empty();
        for l in &late {
            self.send_pulse(l, gestures::HOLD, 1);
        }

        for l in links
            .iter()
            .filter(|l| l.part == PartKind::Press && l.delivery == Delivery::Button)
        {
            self.send_button(l, false);
        }
        for l in pulses(links, PartKind::Press, gestures::RELEASE) {
            self.send_pulse(l, gestures::RELEASE, 1);
        }
        if consumed {
            return;
        }
        let deferred = links.iter().any(|l| {
            l.is_pulse(PartKind::Press, gestures::HOLD)
                || l.is_pulse(PartKind::Press, gestures::DOUBLE)
        });
        if !deferred || hold_fired {
            return;
        }
        let window = pulses(links, PartKind::Press, gestures::DOUBLE)
            .map(|l| l.double_ms)
            .max();
        match window {
            Some(ms) => {
                if let Some(state) = self.gestures.get_mut(&key) {
                    state.pending = Some(token);
                    state.released = Some(at);
                }
                self.spawn_timer(
                    me,
                    key,
                    token,
                    at + Duration::from_millis(u64::from(ms)),
                    Timer::Double,
                );
            }
            None => {
                for l in pulses(links, PartKind::Press, gestures::PRESS) {
                    self.send_pulse(l, gestures::PRESS, 1);
                }
            }
        }
    }

    pub(crate) fn timer(&mut self, key: &ControlKey, token: u64, timer: Timer) {
        let Some(links) = self.inputs.get(key).cloned() else {
            return;
        };
        let Some(state) = self.gestures.get_mut(key) else {
            return;
        };
        match timer {
            Timer::Hold {
                instance,
                attachment,
            } => {
                if !state.down || state.token != token {
                    return;
                }
                if state
                    .holds_fired
                    .iter()
                    .any(|(i, a)| *i == instance && *a == attachment)
                {
                    return;
                }
                state
                    .holds_fired
                    .push((instance.clone(), attachment.clone()));
                if let Some(l) = links.iter().find(|l| {
                    l.instance == instance
                        && l.attachment == attachment
                        && l.is_pulse(PartKind::Press, gestures::HOLD)
                }) {
                    self.send_pulse(l, gestures::HOLD, 1);
                }
            }
            Timer::Double => {
                if state.pending != Some(token) {
                    return;
                }
                state.pending = None;
                for l in pulses(&links, PartKind::Press, gestures::PRESS) {
                    self.send_pulse(l, gestures::PRESS, 1);
                }
            }
        }
    }
}
