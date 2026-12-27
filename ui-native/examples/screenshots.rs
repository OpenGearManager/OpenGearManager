// SPDX-License-Identifier: MIT
//! Renders pages with made-up devices to PNG files, light and dark, without a window or
//! display (needs a Vulkan or GL driver; Linux and macOS):
//!
//! ```sh
//! cargo run --example screenshots -- <folder>                    # all of PAGES
//! cargo run --example screenshots -- <folder> --only mixer       # names that contain it
//! cargo run --example screenshots -- <folder> --route '#page=mixer&tab=programs'
//! # … --scale 1.5 --size 1400x900
//! ```

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::Root;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::platform::{current_headless_renderer, current_platform};
use gpui_kit::prelude::*;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    App, ElementId, HeadlessAppContext, InputEvent as _, Modifiers, MouseMoveEvent, ScrollDelta,
    Window, point, px, size,
};
use ogm_plugin_api::Management::{Managed, Paused, Unmanaged};
use ogm_plugin_api::schema::DeviceClass;
use ogm_ui::app::Shell;
use ogm_ui::assets::Assets;
use ogm_ui::backend::mock::{MockBackend, device};
use ogm_ui::backend::{Client, Connection};
use ogm_ui::route::Route;
use ogm_ui::state::AppState;

#[path = "screenshots/actions.rs"]
mod actions;
#[path = "screenshots/mixer.rs"]
mod mixer;
#[path = "screenshots/plugins.rs"]
mod plugins;

/// Every page in every state worth looking at, with the demo devices of the fixture. Add
/// yours here.
const PAGES: &[(&str, &str)] = &[
    ("devices", "#page=devices"),
    // Managed devices.
    ("device-dummy", "#device=dummy:virtual:DUMMY0000"),
    (
        "device-dummy-status",
        "#device=dummy:virtual:DUMMY0000&tab=__info",
    ),
    (
        "device-gpu",
        "#device=nvidia:nvidia-geforce-rtx-3080-ti:GPU-DEMO",
    ),
    ("device-deck", "#device=streamdeck:plus-xl:DEMO"),
    // Paused, not managed, not there.
    ("manage-paused", "#device=logitech:g502-proteus-spectrum:0"),
    ("manage-unmanaged", "#device=dummy:virtual:DUMMY0001"),
    ("device-missing", "#device=no:such:0"),
    ("actions", "#page=actions"),
    (
        "actions-deck",
        "#page=actions&target=streamdeck:plus-xl:DEMO",
    ),
    ("mixer", "#page=mixer"),
    ("mixer-channel", "#page=mixer&target=game"),
    ("mixer-programs", "#page=mixer&tab=programs"),
    ("mixer-settings", "#page=mixer&tab=settings"),
    ("plugins", "#page=plugins"),
    ("status", "#page=status"),
    ("gallery-simple", "#page=gallery"),
    ("gallery-large", "#page=gallery&tab=large"),
    ("gallery-states", "#page=gallery&tab=states"),
    ("gallery-fallback", "#page=gallery&tab=fallback"),
    ("gallery-device", "#page=gallery&tab=device"),
    ("gallery-actions", "#page=gallery&tab=actions"),
];

struct Options {
    folder: PathBuf,
    scale: f32,
    size: (f32, f32),
}

type Error = Box<dyn std::error::Error>;

fn main() -> Result<(), Error> {
    let mut args = std::env::args().skip(1);
    let mut options = Options {
        folder: args.next().ok_or("which folder?")?.into(),
        scale: 1.,
        size: (1100., 720.),
    };
    let (mut only, mut routes) = (None, Vec::new());
    while let Some(arg) = args.next() {
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--only" => only = Some(value),
            "--route" => {
                let route = Route::parse(&value).ok_or("no such route")?;
                routes.push((format!("route-{}", routes.len() + 1), route));
            }
            "--scale" => options.scale = value.parse()?,
            "--size" => {
                let (w, h) = value.split_once('x').ok_or("--size WIDTHxHEIGHT")?;
                options.size = (w.parse()?, h.parse()?);
            }
            _ => return Err(format!("unknown option {arg}").into()),
        }
    }
    std::fs::create_dir_all(&options.folder)?;
    let states = routes.is_empty();
    if states {
        for (name, address) in PAGES {
            let route = Route::parse(address).ok_or_else(|| format!("bad route {address}"))?;
            routes.push(((*name).to_owned(), route));
        }
    }
    let wanted = |name: &str| {
        only.as_ref()
            .is_none_or(|only| name.contains(only.as_str()))
    };
    for (name, route) in routes.iter().filter(|(name, _)| wanted(name)) {
        shoot(&options, name, route, MockBackend::demo)?;
    }
    if states && wanted("devices-states") {
        shoot(&options, "devices-states", &Route::Devices, device_states)?;
    }
    if states && wanted("devices-disconnected") {
        shoot(&options, "devices-disconnected", &Route::Devices, || {
            let mock = MockBackend::demo();
            mock.connection(Connection::Disconnected("Cannot reach the daemon.".into()));
            mock
        })?;
    }
    if states {
        for (name, address, steps) in DEVICE_STATES {
            if wanted(name) {
                let route = Route::parse(address).ok_or("bad route")?;
                shoot_after(&options, name, &route, MockBackend::demo, steps)?;
            }
        }
    }
    if states {
        for (name, address, steps) in SHELL_STATES {
            if wanted(name) {
                let route = Route::parse(address).ok_or("bad route")?;
                shoot_after(&options, name, &route, MockBackend::demo, steps)?;
            }
        }
    }
    if states {
        for (name, steps) in PLUGINS_STATES {
            if wanted(name) {
                shoot_after(&options, name, &Route::Plugins, MockBackend::demo, steps)?;
            }
        }
    }
    if states {
        for (name, steps) in CANVAS_STATES {
            if wanted(name) {
                let section = Some("canvas".to_owned());
                let route = Route::Gallery { section };
                shoot_after(&options, name, &route, MockBackend::demo, steps)?;
            }
        }
    }
    if states {
        for (name, address, mock, steps) in mixer::STATES {
            if wanted(name) {
                let route = Route::parse(address).ok_or("no such route")?;
                shoot_after(&options, name, &route, mock, steps)?;
            }
        }
    }
    if states {
        for (name, address, mock, steps) in actions::STATES {
            if wanted(name) {
                let route = Route::parse(address).ok_or("no such route")?;
                shoot_after(&options, name, &route, mock, steps)?;
            }
        }
    }
    if states {
        for (name, address, mock, steps) in plugins::STATES {
            if wanted(name) {
                let route = Route::parse(address).ok_or("no such route")?;
                shoot_after(&options, name, &route, mock, steps)?;
            }
        }
    }
    if states && wanted("status-problems") {
        shoot(&options, "status-problems", &Route::Status, device_states)?;
    }
    Ok(())
}

/// What to do on a page before its picture is taken.
enum Step {
    /// Scroll the page of this id down by so much.
    Scroll(&'static str, f32),
    /// Scroll the page of the first id until the second one is in the middle.
    Show(&'static str, &'static str),
    Click(&'static str),
    /// Click what has this accessible name.
    Press(&'static str),
    /// Click this far to the right of its middle, for what has no name in tests.
    Beside(&'static str, f32),
    /// Click with Ctrl (on macOS Command): one more key.
    Add(&'static str),
    Type(&'static str),
    /// Press keys, separated by spaces.
    Keys(&'static str),
    /// Let so many seconds go by, for messages to go away and tooltips to come.
    Wait(u64),
    /// Something the daemon does by itself.
    Daemon(fn(&MockBackend)),
    /// Anything else.
    Do(fn(&mut Window, &mut App)),
}

/// What is around the pages.
const SHELL_STATES: &[(&str, &str, &[Step])] = {
    use Step::{Daemon, Do, Keys, Press, Type, Wait};
    const DUMMY: &str = "#device=dummy:virtual:DUMMY0000&tab=general";
    &[
        ("shell-folded", DUMMY, &[Keys("ctrl-b"), Wait(1)]),
        (
            "shell-folded-tooltip",
            DUMMY,
            &[Keys("ctrl-b"), Wait(1), Do(over_keyboard), Wait(2)],
        ),
        // The change waits, marked in the sidebar, while another page is open.
        (
            "shell-edited",
            DUMMY,
            &[
                Press("Name"),
                Keys("ctrl-a"),
                Type("Desk unit"),
                Keys("enter"),
                Do(to_status),
            ],
        ),
        (
            "shell-disconnected",
            DUMMY,
            &[Daemon(|mock| {
                let why = "Cannot reach the daemon.".into();
                mock.connection(Connection::Disconnected(why));
            })],
        ),
    ]
};

fn to_status(window: &mut Window, cx: &mut App) {
    let entry = ElementId::NamedChild(Arc::new("nav-status".into()), "3-0".into());
    window.click(entry, cx);
}

/// The keyboard's entry in the folded sidebar.
fn over_keyboard(window: &mut Window, cx: &mut App) {
    let position = point(px(24.), px(KEYBOARD_Y));
    let moved = MouseMoveEvent {
        position,
        ..Default::default()
    };
    window.dispatch_event(moved.to_platform_input(), cx);
}

const KEYBOARD_Y: f32 = 190.;

/// The pages of devices, in the order of the pictures of the web UI
/// (`target/gui-shots/before/index.md`, 04 to 43).
const DEVICE_STATES: &[(&str, &str, &[Step])] = {
    use Step::{Add, Beside, Click, Keys, Press, Scroll, Show, Type, Wait};
    const PAGE: &str = "device-page";
    macro_rules! dummy {
        ($tab:literal) => {
            concat!("#device=dummy:virtual:DUMMY0000&tab=", $tab)
        };
    }
    macro_rules! gpu {
        ($tab:literal) => {
            concat!(
                "#device=nvidia:nvidia-geforce-rtx-3080-ti:GPU-DEMO&tab=",
                $tab
            )
        };
    }
    macro_rules! keyboard {
        ($tab:literal) => {
            concat!("#device=logitech:g910-orion-spectrum:0&tab=", $tab)
        };
    }
    macro_rules! mouse {
        ($tab:literal) => {
            concat!("#device=logitech:g502-proteus-spectrum:0&tab=", $tab)
        };
    }
    const SECOND: &str = "#device=dummy:virtual:DUMMY0001";
    const SECOND_STATUS: &str = "#device=dummy:virtual:DUMMY0001&tab=__info";
    &[
        (
            "device-changed",
            dummy!("general"),
            &[
                Press("Enabled"),
                Press("Name"),
                Keys("ctrl-a"),
                Type("Desk unit"),
                Keys("enter"),
            ],
        ),
        (
            "device-invalid",
            dummy!("general"),
            &[Press("Asset tag"), Type("abc!"), Keys("enter")],
        ),
        (
            "device-invalid-elsewhere",
            dummy!("general"),
            &[
                Press("Asset tag"),
                Type("abc!"),
                Keys("enter"),
                Press("Pointer"),
            ],
        ),
        (
            "device-discard",
            dummy!("general"),
            &[Press("Enabled"), Click("discard")],
        ),
        ("device-pointer", dummy!("pointer"), &[]),
        ("device-lighting", dummy!("lighting"), &[Press("Static")]),
        (
            "device-lighting-picker",
            dummy!("lighting"),
            &[Press("Static"), Beside("Color", -89.)],
        ),
        ("device-controls", dummy!("controls"), &[]),
        (
            "device-controls-key",
            dummy!("controls"),
            &[Click("key-k1")],
        ),
        ("device-cooling", dummy!("cooling"), &[]),
        ("device-advanced", dummy!("advanced"), &[]),
        (
            "device-advanced-on",
            dummy!("advanced"),
            &[Click("advanced")],
        ),
        (
            "device-status-actions",
            dummy!("__info"),
            &[Show(PAGE, "action-control.light")],
        ),
        (
            "device-status-arguments",
            dummy!("__info"),
            &[
                Show(PAGE, "action-sim.press"),
                Click("action-sim.press"),
                Show(PAGE, "run-sim.press"),
            ],
        ),
        (
            "device-status-input",
            dummy!("__info"),
            &[
                Show(PAGE, "action-sim.turn"),
                Click("action-sim.turn"),
                Show(PAGE, "run-sim.turn"),
                Click("run-sim.turn"),
                Show(PAGE, "action-sim.press"),
                Click("action-sim.press"),
                Show(PAGE, "run-sim.press"),
                Click("run-sim.press"),
                Scroll(PAGE, 5000.),
            ],
        ),
        (
            "device-status-confirm",
            dummy!("__info"),
            &[Show(PAGE, "action-reset"), Click("action-reset")],
        ),
        (
            "device-status-toast",
            dummy!("__info"),
            &[
                Show(PAGE, "action-reset"),
                Click("action-reset"),
                Click("ok"),
            ],
        ),
        ("device-stop", dummy!("general"), &[Click("stop-managing")]),
        ("manage-managed", SECOND, &[Click("manage")]),
        (
            "device-second-status",
            SECOND_STATUS,
            &[Click("manage"), Wait(7)],
        ),
        (
            "device-second-changed",
            SECOND,
            &[Click("manage"), Press("Tracking")],
        ),
        (
            "device-mouse-pointer",
            mouse!("pointer"),
            &[Click("manage"), Wait(7)],
        ),
        (
            "device-mouse-lighting",
            mouse!("lighting"),
            &[Click("manage"), Wait(7)],
        ),
        (
            "device-mouse-profiles",
            mouse!("profiles"),
            &[Click("manage"), Wait(7)],
        ),
        (
            "device-mouse-status",
            mouse!("__info"),
            &[Click("manage"), Wait(7)],
        ),
        ("device-keyboard-lighting", keyboard!("lighting"), &[]),
        (
            "device-keyboard-colors",
            keyboard!("lighting"),
            &[
                Scroll(PAGE, 5000.),
                Click("key-w"),
                Add("key-a"),
                Add("key-s"),
                Add("key-d"),
                Press("Color"),
                Keys("ctrl-a"),
                Type("#ff5500"),
                Keys("enter"),
            ],
        ),
        ("device-keyboard-controls", keyboard!("controls"), &[]),
        ("device-keyboard-status", keyboard!("__info"), &[]),
        (
            "device-keyboard-status-end",
            keyboard!("__info"),
            &[Scroll(PAGE, 5000.)],
        ),
        (
            "device-gpu-keep",
            gpu!("tuning"),
            &[
                Press("Graphics clock offset"),
                Keys("ctrl-a"),
                Type("100"),
                Keys("enter"),
                Click("apply"),
            ],
        ),
        ("device-gpu-fans", gpu!("fan"), &[]),
        ("device-gpu-curve", gpu!("fan"), &[Press("Curve")]),
        ("device-gpu-status", gpu!("__info"), &[]),
        (
            "device-deck-status",
            "#device=streamdeck:plus-xl:DEMO&tab=__info",
            &[],
        ),
        (
            "device-deck-status-end",
            "#device=streamdeck:plus-xl:DEMO&tab=__info",
            &[Scroll(PAGE, 5000.)],
        ),
        (
            "device-headset",
            "#device=steelseries:arctis-nova-pro-wireless:0",
            &[],
        ),
    ]
};

/// Curve, keys and meter with made-up values.
const CANVAS_STATES: &[(&str, &[Step])] = {
    use Step::{Click, Show};
    const PAGE: &str = "canvas-page";
    &[
        ("canvas-curve", &[]),
        ("canvas-keys", &[Show(PAGE, "section-keys-colors")]),
        ("canvas-board", &[Show(PAGE, "section-keys-board")]),
        (
            "canvas-board-armed",
            &[Show(PAGE, "section-keys-board"), Click("Open the browser")],
        ),
        ("canvas-meters", &[Show(PAGE, "section-meters")]),
        ("canvas-disabled", &[Show(PAGE, "section-curve-disabled")]),
    ]
};

/// The Plugins page further down (`plugins` is its top).
const PLUGINS_STATES: &[(&str, &[Step])] = {
    use Step::Show;
    const PAGE: &str = "plugins-page";
    &[("plugins-actions", &[Show(PAGE, "provider-actions")])]
};

impl Step {
    fn run(&self, window: &mut Window, cx: &mut App) {
        let delta = |by| ScrollDelta::Pixels(point(px(0.), by));
        match self {
            Step::Scroll(page, by) => window.scroll(*page, delta(px(-by)), cx),
            Step::Show(page, id) => {
                let middle = |id: &'static str| window.find(id).bounds().center().y;
                let by = middle(page) - middle(id);
                window.scroll(*page, delta(by), cx);
            }
            Step::Click(id) => window.click(*id, cx),
            Step::Type(text) => window.input(text, cx),
            Step::Press(name) => Step::Beside(name, 0.).run(window, cx),
            Step::Beside(name, by) => {
                let found = window.find_all_by_label(name);
                let last = found.last().unwrap_or_else(|| panic!("no {name}"));
                let at = last.bounds().center() + point(px(*by), px(0.));
                window.drag(at, at, cx);
            }
            Step::Add(id) => {
                let ctrl = Modifiers::secondary_key(cx);
                window.click_with_modifiers(*id, ctrl, cx);
            }
            // By the caller, which has the clock and the daemon.
            Step::Wait(_) | Step::Daemon(_) => {}
            Step::Do(act) => act(window, cx),
            Step::Keys(keys) => keys.split(' ').for_each(|key| window.press(key, cx)),
        }
    }
}

/// A device in every state the list knows.
fn device_states() -> MockBackend {
    let mut broken = device("mock:gpu:1", "Graphics card", DeviceClass::Gpu, Managed);
    broken.open = false;
    broken.error = Some("permission denied".into());
    MockBackend::new(vec![
        device("mock:mouse:1", "Mouse", DeviceClass::Mouse, Managed),
        device("mock:pad:1", "Macro pad", DeviceClass::MacroPad, Paused),
        broken,
        device("mock:headset:1", "Headset", DeviceClass::Headset, Unmanaged),
    ])
}

fn shoot(
    options: &Options,
    name: &str,
    route: &Route,
    mock: impl Fn() -> MockBackend,
) -> Result<(), Error> {
    shoot_after(options, name, route, mock, &[])
}

fn shoot_after(
    options: &Options,
    name: &str,
    route: &Route,
    mock: impl Fn() -> MockBackend,
    steps: &[Step],
) -> Result<(), Error> {
    for (mode_name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            current_platform(true).text_system(),
            Arc::new(Assets),
            current_headless_renderer,
        );
        cx.update(|cx| {
            ogm_ui::init(cx);
            Theme::change(mode, None, cx);
        });
        let mock = Rc::new(mock());
        let client = Client::new(mock.clone());
        let (width, height) = options.size;
        let window = cx.open_window(size(px(width), px(height)), |window, cx| {
            let state = AppState::new(client, route.clone(), cx);
            let shell = cx.new(|cx| Shell::new(state, window, cx));
            cx.new(|cx| Root::new(shell, window, cx))
        })?;
        cx.simulate_window_scale_factor_change(window.into(), options.scale);
        // Answers come, then animations of the first frame end; the same after every step.
        for step in std::iter::once(None).chain(steps.iter().map(Some)) {
            match step {
                Some(Step::Wait(seconds)) => cx.advance_clock(Duration::from_secs(*seconds)),
                Some(Step::Daemon(act)) => act(&mock),
                _ => {}
            }
            if let Some(step) = step {
                cx.update_window(window.into(), |_, window, cx| step.run(window, cx))?;
            }
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))?;
                cx.advance_clock(Duration::from_millis(500));
            }
        }
        let file: &Path = &options.folder.join(format!("{name}-{mode_name}.png"));
        cx.capture_screenshot(window.into())?.save(file)?;
        println!("{}", file.display());
    }
    Ok(())
}
