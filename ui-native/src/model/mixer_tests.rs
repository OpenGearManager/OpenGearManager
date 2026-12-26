// SPDX-License-Identifier: MIT
//! From the old TypeScript UI's `mixer.test.ts` (removed). The checks and rules under test are the plugin's own;
//! the cases stay, as the UI relies on the paths and texts.

use ogm_mixer_model::backend::{HrirKind, Stream};
use ogm_mixer_model::model::{Band, BandKind, Eq, Surround};
use serde_json::json;

use super::*;
use crate::backend::mock::mixer::{HEADSET, MICROPHONE, MockMixer};

fn doc() -> Document {
    MockMixer::running().document().clone()
}

fn surround() -> Effect {
    Effect::Surround(Surround {
        enabled: true,
        hrir: "/x.sofa".into(),
        gain_db: 0.0,
    })
}

fn eq(preamp_db: f64, bands: Vec<Band>) -> Effect {
    Effect::Eq(Eq {
        enabled: true,
        preamp_db,
        bands,
    })
}

fn flat() -> Effect {
    eq(0.0, Vec::new())
}

/// The document with one thing changed.
fn with(change: impl FnOnce(&mut Document)) -> Document {
    let mut d = doc();
    change(&mut d);
    d
}

fn program(binary: &str, app: &str, flatpak: &str, steam_app: &str) -> Program {
    let mut p = Program::default();
    let values = [binary, app, flatpak, steam_app];
    for (key, value) in ProgramKey::ALL.into_iter().zip(values) {
        key.set(&mut p, value);
    }
    p
}

fn rule(channel: &str, program: Program) -> Rule {
    Rule {
        channel: channel.into(),
        program,
    }
}

fn app(name: &str) -> Program {
    program("", name, "", "")
}

// ---- operations

fn start() -> Document {
    with(|d| {
        update_effects(d, "game", None, |e| e.push(flat()));
        add_route(d, "game", "speakers", "Speakers", false);
        update_effects(d, "game", Some("speakers"), |e| e.push(surround()));
    })
}

#[test]
fn operations_change_what_they_name_and_nothing_else() {
    let channel = || "game".to_owned();
    let ops = [
        Op::Volume {
            channel: channel(),
            value: 0.25,
        },
        Op::Mute {
            channel: channel(),
            value: true,
        },
        Op::RouteVolume {
            channel: channel(),
            route: 1,
            value: 0.75,
        },
        Op::RouteEnabled {
            channel: channel(),
            route: 1,
            value: false,
        },
        Op::EffectEnabled {
            channel: channel(),
            route: Some(1),
            index: 0,
            value: false,
        },
        Op::Effect {
            channel: channel(),
            route: None,
            index: 0,
            effect: eq(-3.0, Vec::new()),
        },
    ];
    let start = start();
    let mut next = start.clone();
    for op in &ops {
        next.apply(op).unwrap();
    }
    let game = &next.channels[0];
    assert_eq!((game.volume, game.mute), (0.25, true));
    assert_eq!(game.effects, [eq(-3.0, Vec::new())]);
    assert_eq!(game.routes[0], start.channels[0].routes[0]);
    let route = &game.routes[1];
    assert_eq!((route.volume, route.enabled), (0.75, false));
    let Effect::Surround(s) = &route.effects[0] else {
        panic!("{route:?}");
    };
    assert_eq!((s.enabled, s.hrir.as_str()), (false, "/x.sofa"));
    assert_eq!(next.channels[1..], start.channels[1..]);
    let mut keys: Vec<_> = ops.iter().map(op_key).collect();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), ops.len());
}

#[test]
fn operations_fail_as_in_the_plugin() {
    let error = |op: Op| start().apply(&op).unwrap_err();
    let mute = Op::Mute {
        channel: "x".into(),
        value: true,
    };
    assert_eq!(error(mute), "no channel `x`");
    let volume = Op::RouteVolume {
        channel: "game".into(),
        route: 7,
        value: 1.0,
    };
    assert_eq!(error(volume), "channel `game` has no route 7");
    let effect = Op::EffectEnabled {
        channel: "media".into(),
        route: None,
        index: 0,
        value: true,
    };
    assert_eq!(error(effect), "no effect 0 there");
}

// ---- checks

#[test]
fn checks_accept_the_starter_document() {
    assert_eq!(doc().validate(), Ok(()));
    assert_eq!(Document::starter(None, None).validate(), Ok(()));
}

#[test]
fn checks_find_what_is_wrong_and_where() {
    let band = |freq| Band {
        kind: BandKind::Peaking,
        freq,
        q: 1.0,
        gain_db: 0.0,
    };
    let loud = Effect::Surround(Surround {
        enabled: true,
        hrir: "/x.sofa".into(),
        gain_db: 21.0,
    });
    let game = |f: &dyn Fn(&mut Channel)| with(|d| f(&mut d.channels[0]));
    let chat = |f: &dyn Fn(&mut Channel)| with(|d| f(&mut d.channels[1]));
    let mic = |f: &dyn Fn(&mut Channel)| with(|d| f(&mut d.channels[3]));
    let cases = [
        ("version", with(|d| d.version = 2)),
        ("channels[1].id", chat(&|c| c.id = "Chat".into())),
        ("channels[1].id", chat(&|c| c.id = "game".into())),
        ("channels[0].name", game(&|c| c.name = " ".into())),
        ("channels[0].color", game(&|c| c.color = Some("red".into()))),
        ("channels[0].volume", game(&|c| c.volume = 1.1)),
        ("channels[0].volume", game(&|c| c.volume = f64::NAN)),
        ("default_output", with(|d| d.default_output = "mic".into())),
        ("default_input", with(|d| d.default_input = "game".into())),
        (
            "channels[0].routes[0].volume",
            game(&|c| c.routes[0].volume = -0.1),
        ),
        (
            "channels[0].routes[0].device",
            game(&|c| c.routes[0].device = "ogm.ch.chat".into()),
        ),
        (
            "channels[0].routes[1].device",
            game(&|c| c.routes.push(c.routes[0].clone())),
        ),
        (
            "channels[1].effects[0].bands",
            chat(&|c| c.effects = vec![eq(0.0, vec![band(1000.0); 11])]),
        ),
        (
            "channels[1].effects[0].bands[1].freq",
            chat(&|c| c.effects = vec![eq(0.0, vec![band(1000.0), band(19.0)])]),
        ),
        (
            "channels[1].effects[1]",
            chat(&|c| c.effects = vec![flat(), flat()]),
        ),
        (
            "channels[1].effects[0]",
            chat(&|c| c.effects = vec![surround()]),
        ),
        (
            "channels[3].effects[0]",
            mic(&|c| {
                c.layout = Layout::Surround71;
                c.effects = vec![surround()];
            }),
        ),
        (
            "channels[0].routes[0].effects",
            game(&|c| {
                c.effects = vec![surround()];
                c.routes[0].effects = vec![surround()];
            }),
        ),
        (
            "rules[0].channel",
            with(|d| d.rules = vec![rule("nope", app("x"))]),
        ),
        (
            "rules[0]",
            with(|d| d.rules = vec![rule("game", Program::default())]),
        ),
        (
            "channels[0].effects[0].gain_db",
            game(&|c| c.effects = vec![loud.clone()]),
        ),
        (
            "channels[0].routes[0].listen",
            game(&|c| c.routes[0].listen = true),
        ),
        (
            "channels[3].routes[0].device",
            mic(&|c| {
                c.routes[0].listen = true;
                c.routes[0].device = "ogm.ch.chat".into();
            }),
        ),
        (
            "balance.chat[1]",
            with(|d| d.balance.chat = vec!["chat".into(), "game".into()]),
        ),
    ];
    assert_eq!(cases.len(), 24);
    for (path, d) in cases {
        let errors = d.validate().unwrap_err();
        assert!(errors.iter().any(|e| e.path == path), "{path}: {errors:?}");
    }
}

// ---- errors of the plugin

fn error(path: &str, reason: &str) -> MixerError {
    MixerError {
        path: path.into(),
        reason: reason.into(),
    }
}

fn answer(message: &str) -> RpcError {
    RpcError::new(RpcError::UNSUPPORTED, message)
}

#[test]
fn errors_are_found_in_one_text() {
    let e = answer(
        "invalid: channels[0].routes[0].effects: the channel has a `surround` effect already; a \
         route can have only one; rules[1]: needs at least one of binary, app",
    );
    assert_eq!(
        mixer_errors(&e),
        [
            error(
                "channels[0].routes[0].effects",
                "the channel has a `surround` effect already; a route can have only one"
            ),
            error("rules[1]", "needs at least one of binary, app"),
        ]
    );
    assert_eq!(
        mixer_errors(&answer("invalid: channels[0].name: must not be empty")),
        [error("channels[0].name", "must not be empty")]
    );
}

#[test]
fn errors_are_taken_from_data_or_shown_as_they_are() {
    let e = answer("invalid").with_data(json!([{ "path": "version", "reason": "no" }]));
    assert_eq!(mixer_errors(&e), [error("version", "no")]);
    let e = answer("off: the mixer has stopped");
    assert_eq!(mixer_errors(&e), [error("", "the mixer has stopped")]);
}

#[test]
fn a_stale_revision_is_told_apart() {
    let stale = "stale: the document has changed: revision 3 was given, 5 is current";
    assert!(is_stale(&answer(stale)));
    assert!(!is_stale(&answer(
        "invalid: channels[0].name: must not be empty"
    )));
}

/// Not in the old tests: it showed the paths as they are.
#[test]
fn errors_name_things_as_the_user_does() {
    let d = with(|d| {
        d.channels[1].effects = vec![flat()];
        d.channels[0].routes[0].effects = vec![surround()];
        d.channels[2].name = " ".into();
    });
    let text = |path: &str| error(path, "no").text(Some(&d));
    for (path, want) in [
        (
            "channels[1].effects[0].bands[1].freq",
            "Chat, equalizer, band 2, frequency: no",
        ),
        (
            "channels[0].routes[0].effects[0].gain_db",
            "Game, Arctis Nova Pro Wireless, virtual surround, loudness: no",
        ),
        ("channels[2].name", "channel 3, name: no"),
        ("rules[0].channel", "Rule 1, channel: no"),
        ("balance.chat[1]", "Balance, chat side: no"),
        ("ops[0]", "no"),
        ("", "no"),
    ] {
        assert_eq!(text(path), want);
    }
    assert_eq!(
        error("channels[7].id", "no").text(None),
        "Channel 8, id: no"
    );
    assert!(error("channels[1].name", "").is_at("channels[1]"));
    assert!(!error("channels[10].name", "").is_at("channels[1]"));
}

// ---- rules

fn stream(program: Program, direction: Direction) -> Stream {
    Stream {
        id: 1,
        direction,
        node_name: "x".into(),
        program,
        pid: None,
        target: None,
        monitor: false,
        link_group: false,
        capture_sink: false,
    }
}

#[test]
fn rules_match_with_wildcards() {
    for (pattern, text, want) in [
        ("cs2", "CS2", true),
        ("cs2", "cs2.exe", false),
        ("cs2*", "cs2.exe", true),
        ("*.exe", "Game.exe", true),
        ("a*b*c", "axxbyyc", true),
        ("a.c", "abc", false),
        ("*", "", true),
    ] {
        let program = |text: &str| Program {
            app: Some(text.into()),
            ..Program::default()
        };
        let found = rules::matches(&program(pattern), &program(text));
        assert_eq!(found, want, "{pattern} on {text}");
    }
}

#[test]
fn the_first_match_of_the_right_direction_wins_else_the_default() {
    let d = with(|d| {
        d.rules = vec![
            rule("mic", program("firefox", "", "", "")),
            rule("chat", program("fire*", "Firefox", "", "")),
            rule("game", app("*")),
        ]
    });
    let choose = |binary, app, direction| {
        let stream = stream(program(binary, app, "", ""), direction);
        rules::choose(&d, &stream).map(|c| (c.channel.to_owned(), c.rule))
    };
    let firefox = choose("firefox", "Firefox", Direction::Output);
    assert_eq!(firefox, Some(("chat".into(), Some(1))));
    let other = choose("x", "", Direction::Output);
    assert_eq!(other, Some(("media".into(), None)));
    assert_eq!(choose("x", "", Direction::Input), None);
}

#[test]
fn remembers_a_program() {
    let spotify = identity(&program("spotify", "Spotify", "com.spotify.Client", ""));
    assert_eq!(spotify, program("", "", "com.spotify.Client", ""));
    let mut d = doc();
    remember_program(&mut d, spotify.clone(), "chat".into());
    assert_eq!(d.rules, [rule("chat", spotify.clone())]);
    remember_program(&mut d, spotify.clone(), "game".into());
    assert_eq!(d.rules, [rule("game", spotify.clone())]);
    // A wider rule before it would win: the new one goes first.
    let wide = rule("media", program("", "", "*", ""));
    d.rules = vec![wide.clone(), rule("chat", spotify.clone())];
    remember_program(&mut d, spotify.clone(), "game".into());
    assert_eq!(d.rules, [rule("game", spotify), wide]);
}

#[test]
fn moves_and_deletes_the_rule_that_was_meant() {
    let [a, b, c] = ["a", "b", "c"].map(|name| rule("game", app(name)));
    let rules = [a.clone(), b.clone(), c.clone()];
    let after = |change: &dyn Fn(&mut Document)| {
        let mut d = doc();
        d.rules = rules.to_vec();
        change(&mut d);
        d.rules
    };
    let moved = after(&|d| move_rule(d, 0, &a, Step::Later));
    assert_eq!(moved, [b.clone(), a.clone(), c.clone()]);
    assert_eq!(after(&|d| move_rule(d, 0, &a, Step::Earlier)), rules);
    assert_eq!(after(&|d| move_rule(d, 2, &c, Step::Later)), rules);
    // It was the second when the user pressed delete.
    assert_eq!(after(&|d| remove_rule(d, 1, &a)), [b.clone(), c.clone()]);
    let gone = rule("game", app("gone"));
    assert_eq!(after(&|d| remove_rule(d, 1, &gone)), rules);
    let set = after(&|d| set_rule(d, 1, &a, gone.clone()));
    assert_eq!(set, [gone.clone(), b, c]);
}

#[test]
fn names_programs() {
    let name = |binary, app, steam, id| program_name(&program(binary, app, "", steam), id);
    assert_eq!(name("firefox", "Firefox", "", None), "Firefox");
    assert_eq!(name("Discord", "WEBRTC VoiceEngine", "", None), "Discord");
    assert_eq!(name("", "", "730", None), "Steam app 730");
    assert_eq!(name("", "", "", Some(7)), "Stream 7");
    // Not in the old tests: the other library names.
    assert_eq!(name("mpg", "ALSA plug-in [mpg]", "", None), "mpg");
    assert_eq!(name("", "libcanberra", "", None), "libcanberra");
}

#[test]
fn explains_a_placement() {
    let d = with(|d| d.rules = vec![rule("chat", program("Discord", "", "", ""))]);
    let text = |channel: Option<&str>, rule| {
        let stream = StreamStatus {
            id: 1,
            pid: None,
            program: Program::default(),
            direction: Direction::Output,
            channel: channel.map(str::to_owned),
            rule,
        };
        placement_text(&d, &stream)
    };
    assert_eq!(text(Some("chat"), Some(0)), "Rule 1: Program file Discord");
    assert_eq!(text(Some("media"), None), "No rule: default channel");
    assert_eq!(text(Some("chat"), None), "Moved by hand");
    assert_eq!(text(None, None), "Not in the mixer");
}

// ---- edits

#[test]
fn makes_ids() {
    let ids = ["Game", "Müsic & more", "7.1", "???"].map(|n| new_channel_id(&doc(), n));
    assert_eq!(ids, ["game_2", "music_more", "ch_7_1", "channel"]);
    let d = with(|d| {
        let channel = d.channels[0].clone();
        add_channel(d, channel);
    });
    assert_eq!(d.channels.last().unwrap().id, "game_2");
}

#[test]
fn deletes_a_channel_with_all_that_names_it() {
    let d = with(|d| {
        d.rules = vec![rule("media", app("x")), rule("chat", app("y"))];
        delete_channel(d, "media");
    });
    assert_eq!(d.validate(), Ok(()));
    assert_eq!(d.default_output, "");
    assert_eq!(d.rules, [rule("chat", app("y"))]);
    assert_eq!(d.balance.game, ["game"]);
}

#[test]
fn moves_a_channel_among_those_of_its_direction() {
    let start = with(|d| {
        let [game, chat, _, mic] = &d.channels[..] else {
            panic!("{d:?}");
        };
        d.channels = vec![game.clone(), mic.clone(), chat.clone()];
    });
    let after = |id: &str, step| {
        let mut d = start.clone();
        move_channel(&mut d, id, step);
        d.channels.into_iter().map(|c| c.id).collect::<Vec<_>>()
    };
    assert_eq!(after("game", Step::Later), ["chat", "mic", "game"]);
    assert_eq!(after("chat", Step::Earlier), ["chat", "mic", "game"]);
    assert_eq!(after("mic", Step::Later), ["game", "mic", "chat"]);
    assert_eq!(after("game", Step::Earlier), ["game", "mic", "chat"]);
}

#[test]
fn adds_a_route_to_listen() {
    let mut d = with(|d| add_route(d, "mic", "headset", "Headset", true));
    assert_eq!(d.validate(), Ok(()));
    let mic = &d.channels[3];
    let listen: Vec<_> = mic.routes.iter().map(|r| r.listen).collect();
    assert_eq!(listen, [false, true]);
    let ways: Vec<_> = (mic.routes.iter())
        .map(|r| r.device_direction(mic.direction))
        .collect();
    assert_eq!(ways, [Direction::Input, Direction::Output]);
    let plain = with(|d| add_route(d, "game", "speakers", "Speakers", false));
    let json = serde_json::to_value(&plain.channels[0].routes[1]).unwrap();
    assert_eq!(json.get("listen"), None);
    // One route for each device, whichever way it goes.
    add_route(&mut d, "mic", "headset", "Headset", false);
    assert_eq!(d.channels[3].routes.len(), 2);
    remove_route(&mut d, "mic", "headset");
    assert_eq!(d.channels[3].routes[0].device, MICROPHONE);
}

#[test]
fn starts_surround_with_a_file_that_works() {
    let file = |name: &str, error: Option<&str>| Hrir {
        path: format!("/{name}"),
        name: name.into(),
        kind: HrirKind::Sofa,
        error: error.map(str::to_owned),
    };
    let broken = file("a", Some("not a SOFA file"));
    let list = [broken.clone(), file("b", None), file("c", None)];
    assert_eq!(first_hrir(Some(&list)), Some("/b"));
    assert_eq!(first_hrir(Some(&[broken])), None);
    assert_eq!(first_hrir(None), None);
}

#[test]
fn drops_surround_with_the_layout_it_needs() {
    let start =
        with(|d| update_effects(d, "game", Some(HEADSET), |e| *e = vec![flat(), surround()]));
    assert!(has_surround(&start.channels[0]));
    let after = |layout| {
        let mut d = start.clone();
        set_layout(&mut d, "game", layout);
        d
    };
    let wide = after(Layout::Surround51);
    assert_eq!(wide.channels[0].routes[0].effects.len(), 2);
    let stereo = after(Layout::Stereo);
    assert_eq!(stereo.validate(), Ok(()));
    assert_eq!(stereo.channels[0].routes[0].effects, [flat()]);
}

/// Not in the old tests: these were in the components.
#[test]
fn proposes_a_device_and_says_what_is_missing() {
    let device = |name: &str, direction| Device {
        name: name.into(),
        description: name.into(),
        direction,
        positions: Vec::new(),
        is_virtual: false,
        follows_default: false,
    };
    let out = |name| device(name, Direction::Output);
    let devices = [out("a"), out(HEADSET), device("m", Direction::Input)];
    let usual = |d: &Document, way, list| usual_device(d, way, list).map(|x| x.name.clone());
    let d = doc();
    let found = usual(&d, Direction::Output, &devices);
    assert_eq!(found.as_deref(), Some(HEADSET));
    let found = usual(&Document::default(), Direction::Output, &devices);
    assert_eq!(found.as_deref(), Some("a"));
    assert_eq!(usual(&d, Direction::Input, &devices[..2]), None);
    let channel = new_channel(
        &d,
        "Web",
        Direction::Output,
        Layout::Stereo,
        Some(&devices[0]),
    );
    assert_eq!((channel.id.as_str(), channel.routes.len()), ("web", 1));

    let mut probe = Probe::default();
    assert_eq!(missing_parts(&probe).len(), 3);
    probe.convolver = true;
    assert_eq!(missing_parts(&probe).len(), 1);
    assert!(hrir_problem(&probe, "/x.SOFA").is_some());
    assert!(hrir_problem(&probe, "/x.wav").is_none());
}
