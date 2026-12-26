// SPDX-License-Identifier: MIT
//! The widgets with made-up values, to look at and try: `#page=gallery&tab=<section>`. Nothing
//! links to it. Sections with a device or actions ask the daemon for their descriptions only
//! and change nothing there; `--mock` or `?mock` has a device with every kind.

use std::collections::BTreeMap;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, SharedString, Task, TestSupportExt as _, Window, div};
use ogm_plugin_api::schema::{Axis, EnumOption, Field, Group, Kind, Text, Unit, Widget};
use ogm_plugin_api::{DeviceDescriptor, Management, Values};
use ogm_protocol::actions::ProviderTypes;
use serde_json::{Value, json};

use crate::route::Route;
use crate::state::AppState;
use crate::ui::{Page, muted, notify_error};
use crate::widgets::value::{Changed, EditorContext, ValueEditor, field_row};

const SECTIONS: [(&str, &str); 6] = [
    ("simple", "Simple kinds"),
    ("large", "Lists and structs"),
    ("states", "States"),
    ("fallback", "Without a widget"),
    ("device", "First device"),
    ("actions", "Actions"),
];

pub struct GalleryPage {
    state: AppState,
    section: SharedString,
    editors: Vec<Entity<ValueEditor>>,
    /// What the last change left, for a look at the value itself.
    last: Option<SharedString>,
    _loading: Option<Task<()>>,
}

impl GalleryPage {
    pub fn new(state: &AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&state.store, window, |this, _, window, cx| {
            this.open(window, cx);
        })
        .detach();
        let mut this = Self {
            state: state.clone(),
            section: SharedString::default(),
            editors: Vec::new(),
            last: None,
            _loading: None,
        };
        this.open(window, cx);
        this
    }

    /// Shows the section of the route.
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Route::Gallery { section } = self.state.store.read(cx).route() else {
            return;
        };
        let section = section.as_deref().unwrap_or(SECTIONS[0].0);
        if self.section == section {
            return;
        }
        self.section = section.to_owned().into();
        self.editors.clear();
        self.last = None;
        self._loading = None;
        match self.section.as_ref() {
            "large" => self.add_all(large(), window, cx),
            "states" => self.add_states(window, cx),
            "fallback" => self.add_all(fallback(), window, cx),
            "device" => self.load_device(window, cx),
            "actions" => self.load_actions(window, cx),
            _ => self.add_all(simple(), window, cx),
        }
        cx.notify();
    }

    fn add_all(&mut self, fields: Vec<Field>, window: &mut Window, cx: &mut Context<Self>) {
        for field in fields {
            self.add(field, None, &EditorContext::default(), window, cx);
        }
    }

    fn add(
        &mut self,
        field: Field,
        value: Option<&Value>,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ValueEditor> {
        let editor = cx.new(|cx| {
            let mut editor = ValueEditor::new(field, value, context, window, cx);
            let saved = editor.value().clone();
            editor.set_saved(Some(&saved), cx);
            editor
        });
        cx.subscribe(&editor, |this, editor, _: &Changed, cx| {
            let editor = editor.read(cx);
            let mut value = editor.value().to_string();
            if value.chars().count() > 300 {
                value = value.chars().take(300).chain(['…']).collect();
            }
            this.last = Some(format!("{}: {value}", editor.field().label).into());
            cx.notify();
        })
        .detach();
        self.editors.push(editor.clone());
        editor
    }

    fn add_states(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let context = EditorContext::default();
        let dpi = || Kind::int_with(100, 12000, 50, Some(Unit::Dpi));
        let tag = Kind::String {
            max_len: Some(8),
            pattern: Some("[A-Z0-9]*".into()),
        };
        let tag = Field::new("tag", "Asset tag", tag);
        let tag = tag.description("Up to 8 upper-case letters or digits");
        let stages = |key: &str, label: &str| Field::new(key, label, Kind::list(dpi(), 1, 3));
        // Changed or wrong since they were saved.
        for (field, saved, value) in [
            (
                Field::new("changed", "Changed", dpi()),
                json!(1600),
                json!(3200),
            ),
            (
                Field::new("range", "Out of range", dpi()),
                json!(1600),
                json!(20000),
            ),
            (
                Field::new("step", "Between steps", dpi()),
                json!(1600),
                json!(1620),
            ),
            (
                Field::new("letters", "Not a number", dpi()),
                json!(1600),
                json!("abc"),
            ),
            (tag, json!("DESK1"), json!("desk!")),
            (
                Field::new("color", "Not a color", Kind::color()),
                json!("#ff6600"),
                json!("orange"),
            ),
            (
                Field::new("gone", "Option that is gone", effect(None).kind),
                json!("static"),
                json!("rainbow"),
            ),
            (
                stages("part", "Wrong items"),
                json!([800]),
                json!([800, 50, 1601]),
            ),
            (
                stages("many", "Too many items"),
                json!([800]),
                json!([800, 1600, 2400, 3200]),
            ),
        ] {
            let editor = self.add(field, Some(&saved), &context, window, cx);
            editor.update(cx, |e, cx| e.set_value(Some(&value), window, cx));
        }
        let refused = Field::new("refused", "Refused by the device", dpi());
        let refused = self.add(refused, Some(&json!(6400)), &context, window, cx);
        refused.update(cx, |e, cx| {
            let reason = "The sensor does not take this value.";
            e.set_refused(&BTreeMap::from([(String::new(), reason.into())]), cx);
        });
        for (field, value) in [
            (Field::new("off_bool", "Disabled", Kind::Bool), json!(true)),
            (Field::new("off_int", "Disabled number", dpi()), json!(1600)),
            (
                Field::new("off_enum", "Disabled buttons", rate().kind),
                json!("500"),
            ),
            (
                Field::new("off_select", "Disabled list", effect(None).kind),
                json!("static"),
            ),
            (
                Field::new("off_color", "Disabled color", Kind::color()),
                json!("#ff6600"),
            ),
            (
                Field::new("off_text", "Disabled text", Kind::string()),
                json!("Desk"),
            ),
            (stages("off_list", "Disabled items"), json!([800, 1600])),
        ] {
            let editor = self.add(field, Some(&value), &context, window, cx);
            editor.update(cx, |e, cx| e.set_disabled(true, cx));
        }
    }

    fn load_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.state.store.read(cx);
        let mut managed = (store.listed_devices()).filter(|d| d.management == Management::Managed);
        let Some(id) = managed.next().map(|d| d.info.id.clone()) else {
            // Asked again when the devices are there.
            self.section = SharedString::default();
            return;
        };
        let client = self.state.client(cx);
        self._loading = Some(cx.spawn_in(window, async move |this, cx| {
            let answers = async { Ok((client.describe(id.clone()).await?, client.get(id).await?)) };
            let answers = answers.await;
            _ = this.update_in(cx, |this, window, cx| match answers {
                Ok((descriptor, values)) => this.add_device(&descriptor, &values, window, cx),
                Err(e) => notify_error(&e, cx),
            });
        }));
    }

    fn add_device(
        &mut self,
        descriptor: &DeviceDescriptor,
        values: &Values,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = EditorContext {
            layouts: descriptor.layouts.clone().into(),
            plug: None,
        };
        let mut found = Vec::new();
        settings(&descriptor.groups, "", &mut found);
        for (path, field) in found {
            self.add(field, values.get(&path), &context, window, cx);
        }
        cx.notify();
    }

    fn load_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.state.client(cx);
        self._loading = Some(cx.spawn_in(window, async move |this, cx| {
            let answers =
                async { Ok((client.actions_types().await?, client.actions_get().await?)) };
            let answers = answers.await;
            _ = this.update_in(cx, |this, window, cx| match answers {
                Ok((types, document)) => {
                    for instance in &document.instances {
                        let settings = Some(&instance.settings);
                        this.add_action(&types, &instance.action, settings, window, cx);
                    }
                    cx.notify();
                }
                Err(e) => notify_error(&e, cx),
            });
        }));
    }

    fn add_action(
        &mut self,
        types: &[ProviderTypes],
        action: &str,
        settings: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = ogm_protocol::actions::find_type(types, action);
        // The ones with something of their own to see.
        let wanted = [
            "sequence",
            "toggle",
            "multi",
            "open_app",
            "clock",
            "device_set",
        ];
        let Some(found) = found.filter(|t| wanted.contains(&t.id.as_str())) else {
            return;
        };
        if let Some(kind) = &found.settings {
            let field = Field::new(found.id.clone(), found.name.clone(), kind.clone());
            self.add(field, settings, &EditorContext::default(), window, cx);
        }
    }
}

/// Every setting with its path; the field is keyed by the path.
fn settings(groups: &[Group], above: &str, found: &mut Vec<(String, Field)>) {
    for group in groups {
        let at = format!("{above}{}.", group.key);
        for setting in &group.settings {
            let path = format!("{at}{}", setting.key);
            let mut field = setting.field.clone();
            field.key = path.clone();
            found.push((path, field));
        }
        settings(&group.groups, &at, found);
    }
}

fn rate() -> Field {
    let options = [
        ("125", "125 Hz"),
        ("250", "250 Hz"),
        ("500", "500 Hz"),
        ("1000", "1000 Hz"),
    ];
    Field::new("rate", "Report rate", Kind::options(options)).default_value("1000")
}

fn effect(widget: Option<Widget>) -> Field {
    let option = |value: &str, label: &str, text: &str| {
        EnumOption::new(value, label).description(Text::from(text))
    };
    let options = vec![
        option("off", "Off", "The lights stay dark."),
        option("static", "One color", "All keys have the same color."),
        option("breathing", "Breathing", "The color comes and goes."),
        option("cycle", "Color cycle", "All colors, one after the other."),
        option("wave", "Wave", "Colors move over the keys."),
    ];
    let field = Field::new("effect", "Effect", Kind::Enum { options }).default_value("breathing");
    match widget {
        Some(widget) => field.widget(widget),
        None => field,
    }
}

fn simple() -> Vec<Field> {
    let named = |mut field: Field, key: &str, label: &str| {
        field.key = key.into();
        field.label = label.into();
        field
    };
    let zones = [
        "Africa/Abidjan",
        "America/New_York",
        "America/Sao_Paulo",
        "Asia/Kolkata",
        "Asia/Tokyo",
        "Australia/Sydney",
        "Europe/Berlin",
        "Europe/London",
        "Europe/Oslo",
        "Europe/Paris",
        "Europe/Stockholm",
        "Pacific/Auckland",
        "UTC",
    ];
    let zones = zones.map(|z| EnumOption::new(z, z)).to_vec();
    let programs = [("", "None"), ("firefox", "Firefox"), ("steam", "Steam")];
    let programs = programs.map(|(v, l)| EnumOption::new(v, l)).to_vec();
    let picture = Kind::Image {
        width: 200,
        height: 100,
    };
    vec![
        Field::new("on", "Switch", Kind::Bool)
            .default_value(true)
            .description("A description says what a setting does."),
        Field::new(
            "dpi",
            "Number",
            Kind::int_with(100, 12000, 50, Some(Unit::Dpi)),
        )
        .default_value(1600),
        Field::new("sensitivity", "With decimals", Kind::float(0.1, 2., None)).default_value(1.),
        Field::new("minutes", "Without a slider", Kind::int(0, 5999))
            .widget(Widget::Spinbox)
            .default_value(5),
        rate(),
        effect(None),
        named(effect(Some(Widget::Radio)), "radio", "All to be seen"),
        Field::new("name", "Text", Kind::string()).default_value("Desk unit"),
        Field::new("program", "Text from a list", Kind::string())
            .suggestions(programs)
            .default_value("org.gone.editor"),
        Field::new("zone", "From a long list", Kind::string())
            .suggestions(zones)
            .default_value("Asia/Tokyo"),
        Field::new("color", "Color", Kind::color()).default_value("#ff6600"),
        Field::new("glass", "With transparency", Kind::Color { alpha: true })
            .default_value("#0066ff80"),
        Field::new("binding", "Key binding", Kind::KeyBinding)
            .default_value(json!({ "action": "media.play_pause", "args": { "player": "any" } })),
        Field::new("picture", "Picture", picture.clone()).default_value(PICTURE),
        Field::new("no_picture", "No picture", picture.clone()),
        Field::new("file", "Picture file", picture).default_value("/usr/share/pixmaps/logo.png"),
    ]
}

fn large() -> Vec<Field> {
    let numbers = Kind::int_with(100, 12000, 50, Some(Unit::Dpi));
    let step = || Kind::Struct {
        fields: vec![
            effect(None),
            Field::new("color", "Color", Kind::color())
                .default_value("#ffffff")
                .visible_if(ogm_plugin_api::schema::Cond::ne("effect", "off")),
            Field::new(
                "wait",
                "Then wait",
                Kind::int_with(0, 60000, 100, Some(Unit::Ms)),
            )
            .widget(Widget::Spinbox)
            .description("Before the next step.")
            .default_value(0),
        ],
    };
    let page = Kind::Struct {
        fields: vec![
            Field::new("name", "Name", Kind::string()),
            Field::new("dpi", "DPI", numbers.clone()).default_value(1600),
        ],
    };
    let bounds = Kind::Struct {
        fields: vec![
            Field::new("low", "Low", Kind::int(0, 100)).default_value(20),
            Field::new("high", "High", Kind::int(0, 100)).default_value(80),
        ],
    };
    vec![
        Field::new("stages", "DPI stages", Kind::list(numbers, 1, 5))
            .default_value(json!([800, 1600, 3200])),
        Field::new("colors", "Colors", Kind::list(Kind::color(), 3, 3))
            .description("Exactly three: nothing to add or remove.")
            .default_value(json!(["#ff0000", "#00ff00", "#0000ff"])),
        Field::new("words", "Values", Kind::list(Kind::string(), 0, 4))
            .default_value(json!(["800", "1600"])),
        Field::new("steps", "Steps", Kind::list(step(), 0, 8)).default_value(json!([
            { "effect": "static", "color": "#ff0000", "wait": 500 },
            { "effect": "off" },
        ])),
        Field::new("profiles", "Profiles", Kind::list(page, 1, 4)).default_value(json!([
            { "name": "Work", "dpi": 1600 },
            { "name": "Games", "dpi": 800 },
        ])),
        Field::new("range", "Range", bounds).description("A struct with its fields."),
    ]
}

/// Kinds that need a [`Plug`](crate::widgets::value::Plug), as they are without one.
fn fallback() -> Vec<Field> {
    let curve = Kind::Curve {
        x: Axis::new("Temperature", 0., 100., Some(Unit::Celsius)),
        y: Axis::new("Speed", 0., 100., Some(Unit::Percent)),
        min_points: 2,
        max_points: 8,
    };
    let page = Kind::WebComponent {
        component: "actions/page".into(),
        height: 200,
    };
    vec![
        Field::new("curve", "Curve", curve),
        Field::new("web", "Web page", page),
    ]
}

/// 8 × 4 pixels, orange and blue squares.
const PICTURE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAECAIAAAA8r+mnAAAAHUlEQVR42mP4n8YARAxp/4EImc2AUwJTCMrGJQEAuBwsoRSTgBMAAAAASUVORK5CYII=";

impl Render for GalleryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = SECTIONS.map(|(id, label)| {
            let state = self.state.clone();
            Button::new(SharedString::from(format!("section-{id}")))
                .ghost()
                .small()
                .label(label)
                .selected(self.section == id)
                .on_click(move |_, _, cx| {
                    let section = Some(id.to_owned());
                    state.navigate(Route::Gallery { section }, cx);
                })
        });
        let last = self
            .last
            .clone()
            .unwrap_or_else(|| "Nothing changed.".into());
        let last = div()
            .id("last-change")
            .test_support()
            .aria_label(last.clone())
            .child(muted(last, cx).text_xs());
        let rows = self.editors.iter().map(|editor| field_row(editor, cx));
        Page::new("gallery-page", "Widgets")
            .child(h_flex().flex_wrap().gap_1().children(tabs))
            .child(last)
            .child(
                v_flex()
                    .gap_4()
                    .p_4()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .children(rows),
            )
    }
}
