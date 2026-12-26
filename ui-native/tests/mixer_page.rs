// SPDX-License-Identifier: MIT
//! The Mixer page over the mock's mixer.

mod common;

use std::time::Duration;

use common::{TestApp, open};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    App, AppContext as _, ElementId, InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Role, ScrollDelta, TestAppContext, Window, point, px,
};
use ogm_mixer_model::backend::Probe;
use ogm_mixer_model::model::{Balance, Document, Effect, Layout, Program, Rule};
use ogm_protocol::rpc::RpcError;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::mock::mixer::{HEADSET, SPEAKERS, STATION};
use ogm_ui::model::eq::flat_eq;
use ogm_ui::route::{MixerView, Route};

const CS2: &str = "Counter-Strike 2: choose a channel";

fn view(view: MixerView, channel: Option<&str>) -> Route {
    Route::Mixer {
        view,
        channel: channel.map(str::to_owned),
    }
}

fn strips(cx: &mut TestAppContext) -> TestApp {
    open(MockBackend::demo(), view(MixerView::Strips, None), cx)
}

fn panel(channel: &str, change: impl FnOnce(&mut Document), cx: &mut TestAppContext) -> TestApp {
    let mock = MockBackend::demo();
    mock.with_mixer(|m| m.change(change));
    open(mock, view(MixerView::Strips, Some(channel)), cx)
}

fn act<R>(
    app: &TestApp,
    cx: &mut TestAppContext,
    act: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    cx.run_until_parked();
    let result = cx
        .update_window(app.window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        })
        .unwrap();
    // Changes of a control are sent at most every 33 ms.
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    result
}

fn document(app: &TestApp) -> Document {
    app.mock.with_mixer(|m| m.document().clone())
}

fn has(app: &TestApp, label: &str, cx: &mut TestAppContext) -> bool {
    act(app, cx, |window, _| {
        !window.find_all_by_label(label).is_empty()
    })
}

/// Clicks what has this name, scrolling to it in the area `within`.
fn press(app: &TestApp, label: &str, within: Option<&'static str>, cx: &mut TestAppContext) {
    if let Some(area) = within {
        act(app, cx, |window, cx| {
            let found = window.find_all_by_label(label);
            let target = found.last().unwrap_or_else(|| panic!("no {label}"));
            let by = window.find(area).bounds().center().y - target.bounds().center().y;
            window.scroll(area, ScrollDelta::Pixels(point(px(0.), by)), cx);
        });
    }
    act(app, cx, |window, cx| {
        let found = window.find_all_by_label(label);
        let target = found.last().unwrap_or_else(|| panic!("no {label}"));
        let at = target.bounds().center();
        window.drag(at, at, cx);
    });
}

fn type_text(app: &TestApp, text: &str, cx: &mut TestAppContext) {
    act(app, cx, |window, cx| window.input(text, cx));
}

/// Replaces the text of a field and commits it.
fn enter(app: &TestApp, label: &str, text: &str, area: &'static str, cx: &mut TestAppContext) {
    press(app, label, Some(area), cx);
    app.press("ctrl-a", cx);
    app.press("backspace", cx);
    type_text(app, text, cx);
    app.press("enter", cx);
    act(app, cx, |_, _| ());
}

/// Drags with a frame after every move, as a curve needs it.
fn drag_slowly(app: &TestApp, from: Point<Pixels>, to: Point<Pixels>, cx: &mut TestAppContext) {
    let (button, click_count) = (MouseButton::Left, 1);
    act(app, cx, |window, cx| {
        window.simulate_mouse_move(from, cx);
        let down = MouseDownEvent {
            button,
            position: from,
            click_count,
            ..Default::default()
        };
        window.dispatch_event(down.to_platform_input(), cx);
    });
    for step in 1..=4u8 {
        let moved = MouseMoveEvent {
            position: from + (to - from) * (f32::from(step) / 4.),
            pressed_button: Some(button),
            ..Default::default()
        };
        act(app, cx, |window, cx| {
            window.dispatch_event(moved.to_platform_input(), cx);
        });
    }
    let up = MouseUpEvent {
        button,
        position: to,
        click_count,
        ..Default::default()
    };
    act(app, cx, |window, cx| {
        window.dispatch_event(up.to_platform_input(), cx);
    });
}

fn dialog_open(app: &TestApp, cx: &mut TestAppContext) -> bool {
    act(app, cx, |window, cx| window.has_active_dialog(cx))
}

const PANEL: &str = "channel-scroll";

// ---- stages

#[gpui_kit::test]
fn shows_a_strip_per_channel(cx: &mut TestAppContext) {
    let app = strips(cx);
    for channel in ["game", "chat", "media", "mic"] {
        assert!(app.find(format!("strip-{channel}"), cx).is_some());
    }
    assert!(has(&app, CS2, cx));
    assert!(app.find("loose-programs", cx).is_some());
    assert!(app.find("channel-panel", cx).is_none());
}

#[gpui_kit::test]
fn says_why_there_is_no_mixer(cx: &mut TestAppContext) {
    let mock = MockBackend::new(Vec::new());
    let app = open(mock, view(MixerView::Strips, None), cx);
    assert!(app.find("mixer-page", cx).is_some());
    assert!(app.find("mixer-strips", cx).is_none());
}

#[gpui_kit::test]
fn turns_off_and_on(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), view(MixerView::Settings, None), cx);
    press(&app, "Turn off the mixer", Some("mixer-settings"), cx);
    assert!(dialog_open(&app, cx));
    press(&app, "Turn off", None, cx);
    assert!(app.find("mixer-settings", cx).is_none());
    assert!(has(&app, "Turn on", cx));
    press(&app, "Turn on", None, cx);
    assert!(app.find("mixer-settings", cx).is_some());
}

#[gpui_kit::test]
fn says_what_is_wrong_while_off(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    mock.with_mixer(|m| {
        m.power(false);
        m.set_probe(Probe::default());
        m.set_errors(vec!["mixer.toml: line 3: expected `=`".into()]);
    });
    mock.fail_next("device.manage", RpcError::internal("no luck"));
    let app = open(mock, view(MixerView::Strips, None), cx);
    press(&app, "Turn on", None, cx);
    let label = |id: &str, cx: &mut TestAppContext| app.label(id.to_owned(), cx).unwrap();
    assert_eq!(app.messages(cx).len(), 1, "refused");
    assert!(label("problem-0", cx).contains("mixer.toml: line 3"));
    assert!(label("problem-1", cx).contains("PipeWire was not found"));
}

#[gpui_kit::test]
fn tries_again_after_no_answer(cx: &mut TestAppContext) {
    let mock = MockBackend::demo();
    mock.fail_next("mixer/status", RpcError::internal("no luck"));
    let app = open(mock, view(MixerView::Strips, None), cx);
    assert_eq!(
        app.label("problem-0", cx).as_deref(),
        Some("The mixer does not answer: no luck")
    );
    press(&app, "Try again", None, cx);
    assert!(app.find("strip-game", cx).is_some());
}

#[gpui_kit::test]
fn keeps_the_strips_without_a_server(cx: &mut TestAppContext) {
    let app = strips(cx);
    app.mock.with_mixer(|m| {
        m.set_probe(Probe {
            server: None,
            sofa: true,
            convolver: true,
        });
    });
    let problem = app.label("problem-0", cx).unwrap();
    assert!(problem.starts_with("No connection to PipeWire"));
    assert!(app.find("strip-game", cx).is_some());
}

// ---- strips

#[gpui_kit::test]
fn faders_mutes_and_devices_change_at_once(cx: &mut TestAppContext) {
    let app = strips(cx);
    act(&app, cx, |window, cx| {
        let slider = window
            .find_all_by_role(Role::Slider)
            .into_iter()
            .find(|s| s.label() == Some("Game volume"))
            .expect("a fader")
            .bounds();
        let bottom = point(slider.center().x, slider.bottom() - px(2.));
        window.drag(slider.center(), bottom, cx);
    });
    assert!(document(&app).channel("game").unwrap().volume < 0.1);

    press(&app, "Mute Chat", None, cx);
    assert!(document(&app).channel("chat").unwrap().mute);

    let on = |app: &TestApp| document(app).channel("media").unwrap().routes[0].enabled;
    assert!(on(&app));
    act(&app, cx, |window, cx| {
        let mut strip = window.within("strip-media");
        strip.click(format!("route-{HEADSET}"), cx);
    });
    assert!(!on(&app));
}

#[gpui_kit::test]
fn a_program_moves_by_dragging(cx: &mut TestAppContext) {
    let app = strips(cx);
    let drag = |app: &TestApp, from: &str, to: &str, cx: &mut TestAppContext| {
        act(app, cx, |window, cx| {
            let from = window.find_by_label(from).bounds().center();
            let to = window.find(to.to_owned()).bounds().center();
            window.drag(from, to, cx);
        });
    };
    drag(&app, CS2, "strip-game", cx);
    assert_eq!(app.mock.calls("mixer/assign").len(), 1);
    assert_eq!(app.messages(cx).len(), 1);
    // "Always" in the message makes a rule.
    press(&app, "Always", None, cx);
    assert_eq!(document(&app).rules.len(), 1);
    assert_eq!(document(&app).rules[0].channel, "game");

    // It plays, so a microphone is no place for it.
    drag(&app, CS2, "strip-mic", cx);
    assert_eq!(app.mock.calls("mixer/assign").len(), 2);
}

#[gpui_kit::test]
fn a_program_moves_with_the_keyboard(cx: &mut TestAppContext) {
    let app = strips(cx);
    // Focus the program as Tab does.
    act(&app, cx, |window, cx| {
        for _ in 0..200 {
            window.press("tab", cx);
            window.render_frame(cx);
            if window.find_by_label(CS2).focused() == Some(true) {
                return;
            }
        }
        panic!("Tab does not reach the program");
    });
    app.press("enter", cx);
    assert!(has(&app, "Chat", cx));
    // Game is the first.
    app.press("down", cx);
    app.press("enter", cx);
    act(&app, cx, |_, _| ());
    let calls = app.mock.calls("mixer/assign");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["params"]["channel"], "game", "{calls:?}");
    let back = act(&app, cx, |window, _| {
        window.find_by_label(CS2).focused() == Some(true)
    });
    assert!(back, "the focus returns to the program");
}

#[gpui_kit::test]
fn adds_a_channel_and_opens_it(cx: &mut TestAppContext) {
    let app = strips(cx);
    press(&app, "Add output channel", None, cx);
    assert!(dialog_open(&app, cx));
    type_text(&app, "Browser", cx);
    app.press("enter", cx);
    act(&app, cx, |_, _| ());
    let d = document(&app);
    let new = d.channels.iter().find(|c| c.name == "Browser").unwrap();
    assert_eq!(new.layout, Layout::Stereo);
    assert_eq!(new.routes.len(), 1);
    assert!(!dialog_open(&app, cx));
    assert_eq!(app.route(cx), view(MixerView::Strips, Some(&new.id)));
}

#[gpui_kit::test]
fn a_refused_channel_keeps_the_dialog(cx: &mut TestAppContext) {
    let app = strips(cx);
    press(&app, "Add input channel", None, cx);
    type_text(&app, "Stream", cx);
    let refused = RpcError::new(
        RpcError::UNSUPPORTED,
        "invalid: channels[4].name: is not allowed",
    );
    app.mock.fail_next("mixer/set", refused);
    app.press("enter", cx);
    assert!(dialog_open(&app, cx));
    let error = app.label("add-error", cx);
    assert_eq!(error.as_deref(), Some("Is not allowed"));
    assert_eq!(app.messages(cx).len(), 0, "it is said at the form");
}

#[gpui_kit::test]
fn deletes_and_reorders_from_the_menu(cx: &mut TestAppContext) {
    let app = strips(cx);
    let ids = |app: &TestApp| -> Vec<String> {
        let d = document(app);
        d.channels.iter().map(|c| c.id.clone()).collect()
    };
    press(&app, "More for Chat", None, cx);
    press(&app, "Move left", None, cx);
    assert_eq!(ids(&app), ["chat", "game", "media", "mic"]);
    press(&app, "More for Game", None, cx);
    press(&app, "Delete…", None, cx);
    assert!(dialog_open(&app, cx));
    press(&app, "Delete", None, cx);
    assert_eq!(ids(&app), ["chat", "media", "mic"]);
}

// ---- a channel

#[gpui_kit::test]
fn the_panel_opens_beside_the_strips_and_closes_with_escape(cx: &mut TestAppContext) {
    let app = strips(cx);
    app.navigate(view(MixerView::Strips, None), cx);
    press(&app, "Game", None, cx);
    let window = app.find("mixer-page", cx).unwrap().bounds();
    let panel = app.find("channel-panel", cx).expect("open").bounds();
    assert!(panel.bottom() <= window.bottom(), "in view");
    app.press("escape", cx);
    assert!(app.find("channel-panel", cx).is_none());
    assert_eq!(app.route(cx), view(MixerView::Strips, None));
    let focused = act(&app, cx, |window, _| {
        window.find("open-game").focused() == Some(true)
    });
    assert!(focused, "back at the strip");
}

#[gpui_kit::test]
fn a_refused_name_says_why_below_the_field(cx: &mut TestAppContext) {
    let app = panel("game", |_| (), cx);
    enter(&app, "Name", "", PANEL, cx);
    let error = app.label("field-error", cx).expect("an error");
    assert!(error.starts_with(char::is_uppercase), "{error}");
    assert_eq!(app.messages(cx).len(), 0);
    assert_eq!(document(&app).channel("game").unwrap().name, "Game");
    // Escape gives up; the panel stays for the next one.
    app.press("escape", cx);
    assert!(app.find("field-error", cx).is_none());
    assert!(app.find("channel-panel", cx).is_some());
    enter(&app, "Name", "Games", PANEL, cx);
    assert_eq!(document(&app).channel("game").unwrap().name, "Games");
}

#[gpui_kit::test]
fn adds_and_removes_a_device(cx: &mut TestAppContext) {
    let app = panel("game", |_| (), cx);
    let devices = |app: &TestApp| document(app).channel("game").unwrap().routes.len();
    press(&app, "Add a device", Some(PANEL), cx);
    press(&app, "Built-in Audio Analog Surround 5.1", None, cx);
    assert_eq!(devices(&app), 2);
    press(
        &app,
        "Remove Built-in Audio Analog Surround 5.1",
        Some(PANEL),
        cx,
    );
    assert_eq!(devices(&app), 1);
}

#[gpui_kit::test]
fn surround_asks_before_it_widens_the_channel(cx: &mut TestAppContext) {
    let app = panel("chat", |_| (), cx);
    press(&app, "Virtual surround", Some(PANEL), cx);
    assert!(dialog_open(&app, cx));
    press(&app, "Change and add", None, cx);
    let d = document(&app);
    let chat = d.channel("chat").unwrap();
    assert_eq!(chat.layout, Layout::Surround71);
    assert!(matches!(chat.routes[0].effects[..], [Effect::Surround(_)]));
}

#[gpui_kit::test]
fn a_device_that_is_gone_says_so(cx: &mut TestAppContext) {
    let app = strips(cx);
    app.mock.with_mixer(|m| m.plug(HEADSET, false));
    assert!(has(&app, "Arctis Nova Pro Wireless, not connected", cx));
}

// ---- the equalizer

fn eq_of(app: &TestApp) -> ogm_mixer_model::model::Eq {
    match &document(app).channel("media").unwrap().effects[..] {
        [Effect::Eq(eq)] => eq.clone(),
        other => panic!("no equalizer: {other:?}"),
    }
}

fn with_flat_eq(cx: &mut TestAppContext) -> TestApp {
    let eq = |d: &mut Document| {
        let c = d.channels.iter_mut().find(|c| c.id == "media").unwrap();
        c.effects = vec![Effect::Eq(flat_eq())];
    };
    panel("media", eq, cx)
}

#[gpui_kit::test]
fn bands_are_added_dragged_typed_and_removed(cx: &mut TestAppContext) {
    let app = with_flat_eq(cx);
    press(&app, "Add band", Some(PANEL), cx);
    assert_eq!(eq_of(&app).bands.len(), 1);
    let point_id = || ElementId::from(("curve-point", 0usize));
    act(&app, cx, |window, cx| {
        let area = window.find(PANEL).bounds().center().y;
        let by = area - window.find("curve-plot").bounds().center().y;
        window.scroll(PANEL, ScrollDelta::Pixels(point(px(0.), by)), cx);
    });
    let from = act(&app, cx, |window, _| {
        window.find(point_id()).bounds().center()
    });
    drag_slowly(&app, from, from + point(px(40.), px(-40.)), cx);
    let band = eq_of(&app).bands[0];
    assert!(band.freq > 1100. && band.gain_db > 3., "{band:?}");

    enter(&app, "Frequency of band 1 (Hz)", "2,5k", PANEL, cx);
    assert_eq!(eq_of(&app).bands[0].freq, 2500.);
    app.press("up", cx);
    act(&app, cx, |_, _| ());
    assert_eq!(eq_of(&app).bands[0].freq, 2625.);
    enter(&app, "Gain of band 1 (dB)", "loud", PANEL, cx);
    assert_eq!(
        app.label("field-error", cx).as_deref(),
        Some("This is not a number.")
    );

    press(&app, "Remove band 1", Some(PANEL), cx);
    assert!(eq_of(&app).bands.is_empty());
}

#[gpui_kit::test]
fn imports_autoeq_text(cx: &mut TestAppContext) {
    let app = with_flat_eq(cx);
    press(&app, "Import AutoEQ…", Some(PANEL), cx);
    type_text(&app, "nothing", cx);
    press(&app, "Import", None, cx);
    assert!(app.find("import-error", cx).is_some());
    app.press("ctrl-a", cx);
    press(&app, "AutoEQ text", None, cx);
    app.press("ctrl-a", cx);
    let text = "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.2 dB Q 0.70";
    type_text(&app, text, cx);
    press(&app, "Import", None, cx);
    let eq = eq_of(&app);
    assert_eq!((eq.preamp_db, eq.bands.len()), (-6.2, 1));
    assert!(!dialog_open(&app, cx));
    assert_eq!(app.messages(cx).len(), 1);
}

#[gpui_kit::test]
fn a_preset_replaces_the_bands(cx: &mut TestAppContext) {
    let app = with_flat_eq(cx);
    press(&app, "Preset: Flat", Some(PANEL), cx);
    app.press("down", cx);
    app.press("down", cx);
    app.press("enter", cx);
    act(&app, cx, |_, _| ());
    assert!(!eq_of(&app).bands.is_empty());
}

// ---- programs and settings

#[gpui_kit::test]
fn rules_are_added_edited_moved_and_deleted(cx: &mut TestAppContext) {
    const AREA: &str = "mixer-programs";
    let mock = MockBackend::demo();
    mock.with_mixer(|m| {
        m.change(|d| {
            d.rules = vec![Rule {
                channel: "game".into(),
                program: Program {
                    binary: Some("cs2".into()),
                    ..Program::default()
                },
            }];
        });
    });
    let app = open(mock, view(MixerView::Programs, None), cx);
    let files = |app: &TestApp| -> Vec<String> {
        let rules = document(app).rules;
        let files = rules.into_iter().map(|r| r.program.binary.unwrap());
        files.collect()
    };
    press(&app, "Add rule", Some(AREA), cx);
    type_text(&app, "mpv", cx);
    // Twice, before there is an answer: one rule all the same.
    act(&app, cx, |window, cx| {
        window.press("enter", cx);
        window.press("enter", cx);
    });
    act(&app, cx, |_, _| ());
    assert_eq!(files(&app), ["cs2", "mpv"]);
    assert!(app.find("rule-form", cx).is_none());

    press(&app, "Move up rule 2", Some(AREA), cx);
    assert_eq!(files(&app), ["mpv", "cs2"]);

    press(&app, "Edit rule 1", Some(AREA), cx);
    app.press("ctrl-a", cx);
    type_text(&app, "vlc", cx);
    let refused = RpcError::new(
        RpcError::UNSUPPORTED,
        "invalid: rules[0].binary: is not allowed",
    );
    app.mock.fail_next("mixer/set", refused);
    app.press("enter", cx);
    act(&app, cx, |_, _| ());
    let error = app.label("error-rules[0]", cx);
    assert_eq!(error.as_deref(), Some("Is not allowed"));
    assert_eq!(app.messages(cx).len(), 0);
    app.press("enter", cx);
    act(&app, cx, |_, _| ());
    assert_eq!(files(&app), ["vlc", "cs2"]);

    press(&app, "Edit rule 2", Some(AREA), cx);
    app.press("escape", cx);
    assert!(app.find("rule-form", cx).is_none());
    press(&app, "Delete rule 1", Some(AREA), cx);
    assert_eq!(files(&app), ["cs2"]);
}

#[gpui_kit::test]
fn a_program_gets_its_channel_from_the_list(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), view(MixerView::Programs, None), cx);
    press(&app, "Channel of Spotify: Media", None, cx);
    press(&app, "Chat", None, cx);
    assert!(has(&app, "Channel of Spotify: Chat", cx));
    press(&app, "Always send Spotify to this channel", None, cx);
    assert_eq!(document(&app).rules.len(), 1);
}

#[gpui_kit::test]
fn settings_of_balance_and_screen(cx: &mut TestAppContext) {
    const AREA: &str = "mixer-settings";
    let app = open(MockBackend::demo(), view(MixerView::Settings, None), cx);
    app.mock.with_mixer(|m| {
        m.turn(Balance {
            game: 60,
            chat: 100,
        });
    });
    assert_eq!(
        app.label("dial-now", cx).as_deref(),
        Some("Now: game side 60 %, chat side 100 %")
    );
    press(&app, "Side of Media: Game side", Some(AREA), cx);
    press(&app, "Neither", None, cx);
    assert!(!document(&app).balance.game.contains(&"media".into()));

    press(&app, "Device with the screen: None", Some(AREA), cx);
    press(&app, "Arctis Nova Pro Wireless", None, cx);
    assert_eq!(document(&app).screen.device, STATION);
    press(&app, "Show all the time", Some(AREA), cx);
    assert!(document(&app).screen.always);
}

#[gpui_kit::test]
fn a_volume_per_device_is_behind_its_number(cx: &mut TestAppContext) {
    let second = |d: &mut Document| {
        let c = &mut d.channels[0];
        let mut route = c.routes[0].clone();
        route.device = SPEAKERS.into();
        route.volume = 0.7;
        c.routes.push(route);
    };
    let mock = MockBackend::demo();
    mock.with_mixer(|m| m.change(second));
    let app = open(mock, view(MixerView::Strips, None), cx);
    app.click(format!("volume-{SPEAKERS}"), cx);
    act(&app, cx, |window, cx| {
        let label = "Volume on Built-in Audio Analog Surround 5.1";
        let slider = window.find_by_label(label).bounds();
        let at = |x: f32| point(slider.left() + slider.size.width * x, slider.center().y);
        window.drag(at(0.7), at(0.3), cx);
    });
    let volume = document(&app).channels[0].routes[1].volume;
    assert!((0.2..0.4).contains(&volume), "{volume}");
}
