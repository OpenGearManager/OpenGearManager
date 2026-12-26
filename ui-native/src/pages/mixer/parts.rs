// SPDX-License-Identifier: MIT
//! Pieces the parts of the Mixer page share: cards, choices, fields and sliders that change
//! something at once, and questions.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, EventEmitter, Role, SharedString, Subscription,
    TestSupportExt as _, Window, div,
};
use ogm_mixer_model::backend::Device;
use ogm_mixer_model::model::{Channel, Direction, Document, Effect};

use crate::assets::named_icon;
use crate::mixer_store::MixerStore;
use crate::ui::{heading, muted};

pub fn percent(volume: f64) -> String {
    format!("{} %", (volume * 100.).round())
}

/// The name of the channel's icon: its own, or the usual one of its kind.
pub fn icon_name(c: &Channel) -> &str {
    match (c.icon.as_deref(), c.direction) {
        (Some(icon), _) if !icon.is_empty() => icon,
        (_, Direction::Output) => "speaker",
        (_, Direction::Input) => "microphone",
    }
}

pub fn channel_icon(c: &Channel) -> IconName {
    named_icon(icon_name(c)).unwrap_or(match c.direction {
        Direction::Output => IconName::Volume2,
        Direction::Input => IconName::Mic,
    })
}

/// The text with a capital at its start, unless it starts with a file or a number.
pub fn capital(text: &str) -> String {
    let start = text.split_whitespace().next().unwrap_or_default();
    let start = start.trim_end_matches([':', ',', '.']);
    if start.contains(['.', '/', '_']) {
        return text.to_owned();
    }
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// A microphone of a noise filter looks like any other, so it says what it is.
pub fn device_name(d: &Device) -> String {
    let name = [&d.description, &d.name]
        .into_iter()
        .find(|n| !n.is_empty());
    let name = name.cloned().unwrap_or_default();
    if d.is_virtual {
        format!("{name} (virtual)")
    } else {
        name
    }
}

/// A title, what it is about, and content below.
pub fn section(title: impl IntoElement, about: Option<&'static str>, cx: &App) -> Div {
    v_flex().w_full().min_w_0().p_4().gap_3().child(
        v_flex()
            .min_w_0()
            .child(heading(title))
            .children(about.map(|text| muted(text, cx))),
    )
}

/// The same in a frame.
pub fn card(title: impl IntoElement, about: Option<&'static str>, cx: &App) -> Div {
    let card = section(title, about, cx).border_1();
    (card.border_color(cx.theme().border)).rounded(cx.theme().radius_lg)
}

/// What went wrong, below what caused it.
pub fn error_line(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let text = text.into();
    div()
        .id(id.into())
        .test_support()
        .role(Role::Alert)
        .aria_label(text.clone())
        .text_sm()
        .text_color(cx.theme().danger)
        .child(text)
        .into_any_element()
}

/// The error the last change had at `path`. [`super::MixerPage::shown_errors`] must know the
/// path, or a message says it too.
pub fn field_error(path: &str, mixer: &MixerStore, cx: &App) -> Option<AnyElement> {
    let reason = capital(mixer.error_at(path)?);
    Some(error_line(format!("error-{path}"), reason, cx))
}

type Pick<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// A button that shows the current choice and opens the others.
#[derive(IntoElement)]
pub struct Choice<T: Clone + PartialEq + 'static> {
    id: SharedString,
    label: SharedString,
    current: Option<T>,
    options: Vec<(T, SharedString)>,
    placeholder: SharedString,
    pick: Pick<T>,
}

impl<T: Clone + PartialEq + 'static> Choice<T> {
    /// `label` says what is chosen, for screen readers.
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        current: Option<T>,
        options: Vec<(T, SharedString)>,
        pick: impl Fn(T, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            current,
            options,
            placeholder: "Choose…".into(),
            pick: Rc::new(pick),
        }
    }

    /// Without a current choice.
    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }
}

impl<T: Clone + PartialEq + 'static> RenderOnce for Choice<T> {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            current,
            options,
            pick,
            ..
        } = self;
        let chosen = options.iter().find(|(v, _)| Some(v) == current.as_ref());
        let shown = chosen.map_or(self.placeholder, |(_, text)| text.clone());
        Button::new(self.id)
            .outline()
            .w_full()
            .accessibility_label(format!("{}: {shown}", self.label))
            .child(div().flex_1().min_w_0().truncate().child(shown))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(options.len() > 12);
                options.iter().fold(menu, |menu, (value, text)| {
                    let (pick, value) = (pick.clone(), value.clone());
                    menu.item(
                        PopupMenuItem::new(text.clone())
                            .checked(Some(&value) == current.as_ref())
                            .on_click(move |_, window, cx| pick(value.clone(), window, cx)),
                    )
                })
            })
    }
}

/// A label with its control beside it.
pub fn labelled(label: &'static str, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .w_full()
        .items_start()
        .gap_3()
        .child(
            h_flex()
                .h_8()
                .w_16()
                .flex_shrink_0()
                .child(muted(label, cx)),
        )
        .child(v_flex().flex_1().min_w_0().gap_1().child(control))
}

pub fn small_icon(icon: IconName) -> Icon {
    Icon::new(icon).small().flex_shrink_0()
}

/// Asks before something that cannot be taken back at once.
pub fn ask(
    title: String,
    text: String,
    yes: &'static str,
    danger: bool,
    done: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let done = Rc::new(done);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let done = done.clone();
        dialog
            .title(title.clone())
            .description(text.clone())
            .confirm()
            .ok_text(yes)
            .when(danger, |d| d.ok_variant(ButtonVariant::Danger))
            .on_ok(move |_, window, cx| {
                done(window, cx);
                true
            })
    });
}

// ---- where an effect is

/// An effect of a channel, or with `device` of its route there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub channel: String,
    pub device: Option<String>,
}

impl Place {
    /// The route's index, and the effects there.
    pub fn effects<'a>(&self, d: &'a Document) -> Option<(Option<usize>, &'a [Effect])> {
        let c = d.channel(&self.channel)?;
        Some(match &self.device {
            None => (None, &c.effects),
            Some(device) => {
                let route = c.routes.iter().position(|r| r.device == *device)?;
                (Some(route), &c.routes[route].effects)
            }
        })
    }

    /// The first effect that `fits`, with its route's and its own index.
    pub fn find(
        &self,
        mixer: &MixerStore,
        fits: fn(&Effect) -> bool,
    ) -> Option<(Option<usize>, usize, Effect)> {
        let (route, effects) = self.effects(mixer.document()?)?;
        let index = effects.iter().position(fits)?;
        Some((route, index, effects[index].clone()))
    }
}

// ---- a slider

/// A slider whose value is somewhere else: [`Self::show`] gives it, `changed` reports every
/// step of a drag.
#[derive(Clone)]
pub struct LiveSlider {
    state: Entity<SliderState>,
    _events: Rc<Subscription>,
}

impl LiveSlider {
    pub fn new<V: 'static>(
        (min, max): (f32, f32),
        changed: impl Fn(&mut V, f64, &mut Context<V>) + 'static,
        cx: &mut Context<V>,
    ) -> Self {
        let state = cx.new(|_| SliderState::new().min(min).max(max).step(1.));
        let events = cx.subscribe(&state, move |this, _, event, cx| {
            if let SliderEvent::Change(value) = event {
                changed(this, f64::from(value.end()), cx);
            }
        });
        Self {
            state,
            _events: Rc::new(events),
        }
    }

    /// A volume of 0–1 in steps of 1 %.
    pub fn volume<V: 'static>(
        changed: impl Fn(&mut V, f64, &mut Context<V>) + 'static,
        cx: &mut Context<V>,
    ) -> Self {
        let changed = move |this: &mut V, value: f64, cx: &mut Context<V>| {
            changed(this, value / 100., cx);
        };
        Self::new((0., 100.), changed, cx)
    }

    pub fn show(&self, value: f64, window: &mut Window, cx: &mut App) {
        let value = value.round() as f32;
        if self.state.read(cx).value().end() != value {
            self.state
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }

    pub fn now(&self, cx: &App) -> f64 {
        f64::from(self.state.read(cx).value().end())
    }

    pub fn slider(&self, label: impl Into<SharedString>) -> Slider {
        Slider::new(&self.state).accessibility_label(label)
    }
}

// ---- a text field

/// What the user did in a [`LiveInput`].
#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent {
    Focus,
    /// Enter, or the field was left, with another text.
    Commit(String),
    /// Arrow up (1) or down (-1), only with [`LiveInput::numeric`]. Counts from the text now,
    /// which was committed first.
    Step(f64),
}

/// A field for a value that is changed at once, when the user is done with typing: Enter or
/// leaving the field commits, Escape brings the value back.
pub struct LiveInput {
    state: Entity<InputState>,
    label: SharedString,
    /// As it is elsewhere.
    value: SharedString,
    typing: bool,
    /// Why the last text was refused: it stays, to be corrected.
    error: Option<SharedString>,
    /// The user gave up, so what was wrong with their text says nothing any more.
    given_up: bool,
    unit: Option<&'static str>,
    numeric: bool,
    mono: bool,
    _events: Subscription,
}

impl EventEmitter<LiveEvent> for LiveInput {}

impl LiveInput {
    pub fn new(
        label: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = placeholder.into();
        let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let events = cx.subscribe_in(&state, window, |this, _, event, _, cx| match event {
            InputEvent::Focus => cx.emit(LiveEvent::Focus),
            InputEvent::Change => this.typing = true,
            InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit(cx),
        });
        Self {
            state,
            label: label.into(),
            value: SharedString::default(),
            typing: false,
            error: None,
            given_up: false,
            unit: None,
            numeric: false,
            mono: false,
            _events: events,
        }
    }

    pub fn unit(mut self, unit: &'static str) -> Self {
        self.unit = Some(unit);
        self
    }

    /// Only a number, which the arrow keys change.
    pub fn numeric(mut self) -> Self {
        self.numeric = true;
        self
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    /// Shows the value as it is now, unless the user is typing or their text was refused.
    pub fn show(
        &mut self,
        value: impl Into<SharedString>,
        error: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.value = value.into();
        if error.is_none() {
            self.given_up = false;
        }
        let error = error.filter(|_| !self.given_up).map(|e| capital(e).into());
        if self.error != error {
            self.error = error;
            cx.notify();
        }
        if !self.typing && self.error.is_none() {
            self.write(window, cx);
        }
    }

    /// Says what is wrong with the text, without asking anybody.
    fn refuse(&mut self, reason: &'static str, cx: &mut Context<Self>) {
        self.error = Some(reason.into());
        cx.notify();
    }

    fn write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.value.clone();
        self.state.update(cx, |state, cx| {
            if state.value() != value {
                state.set_value(value, window, cx);
            }
        });
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.typing) {
            return;
        }
        let text = self.state.read(cx).value();
        self.given_up = false;
        if self.numeric && number(&text).is_none() {
            return self.refuse("This is not a number.", cx);
        }
        if text == self.value {
            self.error = None;
            cx.notify();
        } else {
            cx.emit(LiveEvent::Commit(text.to_string()));
        }
    }

    /// `false`: there was nothing to bring back, so Escape is for something else.
    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let changed = self.state.read(cx).value() != self.value || self.error.is_some();
        self.typing = false;
        self.given_up = true;
        self.error = None;
        cx.notify();
        self.write(window, cx);
        changed
    }

    fn step(&mut self, by: f64, cx: &mut Context<Self>) {
        if !self.numeric {
            return cx.propagate();
        }
        self.commit(cx);
        cx.emit(LiveEvent::Step(by));
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }
}

impl Render for LiveInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let input = Input::new(&self.state)
            .id("input")
            .aria_label(self.label.clone())
            .when(self.error.is_some(), |input| {
                input.border_color(theme.danger)
            })
            .when(self.mono, |i| i.font_family(theme.mono_font_family.clone()))
            .when_some(self.unit, |i, unit| i.suffix(muted(unit, cx).text_xs()));
        div()
            .w_full()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.undo(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(1., cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(-1., cx)))
            .child(input)
            .children(
                (self.error.clone())
                    .map(|text| div().pt_1().child(error_line("field-error", text, cx))),
            )
    }
}

/// A number as typed: `,` is a decimal point too, and `1.2k` is 1200.
pub fn number(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".").to_lowercase();
    let (digits, factor) = match text.strip_suffix('k') {
        Some(digits) => (digits.trim_end(), 1000.),
        None => (text.as_str(), 1.),
    };
    let number: f64 = digits.parse().ok()?;
    number.is_finite().then_some(number * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_as_people_type_them() {
        for (text, value) in [
            ("105", Some(105.)),
            (" -3,5 ", Some(-3.5)),
            ("1.2k", Some(1200.)),
            ("2 K", Some(2000.)),
            ("", None),
            ("k", None),
            ("loud", None),
            ("inf", None),
        ] {
            assert_eq!(number(text), value, "{text}");
        }
    }

    #[test]
    fn writes_volumes_in_percent() {
        assert_eq!(percent(0.505), "51 %");
        assert_eq!(percent(0.), "0 %");
        assert_eq!(capital("must not be empty"), "Must not be empty");
        assert_eq!(capital("mixer.toml: line 3"), "mixer.toml: line 3");
    }
}
