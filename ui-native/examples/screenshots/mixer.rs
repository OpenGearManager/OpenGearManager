// SPDX-License-Identifier: MIT
//! The Mixer page in every state worth looking at.

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    App, InputEvent as _, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, Window,
};
use ogm_mixer_model::backend::Probe;
use ogm_mixer_model::model::{Balance, Document, Effect, Program, Rule, Surround};
use ogm_protocol::rpc::RpcError;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::mock::mixer::{SPEAKERS, STATION};

use super::Step::{self, Click, Do, Press, Scroll, Show, Type};

type State = (
    &'static str,
    &'static str,
    fn() -> MockBackend,
    &'static [Step],
);

const PANEL: &str = "channel-scroll";
const AUTOEQ: &str = "Preamp: -6.2 dB
Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70
Filter 2: ON PK Fc 210 Hz Gain -3.2 dB Q 0.90
Filter 3: ON PK Fc 1250 Hz Gain 2.4 dB Q 1.40
Filter 4: ON PK Fc 3600 Hz Gain -4.8 dB Q 2.50
Filter 5: ON HSC Fc 10000 Hz Gain 3.0 dB Q 0.70";

pub const STATES: &[State] = &[
    ("mixer-mixed", "#page=mixer", mixed, &[]),
    (
        "mixer-strip-menu",
        "#page=mixer",
        MockBackend::demo,
        &[Press("More for Chat")],
    ),
    (
        "mixer-delete",
        "#page=mixer",
        mixed,
        &[Press("More for Chat"), Press("Delete…")],
    ),
    (
        "mixer-program-menu",
        "#page=mixer",
        MockBackend::demo,
        &[Press("Firefox: choose a channel")],
    ),
    (
        "mixer-program-drag",
        "#page=mixer",
        MockBackend::demo,
        &[Do(drag_over)],
    ),
    (
        "mixer-program-moved",
        "#page=mixer",
        MockBackend::demo,
        &[Do(drop_program)],
    ),
    (
        "mixer-add-output",
        "#page=mixer",
        MockBackend::demo,
        &[Press("Add output channel"), Type("Browser")],
    ),
    (
        "mixer-add-input",
        "#page=mixer",
        MockBackend::demo,
        &[Press("Add input channel"), Type("Stream mic")],
    ),
    (
        "mixer-route-volume",
        "#page=mixer",
        mixed,
        &[Do(|window, cx| {
            window.click(
                gpui_kit::SharedString::from(format!("volume-{SPEAKERS}")),
                cx,
            );
        })],
    ),
    (
        "mixer-channel-bottom",
        "#page=mixer&target=game",
        MockBackend::demo,
        &[Scroll(PANEL, 5000.)],
    ),
    (
        "mixer-channel-look",
        "#page=mixer&target=game",
        mixed,
        &[Scroll(PANEL, 5000.)],
    ),
    (
        "mixer-channel-effects",
        "#page=mixer&target=game",
        MockBackend::demo,
        &[Click("add-surround"), Click("add-route-eq")],
    ),
    (
        "mixer-channel-devices",
        "#page=mixer&target=media",
        mixed,
        &[],
    ),
    (
        "mixer-channel-add-device",
        "#page=mixer&target=chat",
        MockBackend::demo,
        &[Click("add-route")],
    ),
    (
        "mixer-channel-widen",
        "#page=mixer&target=chat",
        MockBackend::demo,
        &[Click("add-surround")],
    ),
    (
        "mixer-channel-microphone",
        "#page=mixer&target=mic",
        MockBackend::demo,
        &[],
    ),
    (
        "mixer-channel-input",
        "#page=mixer&target=mic",
        MockBackend::demo,
        &[Click("add-listen"), Press("HDMI Monitor")],
    ),
    (
        "mixer-channel-name-refused",
        "#page=mixer&target=game",
        MockBackend::demo,
        &[Scroll(PANEL, 5000.), Do(refused_name)],
    ),
    (
        "mixer-eq",
        "#page=mixer&target=media",
        with_eq,
        &[
            Show(PANEL, "eq-editor"),
            Do(|window, cx| window.click(("curve-point", 1usize), cx)),
        ],
    ),
    (
        "mixer-eq-import",
        "#page=mixer&target=media",
        with_eq,
        &[Show(PANEL, "eq-editor"), Click("import-eq")],
    ),
    (
        "mixer-eq-import-error",
        "#page=mixer&target=media",
        with_eq,
        &[
            Show(PANEL, "eq-editor"),
            Click("import-eq"),
            Type("no equalizer at all"),
            Click("import"),
        ],
    ),
    (
        "mixer-eq-imported",
        "#page=mixer&target=media",
        with_eq,
        &[
            Show(PANEL, "eq-editor"),
            Click("import-eq"),
            Type(AUTOEQ),
            Click("import"),
        ],
    ),
    (
        "mixer-eq-presets",
        "#page=mixer&target=media",
        MockBackend::demo,
        &[
            Show(PANEL, "add-eq"),
            Click("add-eq"),
            Show(PANEL, "eq-preset"),
            Click("eq-preset"),
        ],
    ),
    ("mixer-problems", "#page=mixer", problems, &[]),
    (
        "mixer-problems-channel",
        "#page=mixer&target=game",
        problems,
        &[],
    ),
    (
        "mixer-problems-server",
        "#page=mixer",
        || with_probe(false, true, true),
        &[],
    ),
    (
        "mixer-programs-rules",
        "#page=mixer&tab=programs",
        mixed,
        &[Scroll("mixer-programs", 5000.)],
    ),
    (
        "mixer-programs-edit",
        "#page=mixer&tab=programs",
        mixed,
        &[
            Scroll("mixer-programs", 5000.),
            Press("Edit rule 1"),
            Scroll("mixer-programs", 5000.),
        ],
    ),
    (
        "mixer-programs-choose",
        "#page=mixer&tab=programs",
        mixed,
        &[Click("channel-102")],
    ),
    ("mixer-settings-dial", "#page=mixer&tab=settings", dial, &[]),
    (
        "mixer-settings-bottom",
        "#page=mixer&tab=settings",
        dial,
        &[Scroll("mixer-settings", 5000.)],
    ),
    (
        "mixer-turn-off",
        "#page=mixer&tab=settings",
        MockBackend::demo,
        &[Scroll("mixer-settings", 5000.), Click("turn-off")],
    ),
    ("mixer-off", "#page=mixer", off, &[]),
    (
        "mixer-off-missing",
        "#page=mixer",
        || {
            let mock = with_probe(false, false, false);
            switch_off(&mock);
            mock
        },
        &[],
    ),
    (
        "mixer-off-errors",
        "#page=mixer",
        cannot_start,
        &[Click("turn-on")],
    ),
    (
        "mixer-absent",
        "#page=mixer",
        || MockBackend::new(Vec::new()),
        &[],
    ),
    ("mixer-no-answer", "#page=mixer", no_answer, &[]),
];

fn change(change: impl FnOnce(&mut Document)) -> MockBackend {
    let mock = MockBackend::demo();
    mock.with_mixer(|m| m.change(change));
    mock
}

/// Volumes, colors, a mute, rules, and a device that is not connected.
fn mixed() -> MockBackend {
    let mock = change(|d| {
        for (i, volume, color) in [
            (0, 0.8, "#8b5cf6"),
            (1, 0.65, "#06b6d4"),
            (2, 0.45, "#f59e0b"),
        ] {
            d.channels[i].volume = volume;
            d.channels[i].color = Some(color.into());
        }
        let mic = d.channels.iter_mut().find(|c| c.id == "mic");
        mic.expect("a microphone").mute = true;
        let mut second = d.channels[2].routes[0].clone();
        second.device = SPEAKERS.into();
        second.label = "Built-in Audio Analog Surround 5.1".into();
        second.volume = 0.7;
        d.channels[2].routes.push(second);
        d.rules = [("cs2", "game"), ("Discord", "chat")]
            .map(|(binary, channel)| Rule {
                channel: channel.into(),
                program: Program {
                    binary: Some(binary.into()),
                    ..Program::default()
                },
            })
            .to_vec();
    });
    mock.with_mixer(|m| m.plug(SPEAKERS, false));
    mock
}

fn with_eq() -> MockBackend {
    change(|d| {
        let parsed = ogm_ui::model::autoeq::parse_parametric_eq(AUTOEQ).expect("a good file");
        let mut eq = ogm_ui::model::eq::flat_eq();
        eq.preamp_db = parsed.preamp_db;
        eq.bands = parsed.bands;
        d.channels[2].effects = vec![Effect::Eq(eq)];
    })
}

/// An unknown effect, a channel without a device, and a surround file that is gone.
fn problems() -> MockBackend {
    change(|d| {
        let unknown = serde_json::json!({"type": "reverb", "enabled": true});
        let unknown = unknown.as_object().expect("an object").clone();
        d.channels[2].effects = vec![Effect::Unknown(unknown)];
        d.channels[1].routes.clear();
        d.channels[0].routes[0].effects = vec![Effect::Surround(Surround {
            enabled: true,
            hrir: "/gone.sofa".into(),
            gain_db: 0.,
        })];
    })
}

fn with_probe(server: bool, sofa: bool, convolver: bool) -> MockBackend {
    let mock = MockBackend::demo();
    let server = server.then(|| "PipeWire 1.6.12".into());
    mock.with_mixer(|m| {
        m.set_probe(Probe {
            server,
            sofa,
            convolver,
        });
    });
    mock
}

fn switch_off(mock: &MockBackend) {
    mock.with_mixer(|m| m.power(false));
}

fn off() -> MockBackend {
    let mock = MockBackend::demo();
    switch_off(&mock);
    mock
}

fn cannot_start() -> MockBackend {
    let mock = off();
    mock.with_mixer(|m| m.set_errors(vec!["mixer.toml: line 3: expected `=`".into()]));
    let error = RpcError::internal("the file of the mixer cannot be used");
    mock.fail_next("device.manage", error);
    mock
}

fn no_answer() -> MockBackend {
    let mock = MockBackend::demo();
    let error = RpcError::new(RpcError::INTERNAL, "the plugin does not answer");
    mock.fail_next("mixer/status", error);
    mock
}

/// The dial towards chat, and a screen.
fn dial() -> MockBackend {
    let mock = change(|d| d.screen.device = STATION.into());
    mock.with_mixer(|m| {
        m.turn(Balance {
            game: 60,
            chat: 100,
        });
    });
    mock
}

fn drag_over(window: &mut Window, cx: &mut App) {
    let from = window
        .find_by_label("Counter-Strike 2: choose a channel")
        .bounds();
    let to = window.find("strip-game").bounds().center();
    window.dispatch_event(
        MouseDownEvent {
            position: from.center(),
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Modifiers::default(),
            first_mouse: false,
        }
        .to_platform_input(),
        cx,
    );
    for part in [0.1, 0.5, 1.] {
        let position = from.center() + (to - from.center()) * part;
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    }
}

fn drop_program(window: &mut Window, cx: &mut App) {
    let from = window
        .find_by_label("Counter-Strike 2: choose a channel")
        .bounds();
    let to = window.find("strip-game").bounds();
    window.drag(from.center(), to.center(), cx);
}

fn refused_name(window: &mut Window, cx: &mut App) {
    let name = window.find_by_label("Name").bounds().center();
    window.drag(name, name, cx);
    window.press("ctrl-a", cx);
    window.press("backspace", cx);
    window.press("enter", cx);
}
