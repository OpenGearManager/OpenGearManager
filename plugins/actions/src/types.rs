// SPDX-License-Identifier: MIT
//! The built-in action types: their settings (edited by the generic UI) and ports.
//!
//! Settings of every type with a face (`label`, `color`, `image`) draw it on a linked
//! screen. Values below are the instance `settings` objects:
//!
//! | Type | Settings |
//! |---|---|
//! | `keys` | `keys` (`ctrl+shift+t`; several combos separated by spaces) |
//! | `text` | `text` |
//! | `media` | `key` (`play_pause`, `next`, `previous`, `stop`, `volume_up`, `volume_down`, `mute`) |
//! | `command` | `command` |
//! | `url` | `url` |
//! | `open_app` | `app` (an installed program's id), else `command`; `window` (how its windows are recognised), `show_name` |
//! | `clock` | `show` (`time_date`, `time`, `date`), `clock` (`24`, `12`), `seconds`, `date_format` (`words`, `dmy`, `mdy`, `iso`), `timezone` (IANA name; empty: the system's); no `image` |
//! | `session` | `session` (`lock`, `sleep`, `log_out`, `screenshot`) |
//! | `sequence` | `steps`: list of `{type, wait_ms}` and the settings of that type ([`STEPS`]) |
//! | `toggle` | `first`, `second`: `{type, label, color, image}` and the settings of that type |
//! | `now_playing` | `player` (part of its name; empty: the one that plays), `show_title`; `color` |
//! | `timer` | `mode` (`timer`, `stopwatch`), `minutes`, `seconds`; no `image` |
//! | `counter` | `start`, `step`; no `image` |
//! | `device_value` | `reading` (`<device id> <key>`); no `image` |
//! | `system_monitor` | `show` (`cpu`, `memory`, `download`, `upload`), `graph`; no `image` |
//! | `page` | `device` (empty: the device of the control used), `target` (`next`, `previous`, a page name or number) |
//! | `device_set` | `device`, `path`, `values` (list; JSON or text each) |
//! | `device_action` | `device`, `action`, `args` (JSON) |
//! | `display` | the face only; `image` may be animated |
//! | `multi` | `keys`: per slot `{action, value, label, color, image}` |

use ogm_plugin_sdk::actions::{ActionType, AppInfo, Delivery, Port, SlotGroup, attrs};
use ogm_plugin_sdk::schema::{Cond, EnumOption, Field, Kind, Unit, Widget};
use serde_json::json;
use std::sync::OnceLock;

/// Type ids.
pub mod ids {
    pub const KEYS: &str = "keys";
    pub const TEXT: &str = "text";
    pub const MEDIA: &str = "media";
    pub const COMMAND: &str = "command";
    pub const URL: &str = "url";
    pub const SESSION: &str = "session";
    pub const OPEN_APP: &str = "open_app";
    pub const SEQUENCE: &str = "sequence";
    pub const TOGGLE: &str = "toggle";
    pub const NOW_PLAYING: &str = "now_playing";
    pub const TIMER: &str = "timer";
    pub const COUNTER: &str = "counter";
    pub const DEVICE_VALUE: &str = "device_value";
    pub const SYSTEM_MONITOR: &str = "system_monitor";
    pub const CLOCK: &str = "clock";
    pub const PAGE: &str = "page";
    pub const DEVICE_SET: &str = "device_set";
    pub const DEVICE_ACTION: &str = "device_action";
    pub const DISPLAY: &str = "display";
    pub const MULTI: &str = "multi";
}

/// The desktop action types and the setting that holds their value.
pub const DESKTOP: [(&str, &str); 6] = [
    (ids::KEYS, "keys"),
    (ids::TEXT, "text"),
    (ids::MEDIA, "key"),
    (ids::COMMAND, "command"),
    (ids::URL, "url"),
    (ids::SESSION, "session"),
];

/// The types a step of `sequence` or a state of `toggle` can run.
pub const STEPS: [&str; 10] = [
    ids::KEYS,
    ids::TEXT,
    ids::MEDIA,
    ids::COMMAND,
    ids::URL,
    ids::OPEN_APP,
    ids::PAGE,
    ids::DEVICE_SET,
    ids::DEVICE_ACTION,
    ids::SESSION,
];

/// Image fields are scaled to fit this square by the UI; drawing scales again per screen.
const IMAGE_PX: u32 = 288;

const MEDIA_KEYS: [(&str, &str); 7] = [
    ("play_pause", "Play / pause"),
    ("next", "Next track"),
    ("previous", "Previous track"),
    ("stop", "Stop"),
    ("volume_up", "Volume up"),
    ("volume_down", "Volume down"),
    ("mute", "Mute"),
];

fn label_kind() -> Kind {
    Kind::String {
        max_len: Some(32),
        pattern: None,
    }
}

/// `label`, `color`, `image`: what a linked screen shows.
fn face() -> Vec<Field> {
    vec![
        Field::new("label", "Label", label_kind()).default_value(""),
        Field::new("color", "Background", Kind::color()).default_value("#000000"),
        Field::new(
            "image",
            "Image",
            Kind::Image {
                width: IMAGE_PX,
                height: IMAGE_PX,
            },
        )
        .default_value(""),
    ]
}

fn with_face(mut fields: Vec<Field>) -> Kind {
    fields.extend(face());
    Kind::Struct { fields }
}

fn device_field(description: &str) -> Field {
    Field::new("device", "Device", Kind::string())
        .default_value("")
        .description(description)
}

/// Input `run` [default, press]; optional screen `face`; optional light `status`.
fn runnable(ty: ActionType) -> ActionType {
    ty.port(
        Port::input("run", "Run")
            .attr(attrs::DEFAULT)
            .attr(attrs::PRESS),
    )
    .port(face_port())
    .port(status_port())
}

fn face_port() -> Port {
    Port::screen("face", "Face").attr(attrs::DEFAULT).optional()
}

/// Flashes green on success, red on failure.
fn status_port() -> Port {
    Port::light("status", "Status")
        .attr(attrs::RGB)
        .attr(attrs::MONO)
        .optional()
}

fn desktop_type(id: &str) -> ActionType {
    let (name, icon, field) = match id {
        ids::KEYS => (
            "Press keys",
            "keyboard",
            Field::new("keys", "Keys", Kind::string())
                .default_value("")
                .description(
                    "A key combination such as ctrl+shift+t; several combinations separated by \
                     spaces are pressed in turn.",
                ),
        ),
        ids::TEXT => (
            "Type text",
            "text",
            Field::new("text", "Text", Kind::string()).default_value(""),
        ),
        ids::MEDIA => (
            "Media key",
            "music",
            Field::new("key", "Key", Kind::options(MEDIA_KEYS)).default_value("play_pause"),
        ),
        ids::COMMAND => (
            "Run command",
            "terminal",
            Field::new("command", "Command", Kind::string())
                .default_value("")
                .description("A command line, started without waiting for it."),
        ),
        ids::SESSION => (
            "Lock, sleep, log out",
            "power",
            Field::new(
                "session",
                "Do",
                Kind::options([
                    ("lock", "Lock the screen"),
                    ("sleep", "Sleep"),
                    ("log_out", "Log out"),
                    ("screenshot", "Take a screenshot"),
                ]),
            )
            .default_value("lock")
            .widget(Widget::Dropdown),
        ),
        _ => (
            "Open URL",
            "link",
            Field::new("url", "URL", Kind::string())
                .default_value("")
                .description("Opened with the default program."),
        ),
    };
    runnable(
        ActionType::new(id, name)
            .icon(icon)
            .settings(with_face(vec![field])),
    )
}

/// Show or start a program; `apps` are offered.
fn open_app(apps: &[AppInfo]) -> ActionType {
    let label = |a: &AppInfo| {
        let same = apps.iter().filter(|b| b.name == a.name).count();
        if same > 1 {
            format!("{} ({})", a.name, a.id)
        } else {
            a.name.clone()
        }
    };
    let mut offered = Vec::new();
    if !apps.is_empty() {
        offered.push(EnumOption::new("", "None (use the command)"));
        offered.extend(apps.iter().map(|a| EnumOption::new(&a.id, label(a))));
    }
    ActionType::new(ids::OPEN_APP, "Open program")
        .icon("window")
        .description(
            "Starts a program, or brings its window to the front when it runs. The screen and \
             the light show whether it runs. Close it with a second input (a hold, unless \
             changed).",
        )
        .settings(with_face(vec![
            Field::new("app", "Program", Kind::string())
                .default_value("")
                .suggestions(offered),
            Field::new("command", "Command", Kind::string())
                .default_value("")
                .description("For a program that is not in the list: its command line.")
                .visible_if(Cond::eq("app", "")),
            Field::new("window", "Window class", Kind::string())
                .default_value("")
                .description(
                    "Only if its window is not found: the window class (Linux) or the file \
                     name of the program (Windows).",
                )
                .advanced(),
            Field::new("show_name", "Show name", Kind::Bool)
                .default_value(true)
                .description("Show the program's name when there is no label."),
        ]))
        .port(
            Port::input("open", "Open / focus")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(Port::input("close", "Close").attr(attrs::HOLD).optional())
        .port(face_port())
        .port(
            Port::light("running", "Running")
                .attr(attrs::RGB)
                .attr(attrs::MONO)
                .optional(),
        )
}

/// The settings of one step: `type`, and the fields of the types in [`STEPS`] (each shown
/// for the types that have it).
fn step(apps: &[AppInfo]) -> Vec<Field> {
    let types: Vec<ActionType> = STEPS
        .iter()
        .map(|id| match *id {
            ids::OPEN_APP => open_app(apps),
            ids::PAGE => page(),
            ids::DEVICE_SET => device_set(),
            ids::DEVICE_ACTION => device_action(),
            id => desktop_type(id),
        })
        .collect();
    let mut options = vec![EnumOption::new("none", "Nothing")];
    options.extend(
        types
            .iter()
            .map(|t| EnumOption::new(&t.id, t.name.as_str())),
    );
    let mut fields = vec![
        Field::new("type", "Do", Kind::Enum { options })
            .default_value("none")
            .widget(Widget::Dropdown),
    ];
    let own = |key: &str| matches!(key, "label" | "color" | "image" | "show_name" | "window");
    for t in types {
        let Some(Kind::Struct { fields: of_type }) = t.settings else {
            continue;
        };
        for mut f in of_type.into_iter().filter(|f| !own(&f.key)) {
            let mut when = Cond::eq("type", t.id.as_str());
            if let Some(also) = f.visible_if.take() {
                when = Cond::All {
                    conds: vec![when, also],
                };
            }
            match fields.iter_mut().find(|x| x.key == f.key) {
                Some(known) => {
                    if let Some(Cond::Any { conds }) = &mut known.visible_if {
                        conds.push(when);
                    }
                }
                None => {
                    if f.key == "device" {
                        f = f
                            .description("The device id. To switch pages, empty: the device used.");
                    }
                    fields.push(f.visible_if(Cond::Any { conds: vec![when] }));
                }
            }
        }
    }
    fields
}

fn sequence(apps: &[AppInfo]) -> ActionType {
    let mut fields = step(apps);
    fields.push(
        Field::new(
            "wait_ms",
            "Then wait",
            Kind::Int {
                min: 0,
                max: 600_000,
                step: 1,
                unit: Some(Unit::Ms),
            },
        )
        .default_value(0)
        .widget(Widget::Spinbox),
    );
    ActionType::new(ids::SEQUENCE, "Multi action")
        .icon("list")
        .description(
            "Runs several actions one after the other, with pauses. It stops at the first \
             one that fails. The light is on while it runs.",
        )
        .settings(with_face(vec![
            Field::new("steps", "Steps", Kind::list(Kind::Struct { fields }, 0, 64))
                .default_value(json!([])),
        ]))
        .port(
            Port::input("run", "Run")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(Port::input("stop", "Stop").attr(attrs::HOLD).optional())
        .port(face_port())
        .port(status_port())
}

fn toggle(apps: &[AppInfo]) -> ActionType {
    let state = || {
        let mut fields = step(apps);
        fields.extend(face());
        Kind::Struct { fields }
    };
    ActionType::new(ids::TOGGLE, "Toggle")
        .icon("toggle")
        .description(
            "Two states, each with its own look and action. A press runs the action of the \
             state shown and changes to the other one; the light is on in the second state.",
        )
        .settings(Kind::Struct {
            fields: vec![
                Field::new("first", "First state", state()).default_value(json!({})),
                Field::new("second", "Second state", state()).default_value(json!({})),
            ],
        })
        .port(
            Port::input("toggle", "Toggle")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(
            Port::input("switch", "Change without running")
                .attr(attrs::HOLD)
                .optional(),
        )
        .port(face_port())
        .port(
            Port::light("light", "Second state")
                .attr(attrs::RGB)
                .attr(attrs::MONO)
                .optional(),
        )
}

fn now_playing() -> ActionType {
    ActionType::new(ids::NOW_PLAYING, "Now playing")
        .icon("music")
        .description(
            "Shows the cover and title of what plays, and controls the player. On Windows \
             it only controls.",
        )
        .settings(Kind::Struct {
            fields: vec![
                Field::new("show_title", "Show title", Kind::Bool).default_value(true),
                Field::new("player", "Player", Kind::string())
                    .default_value("")
                    .description(
                        "Part of its name, such as spotify or firefox. Empty: the one that \
                         plays.",
                    ),
                Field::new("color", "Background", Kind::color()).default_value("#000000"),
            ],
        })
        .port(
            Port::input("play_pause", "Play / pause")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(
            Port::input("next", "Next track")
                .attr(attrs::HOLD)
                .attr(attrs::DIAL_RIGHT)
                .optional(),
        )
        .port(
            Port::input("previous", "Previous track")
                .attr(attrs::DIAL_LEFT)
                .optional(),
        )
        .port(face_port())
        .port(
            Port::light("playing", "Playing")
                .attr(attrs::RGB)
                .attr(attrs::MONO)
                .optional(),
        )
}

fn whole(min: i64, max: i64) -> Kind {
    Kind::Int {
        min,
        max,
        step: 1,
        unit: None,
    }
}

/// `label` and `color`, for faces without a picture.
fn plain_face() -> impl Iterator<Item = Field> {
    face().into_iter().filter(|f| f.key != "image")
}

fn timer() -> ActionType {
    let countdown = || Cond::ne("mode", "stopwatch");
    let mut fields = vec![
        Field::new(
            "mode",
            "Mode",
            Kind::options([("timer", "Timer"), ("stopwatch", "Stopwatch")]),
        )
        .default_value("timer"),
        Field::new("minutes", "Minutes", whole(0, 5999))
            .default_value(5)
            .widget(Widget::Spinbox)
            .visible_if(countdown()),
        Field::new("seconds", "Seconds", whole(0, 59))
            .default_value(0)
            .widget(Widget::Spinbox)
            .visible_if(countdown()),
    ];
    fields.extend(plain_face());
    ActionType::new(ids::TIMER, "Timer / stopwatch")
        .icon("timer")
        .description(
            "A press starts and pauses it, a hold resets it. When a timer ends, the screen \
             and the light blink until the next press. A dial changes the minutes.",
        )
        .settings(Kind::Struct { fields })
        .port(
            Port::input("start", "Start / pause")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(Port::input("reset", "Reset").attr(attrs::HOLD).optional())
        .port(
            Port::input("more", "One minute more")
                .attr(attrs::DIAL_RIGHT)
                .optional(),
        )
        .port(
            Port::input("less", "One minute less")
                .attr(attrs::DIAL_LEFT)
                .optional(),
        )
        .port(face_port())
        .port(
            Port::light("light", "Running / done")
                .attr(attrs::RGB)
                .attr(attrs::MONO)
                .optional(),
        )
}

fn counter() -> ActionType {
    let mut fields = vec![
        Field::new("start", "Start at", whole(-1_000_000, 1_000_000))
            .default_value(0)
            .widget(Widget::Spinbox),
        Field::new("step", "Step", whole(-10_000, 10_000))
            .default_value(1)
            .widget(Widget::Spinbox),
    ];
    fields.extend(plain_face());
    ActionType::new(ids::COUNTER, "Counter")
        .icon("hash")
        .description("A press counts, a hold starts again. The count is kept.")
        .settings(Kind::Struct { fields })
        .port(
            Port::input("add", "Count")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS)
                .attr(attrs::DIAL_RIGHT),
        )
        .port(
            Port::input("subtract", "Count back")
                .attr(attrs::DIAL_LEFT)
                .optional(),
        )
        .port(Port::input("reset", "Reset").attr(attrs::HOLD).optional())
        .port(face_port())
}

fn device_value(readings: &[EnumOption]) -> ActionType {
    let mut fields = vec![
        Field::new("reading", "Value", Kind::string())
            .default_value("")
            .suggestions(readings.to_vec())
            .description("A device id and one of its values, separated by a space."),
    ];
    fields.extend(plain_face());
    ActionType::new(ids::DEVICE_VALUE, "Device value")
        .icon("status")
        .description("Shows a value a device reports, such as its battery or temperature.")
        .settings(Kind::Struct { fields })
        .port(Port::screen("face", "Face").attr(attrs::DEFAULT))
}

fn system_monitor() -> ActionType {
    let shown = [
        ("cpu", "CPU"),
        ("memory", "Memory"),
        ("download", "Download"),
        ("upload", "Upload"),
    ];
    let mut fields = vec![
        Field::new("show", "Show", Kind::options(shown)).default_value("cpu"),
        Field::new("graph", "Graph", Kind::Bool).default_value(true),
    ];
    fields.extend(plain_face());
    ActionType::new(ids::SYSTEM_MONITOR, "System monitor")
        .icon("chart")
        .description("Shows how busy the computer is, with a graph of the last minute.")
        .settings(Kind::Struct { fields })
        .port(Port::screen("face", "Face").attr(attrs::DEFAULT))
}

fn clock() -> ActionType {
    let shown = [
        ("time_date", "Time and date"),
        ("time", "Time"),
        ("date", "Date"),
    ];
    let dates = [
        ("words", "Thu 24 Dec"),
        ("dmy", "24.12.2026"),
        ("mdy", "12/24/2026"),
        ("iso", "2026-12-24"),
    ];
    let mut zones = vec![EnumOption::new("", "System time zone")];
    zones.extend(time_zones().iter().map(|z| EnumOption::new(z, z.as_str())));
    let mut fields = vec![
        Field::new("show", "Show", Kind::options(shown)).default_value("time_date"),
        Field::new(
            "clock",
            "Clock",
            Kind::options([("24", "24 hours"), ("12", "12 hours")]),
        )
        .default_value("24")
        .visible_if(Cond::ne("show", "date")),
        Field::new("seconds", "Seconds", Kind::Bool)
            .default_value(false)
            .visible_if(Cond::ne("show", "date")),
        Field::new("date_format", "Date format", Kind::options(dates))
            .default_value("words")
            .widget(Widget::Dropdown)
            .visible_if(Cond::ne("show", "time")),
        Field::new("timezone", "Time zone", Kind::string())
            .default_value("")
            .suggestions(zones),
    ];
    fields.extend(plain_face());
    ActionType::new(ids::CLOCK, "Time and date")
        .icon("clock")
        .description("Shows the time, the date or both, here or in another time zone.")
        .settings(Kind::Struct { fields })
        .port(Port::screen("face", "Face").attr(attrs::DEFAULT))
}

/// The time zones offered: places (`Europe/Helsinki`) and UTC, without old aliases such as
/// `EST` or `US/Pacific`.
fn time_zones() -> &'static [String] {
    static ZONES: OnceLock<Vec<String>> = OnceLock::new();
    const AREAS: [&str; 10] = [
        "Africa",
        "America",
        "Antarctica",
        "Arctic",
        "Asia",
        "Atlantic",
        "Australia",
        "Europe",
        "Indian",
        "Pacific",
    ];
    ZONES.get_or_init(|| {
        let mut names: Vec<String> = jiff::tz::db()
            .available()
            .map(|n| n.as_str().to_owned())
            .filter(|n| {
                n.split_once('/')
                    .is_some_and(|(area, _)| AREAS.contains(&area))
            })
            .collect();
        names.sort();
        names.insert(0, "UTC".into());
        names
    })
}

fn page() -> ActionType {
    ActionType::new(ids::PAGE, "Go to page")
        .icon("pages")
        .description("Switch the page a device shows.")
        .settings(with_face(vec![
            device_field("Empty: the device of the control that was used."),
            Field::new("target", "Page", Kind::string())
                .default_value("next")
                .description("next, previous, a page name or a page number (from 1)."),
        ]))
        .port(
            Port::input("go", "Go")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS),
        )
        .port(
            Port::input("next", "Next page")
                .attr(attrs::DIAL_RIGHT)
                .attr(attrs::TOUCH_SWIPE_LEFT)
                .optional(),
        )
        .port(
            Port::input("previous", "Previous page")
                .attr(attrs::DIAL_LEFT)
                .attr(attrs::TOUCH_SWIPE_RIGHT)
                .optional(),
        )
        .port(face_port())
}

fn device_set() -> ActionType {
    ActionType::new(ids::DEVICE_SET, "Change a device setting")
        .icon("sliders")
        .description("Set a setting of a device, or step through several values.")
        .settings(with_face(vec![
            device_field("The device id, e.g. steelseries:arctis-nova-pro-wireless:0."),
            Field::new("path", "Setting", Kind::string())
                .default_value("")
                .description("The setting's path, e.g. audio.noise_mode."),
            Field::new("values", "Values", Kind::list(Kind::string(), 0, 32))
                .default_value(json!([]))
                .description(
                    "Each use moves to the next (or previous) one. JSON (true, 800) or text.",
                ),
        ]))
        .port(
            Port::input("next", "Next value")
                .attr(attrs::DEFAULT)
                .attr(attrs::PRESS)
                .attr(attrs::DIAL_RIGHT),
        )
        .port(
            Port::input("previous", "Previous value")
                .attr(attrs::DIAL_LEFT)
                .optional(),
        )
        .port(face_port())
        .port(status_port())
}

fn device_action() -> ActionType {
    runnable(
        ActionType::new(ids::DEVICE_ACTION, "Run a device action")
            .icon("play")
            .settings(with_face(vec![
                device_field("The device id."),
                Field::new("action", "Action", Kind::string()).default_value(""),
                Field::new("args", "Arguments", Kind::string())
                    .default_value("")
                    .description("JSON; empty: none."),
            ])),
    )
}

fn display() -> ActionType {
    ActionType::new(ids::DISPLAY, "Label / image")
        .icon("image")
        .description(
            "Shows a label and a picture. An animated picture (GIF, APNG, WebP) plays on \
             screens that can play it, without the label; others show a still.",
        )
        .settings(Kind::Struct { fields: face() })
        .port(Port::screen("screen", "Screen").attr(attrs::DEFAULT))
}

fn multi() -> ActionType {
    let actions = vec![
        EnumOption::new("none", "Nothing"),
        EnumOption::new(ids::KEYS, "Press keys"),
        EnumOption::new(ids::TEXT, "Type text"),
        EnumOption::new(ids::MEDIA, "Media key"),
        EnumOption::new(ids::COMMAND, "Run command"),
        EnumOption::new(ids::URL, "Open URL"),
    ];
    let mut slot = vec![
        Field::new("action", "Action", Kind::Enum { options: actions }).default_value("none"),
        Field::new("value", "Value", Kind::string())
            .default_value("")
            .description("Keys, text, media key, command or URL, as the action needs."),
    ];
    slot.extend(face());
    ActionType::new(ids::MULTI, "Key group")
        .icon("grid")
        .description(
            "A group of keys, each with its own desktop action, label and light. Add a slot \
             per key.",
        )
        .settings(Kind::Struct {
            fields: vec![
                Field::new(
                    "keys",
                    "Keys",
                    Kind::list(Kind::Struct { fields: slot }, 0, 64),
                )
                .default_value(json!([])),
            ],
        })
        .slot_group(
            SlotGroup::new("keys", "Keys")
                .min(1)
                .port(
                    Port::input("press", "Press")
                        .attr(attrs::DEFAULT)
                        .attr(attrs::PRESS)
                        .accepts(vec![Delivery::Button, Delivery::Pulse]),
                )
                .port(
                    Port::screen("screen", "Screen")
                        .attr(attrs::DEFAULT)
                        .optional(),
                )
                .port(Port::light("light", "Light").optional()),
        )
}

/// Every built-in type; `apps` are the installed programs, `readings` the values
/// `device_value` offers.
pub fn all(apps: &[AppInfo], readings: &[EnumOption]) -> Vec<ActionType> {
    let mut v: Vec<ActionType> = DESKTOP.iter().map(|(id, _)| desktop_type(id)).collect();
    v.extend([
        open_app(apps),
        sequence(apps),
        toggle(apps),
        now_playing(),
        clock(),
        timer(),
        counter(),
        device_value(readings),
        system_monitor(),
        page(),
        device_set(),
        device_action(),
        display(),
        multi(),
    ]);
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn declarations_are_valid() {
        for t in super::all(&[], &[]) {
            assert!(t.check().is_empty(), "{}: {:?}", t.id, t.check());
        }
    }
}
