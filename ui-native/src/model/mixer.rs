// SPDX-License-Identifier: MIT
//! The mixer document around what the plugin's own code (`ogm_mixer_model`) does: structural
//! edits, texts for programs, rules and problems, and the errors in an answer.
//!
//! Checks are `Document::validate`, live operations `Document::apply`, matching is
//! `ogm_mixer_model::rules`. An edit that finds nothing to change leaves the document as it
//! is. Edits name things by id, device or content, not by position: they may be made once
//! more on a document that somebody else changed ([`super::mixer_sync`]).

use icu_normalizer::DecomposingNormalizerBorrowed;
use ogm_mixer_model::backend::{Device, Hrir, Probe};
use ogm_mixer_model::model::{
    Channel, Direction, Document, Effect, Layout, Op, Program, Route, Rule, StreamStatus,
};
use ogm_mixer_model::rules;
use ogm_protocol::rpc::RpcError;
use serde_json::Value;

pub const LAYOUTS: [Layout; 3] = [Layout::Stereo, Layout::Surround51, Layout::Surround71];

pub fn layout_label(layout: Layout) -> &'static str {
    match layout {
        Layout::Stereo => "Stereo",
        Layout::Surround51 => "5.1 surround",
        Layout::Surround71 => "7.1 surround",
    }
}

// ---- live operations

/// Which control an operation belongs to: a later one with the same key replaces it.
pub fn op_key(op: &Op) -> String {
    let id = op.channel();
    let effect = |name: &str, route: &Option<usize>, index: &usize| match route {
        Some(route) => format!("{name}/{id}/r{route}/{index}"),
        None => format!("{name}/{id}/{index}"),
    };
    match op {
        Op::Volume { .. } => format!("volume/{id}"),
        Op::Mute { .. } => format!("mute/{id}"),
        Op::RouteVolume { route, .. } => format!("route_volume/{id}/r{route}"),
        Op::RouteEnabled { route, .. } => format!("route_enabled/{id}/r{route}"),
        Op::Effect { route, index, .. } => effect("effect", route, index),
        Op::EffectEnabled { route, index, .. } => effect("effect_enabled", route, index),
    }
}

// ---- errors

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixerError {
    /// `channels[0].routes[1].volume`; empty: nothing in particular.
    pub path: String,
    pub reason: String,
}

impl MixerError {
    /// In words, with the names of `document`: "Game, equalizer, band 2, frequency: must be
    /// 20 to 20000, is 19".
    pub fn text(&self, document: Option<&Document>) -> String {
        match place_text(document, &self.path) {
            place if place.is_empty() => self.reason.clone(),
            place => format!("{place}: {}", self.reason),
        }
    }

    /// This is an error at `path` or below it.
    pub fn is_at(&self, path: &str) -> bool {
        (self.path.strip_prefix(path))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
    }
}

/// Splits `channels[0].name: must not be empty` if it begins with a path in the document.
fn split_path(text: &str) -> Option<(&str, &str)> {
    let part = |c: char| c.is_ascii_alphanumeric() || "_.[]".contains(c);
    let (path, rest) = text.split_at(text.find(|c| !part(c))?);
    let reason = rest.strip_prefix(": ")?;
    let in_list = |name: &str| {
        let index = path.strip_prefix(name).and_then(|p| p.strip_prefix('['));
        let digits = index.and_then(|i| i.split_once(']')).map(|(n, _)| n);
        digits.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let known = ["channels", "rules", "ops"].into_iter().any(in_list)
        || path.starts_with("balance")
        || path.starts_with("screen")
        || ["version", "default_output", "default_input"].contains(&path);
    known.then_some((path, reason))
}

/// The errors in a text of the plugin: `channels[0].name: must not be empty; rules[1]: …`.
pub fn errors_in(text: &str) -> Vec<MixerError> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (at, _) in text.match_indices(';') {
        let rest = &text[at + 1..];
        let next = rest.trim_start();
        if next.len() < rest.len() && split_path(next).is_some() {
            parts.push(&text[start..at]);
            start = text.len() - next.len();
        }
    }
    parts.push(&text[start..]);
    let error = |part: &str| {
        let (path, reason) = split_path(part).unwrap_or(("", part));
        MixerError {
            path: path.into(),
            reason: reason.into(),
        }
    };
    parts.into_iter().map(error).collect()
}

/// The errors in an error of the plugin. `extension.call` carries them as one text, which
/// begins with the kind of error (docs/MIXER.md of ogm-plugin-mixer §6). Per-path `data` is understood too.
pub fn mixer_errors(e: &RpcError) -> Vec<MixerError> {
    if let Some(Value::Array(list)) = &e.data {
        let text = |v: Option<&Value>| match v {
            Some(Value::String(s)) => s.clone(),
            Some(v) if !v.is_null() => v.to_string(),
            _ => String::new(),
        };
        let errors = list.iter().filter_map(|x| {
            Some(MixerError {
                reason: text(Some(x.get("reason")?)),
                path: text(x.get("path")),
            })
        });
        let errors: Vec<_> = errors.collect();
        if !errors.is_empty() {
            return errors;
        }
    }
    let kinds = ["stale", "invalid", "off", "failed", "file", "unsupported"];
    let text = match e.message.split_once(": ") {
        Some((kind, rest)) if kinds.contains(&kind) => rest,
        _ => &e.message,
    };
    errors_in(text)
}

/// An error in words, for a message.
pub fn error_text(document: Option<&Document>, e: &RpcError) -> String {
    let list: Vec<_> = (mixer_errors(e).iter()).map(|e| e.text(document)).collect();
    list.join("; ")
}

/// `set` was refused because somebody else changed the document.
pub fn is_stale(e: &RpcError) -> bool {
    e.message.starts_with("stale: ")
}

/// A path in words: "Game, Headset, virtual surround, loudness". Empty if it says nothing
/// to a user.
fn place_text(document: Option<&Document>, path: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut channel: Option<&Channel> = None;
    let mut effects: &[Effect] = &[];
    let mut in_surround = false;
    for part in path.split('.') {
        let (name, index) = match part.split_once('[') {
            Some((name, n)) => (name, n.trim_end_matches(']').parse::<usize>().ok()),
            None => (part, None),
        };
        let number = index.map_or(0, |n| n + 1);
        let word = match (name, index) {
            ("channels", Some(n)) => {
                channel = document.and_then(|d| d.channels.get(n));
                effects = channel.map_or(&[], |c| &c.effects);
                match channel.map(|c| c.name.trim()) {
                    Some(name) if !name.is_empty() => name.to_owned(),
                    _ => format!("channel {number}"),
                }
            }
            ("routes", Some(n)) => {
                let route = channel.and_then(|c| c.routes.get(n));
                effects = route.map_or(&[], |r| &r.effects);
                match route {
                    Some(r) if !r.label.is_empty() => r.label.clone(),
                    Some(r) if !r.device.is_empty() => r.device.clone(),
                    _ => format!("device {number}"),
                }
            }
            ("effects", Some(n)) => {
                in_surround = matches!(effects.get(n), Some(Effect::Surround(_)));
                match effects.get(n) {
                    Some(Effect::Eq(_)) => "equalizer".into(),
                    Some(Effect::Surround(_)) => "virtual surround".into(),
                    _ => format!("effect {number}"),
                }
            }
            ("bands", Some(_)) => format!("band {number}"),
            ("rules", Some(_)) => format!("rule {number}"),
            // Which of several live changes, or of the channels on a side, is no help.
            ("ops", _) => continue,
            ("game" | "chat", Some(_)) => format!("{name} side"),
            ("freq", _) => "frequency".into(),
            ("q", _) => "Q".into(),
            ("gain_db", _) if in_surround => "loudness".into(),
            ("gain_db", _) => "gain".into(),
            ("preamp_db", _) => "preamp".into(),
            ("hrir", _) => "HRIR file".into(),
            ("listen", _) => "listening".into(),
            ("default_output", _) => "channel for programs that play".into(),
            ("default_input", _) => "channel for programs that record".into(),
            ("version", _) => "version of the mixer's file".into(),
            _ => name.to_owned(),
        };
        if !word.is_empty() {
            words.push(word);
        }
    }
    let mut text = words.join(", ");
    // A name of the user's stays as it is.
    if channel.is_none()
        && let Some(first) = text.get(..1)
    {
        text = first.to_uppercase() + &text[1..];
    }
    text
}

// ---- programs and rules

/// What a rule can look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramKey {
    Binary,
    App,
    Flatpak,
    SteamApp,
}

impl ProgramKey {
    pub const ALL: [Self; 4] = [Self::Binary, Self::App, Self::Flatpak, Self::SteamApp];

    pub fn label(self) -> &'static str {
        match self {
            Self::Binary => "Program file",
            Self::App => "Name",
            Self::Flatpak => "Flatpak",
            Self::SteamApp => "Steam app",
        }
    }

    pub fn of(self, program: &Program) -> Option<&str> {
        let value = match self {
            Self::Binary => &program.binary,
            Self::App => &program.app,
            Self::Flatpak => &program.flatpak,
            Self::SteamApp => &program.steam_app,
        };
        value.as_deref().filter(|v| !v.is_empty())
    }

    /// Empty text removes the key.
    pub fn set(self, program: &mut Program, value: &str) {
        let place = match self {
            Self::Binary => &mut program.binary,
            Self::App => &mut program.app,
            Self::Flatpak => &mut program.flatpak,
            Self::SteamApp => &mut program.steam_app,
        };
        *place = (!value.is_empty()).then(|| value.to_owned());
    }
}

/// "Steam app 730, Program file cs2": what a rule looks at.
pub fn rule_text(program: &Program) -> String {
    let keys = ProgramKey::ALL.iter();
    let list: Vec<_> = keys
        .filter_map(|k| Some(format!("{} {}", k.label(), k.of(program)?)))
        .collect();
    list.join(", ")
}

/// What audio libraries call themselves when the program gives no name.
fn is_library(app: &str) -> bool {
    let app = app.to_ascii_lowercase();
    let alsa = app.strip_prefix("alsa plug-in").is_some_and(|rest| {
        let next = rest.chars().next();
        next.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
    });
    alsa || ["webrtc voiceengine", "sdl application", "libcanberra"].contains(&app.as_str())
}

/// The name to show for a program; `id` is its stream's, for one that says nothing.
pub fn program_name(program: &Program, id: Option<u64>) -> String {
    let get = |key: ProgramKey| key.of(program);
    let binary = get(ProgramKey::Binary);
    get(ProgramKey::App)
        .filter(|app| binary.is_none() || !is_library(app))
        .or(binary)
        .or(get(ProgramKey::Flatpak))
        .map(str::to_owned)
        .or_else(|| Some(format!("Steam app {}", get(ProgramKey::SteamApp)?)))
        .unwrap_or_else(|| match id {
            Some(id) => format!("Stream {id}"),
            None => "Stream ?".into(),
        })
}

pub fn stream_name(stream: &StreamStatus) -> String {
    program_name(&stream.program, Some(stream.id))
}

/// What a rule for this program should look at: the most telling thing known about it.
pub fn identity(program: &Program) -> Program {
    let mut found = Program::default();
    let order = [
        ProgramKey::Flatpak,
        ProgramKey::SteamApp,
        ProgramKey::Binary,
        ProgramKey::App,
    ];
    if let Some((key, value)) = order.iter().find_map(|k| Some((k, k.of(program)?))) {
        key.set(&mut found, value);
    }
    found
}

/// Changes the program's rule, or adds one where no other rule comes first. The plugin does
/// this itself for `assign`.
pub fn remember_program(d: &mut Document, program: Program, channel: String) {
    let direction = |id: &str| d.channel(id).map(|c| c.direction);
    let same_way = |rule: &Rule| direction(&rule.channel) == direction(&channel);
    let own = (d.rules.iter()).position(|r| r.program == program && same_way(r));
    let other = (d.rules.iter())
        .position(|r| r.program != program && rules::matches(&r.program, &program) && same_way(r));
    let rule = Rule { channel, program };
    match own {
        Some(own) if other.is_none_or(|other| own < other) => d.rules[own] = rule,
        _ => {
            if let Some(own) = own {
                d.rules.remove(own);
            }
            d.rules.insert(0, rule);
        }
    }
}

/// Why a stream plays where it does, in words.
pub fn placement_text(d: &Document, stream: &StreamStatus) -> String {
    let Some(channel) = &stream.channel else {
        return "Not in the mixer".into();
    };
    if let Some((n, rule)) = stream.rule.and_then(|n| Some((n, d.rules.get(n)?))) {
        return format!("Rule {}: {}", n + 1, rule_text(&rule.program));
    }
    let fallback = match stream.direction {
        Direction::Output => &d.default_output,
        Direction::Input => &d.default_input,
    };
    if fallback == channel {
        "No rule: default channel".into()
    } else {
        "Moved by hand".into()
    }
}

// ---- structural edits

/// Which way to move something in its list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Earlier,
    Later,
}

impl Step {
    fn from(self, n: usize) -> Option<usize> {
        match self {
            Self::Earlier => n.checked_sub(1),
            Self::Later => Some(n + 1),
        }
    }
}

/// A free id for a channel of this name.
pub fn new_channel_id(d: &Document, name: &str) -> String {
    let mut base = String::new();
    let plain = DecomposingNormalizerBorrowed::new_nfkd().normalize(name);
    // Accents, which stand behind their letter now, go; all else becomes one `_`.
    let letters = plain
        .chars()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase);
    for c in letters {
        if c.is_ascii_alphanumeric() {
            base.push(c);
        } else if !base.is_empty() && !base.ends_with('_') {
            base.push('_');
        }
    }
    let base = match base.trim_end_matches('_') {
        "" => "channel".to_owned(),
        base if base.starts_with(|c: char| c.is_ascii_digit()) => format!("ch_{base}"),
        base => base.to_owned(),
    };
    let mut id = base.clone();
    let mut n = 2;
    while d.channel(&id).is_some() {
        id = format!("{base}_{n}");
        n += 1;
    }
    id
}

/// A channel to add, at full volume, on `device` if there is one.
pub fn new_channel(
    d: &Document,
    name: &str,
    direction: Direction,
    layout: Layout,
    device: Option<&Device>,
) -> Channel {
    Channel {
        id: new_channel_id(d, name),
        name: name.into(),
        direction,
        layout,
        volume: 1.0,
        mute: false,
        icon: None,
        color: None,
        effects: Vec::new(),
        routes: (device.iter())
            .map(|d| new_route(&d.name, &d.description, false))
            .collect(),
    }
}

/// The id was chosen for an older document if somebody else was faster; then it gets
/// another one.
pub fn add_channel(d: &mut Document, mut channel: Channel) {
    if d.channel(&channel.id).is_some() {
        channel.id = new_channel_id(d, &channel.name);
    }
    d.channels.push(channel);
}

pub fn update_channel(d: &mut Document, id: &str, change: impl FnOnce(&mut Channel)) {
    if let Some(channel) = d.channels.iter_mut().find(|c| c.id == id) {
        change(channel);
    }
}

/// Removes a channel and everything that names it.
pub fn delete_channel(d: &mut Document, id: &str) {
    for default in [&mut d.default_output, &mut d.default_input] {
        if default == id {
            default.clear();
        }
    }
    d.channels.retain(|c| c.id != id);
    d.rules.retain(|r| r.channel != id);
    d.balance.game.retain(|x| x != id);
    d.balance.chat.retain(|x| x != id);
}

/// Swaps a channel with the next one or the one before of its direction.
pub fn move_channel(d: &mut Document, id: &str, step: Step) {
    let Some(from) = d.channels.iter().position(|c| c.id == id) else {
        return;
    };
    let direction = d.channels[from].direction;
    let mut to = step.from(from);
    while let Some(channel) = to.and_then(|n| d.channels.get(n)) {
        if channel.direction == direction {
            break;
        }
        to = to.and_then(|n| step.from(n));
    }
    if let Some(to) = to.filter(|n| *n < d.channels.len()) {
        d.channels.swap(from, to);
    }
}

pub fn is_surround(effect: &Effect) -> bool {
    matches!(effect, Effect::Surround(_))
}

pub fn is_eq(effect: &Effect) -> bool {
    matches!(effect, Effect::Eq(_))
}

pub fn has_surround(c: &Channel) -> bool {
    let mut effects = (c.effects.iter()).chain(c.routes.iter().flat_map(|r| &r.effects));
    effects.any(is_surround)
}

/// Changes the layout; surround effects go when the channel becomes stereo.
pub fn set_layout(d: &mut Document, id: &str, layout: Layout) {
    update_channel(d, id, |c| {
        c.layout = layout;
        if layout == Layout::Stereo {
            c.effects.retain(|e| !is_surround(e));
            for route in &mut c.routes {
                route.effects.retain(|e| !is_surround(e));
            }
        }
    });
}

fn new_route(device: &str, label: &str, listen: bool) -> Route {
    Route {
        device: device.into(),
        listen,
        label: label.into(),
        enabled: true,
        volume: 1.0,
        effects: Vec::new(),
    }
}

/// `listen`: an output to hear an input channel on. A channel has one route for each device.
pub fn add_route(d: &mut Document, id: &str, device: &str, label: &str, listen: bool) {
    update_channel(d, id, |c| {
        if c.routes.iter().all(|r| r.device != device) {
            c.routes.push(new_route(device, label, listen));
        }
    });
}

pub fn remove_route(d: &mut Document, id: &str, device: &str) {
    update_channel(d, id, |c| c.routes.retain(|r| r.device != device));
}

/// Changes the effects of a channel, or with `device` those of one route.
pub fn update_effects(
    d: &mut Document,
    id: &str,
    device: Option<&str>,
    change: impl FnOnce(&mut Vec<Effect>),
) {
    update_channel(d, id, |c| match device {
        None => change(&mut c.effects),
        Some(device) => {
            if let Some(route) = c.routes.iter_mut().find(|r| r.device == device) {
                change(&mut route.effects);
            }
        }
    });
}

/// Where a rule is now: rules have no id. `None`: gone.
fn place_of(d: &Document, n: usize, rule: &Rule) -> Option<usize> {
    if d.rules.get(n) == Some(rule) {
        return Some(n);
    }
    d.rules.iter().position(|r| r == rule)
}

/// Swaps rule `n`, which was `rule` when the user saw it, with the next or previous one.
pub fn move_rule(d: &mut Document, n: usize, rule: &Rule, step: Step) {
    let from = place_of(d, n, rule);
    let to = from.and_then(|n| step.from(n));
    if let (Some(from), Some(to)) = (from, to.filter(|n| *n < d.rules.len())) {
        d.rules.swap(from, to);
    }
}

/// Changes rule `n`, which was `rule` when the user saw it.
pub fn set_rule(d: &mut Document, n: usize, rule: &Rule, next: Rule) {
    if let Some(n) = place_of(d, n, rule) {
        d.rules[n] = next;
    }
}

/// Removes rule `n`, which was `rule` when the user saw it.
pub fn remove_rule(d: &mut Document, n: usize, rule: &Rule) {
    if let Some(n) = place_of(d, n, rule) {
        d.rules.remove(n);
    }
}

// ---- devices and files

/// The device most channels of this direction use, for a new one; `None`: none is there.
pub fn usual_device<'a>(
    d: &Document,
    direction: Direction,
    devices: &'a [Device],
) -> Option<&'a Device> {
    let used = |device: &Device| {
        let channels = d.channels.iter().filter(|c| c.direction == direction);
        let routes = channels.flat_map(|c| &c.routes).filter(|r| !r.listen);
        let routes_here = routes.filter(|r| r.device == device.name);
        routes_here.count()
    };
    // The first of those used equally often.
    let fitting = devices.iter().filter(|x| x.direction == direction);
    fitting.rev().max_by_key(|x| used(x))
}

/// What a new surround effect starts with; `None`: there is none that works.
pub fn first_hrir(list: Option<&[Hrir]>) -> Option<&str> {
    let first = list?.iter().find(|h| h.error.is_none())?;
    Some(&first.path)
}

/// Why PipeWire here cannot use this kind of file.
pub fn hrir_problem(probe: &Probe, path: &str) -> Option<&'static str> {
    let path = path.to_ascii_lowercase();
    if path.ends_with(".sofa") && !probe.sofa {
        Some(
            "PipeWire's SOFA filter is not installed, so this file cannot be used. A HeSuVi \
             .wav file works without it.",
        )
    } else if path.ends_with(".wav") && !probe.convolver {
        Some("PipeWire's built-in filters are not installed.")
    } else {
        None
    }
}

/// What this system lacks, while the mixer is off.
pub fn missing_parts(probe: &Probe) -> Vec<&'static str> {
    let mut list = Vec::new();
    // While off there is no connection, so a missing server alone says nothing; without any
    // of its files PipeWire is most likely not installed.
    if probe.server.is_none() && !probe.convolver && !probe.sofa {
        list.push("PipeWire was not found. The mixer needs it (1.2 or newer) with WirePlumber.");
    }
    if !probe.convolver {
        list.push(
            "PipeWire's built-in filter plugin is missing, so the equalizer and surround do not \
             work.",
        );
    }
    if !probe.sofa {
        list.push(
            "PipeWire's SOFA filter plugin is missing, so virtual surround works with HeSuVi \
             files only.",
        );
    }
    list
}

#[cfg(test)]
#[path = "mixer_tests.rs"]
mod tests;
