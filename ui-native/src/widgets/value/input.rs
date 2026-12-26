// SPDX-License-Identifier: MIT
//! Fields to type in: text, key bindings, JSON, and numbers with slider and buttons.
//!
//! What can be read and is right is reported while typing; the rest when the user is done,
//! with Enter or by leaving the field. Escape brings back what was there before.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    Escape, Input, InputEvent, InputState, MoveDown, MovePageDown, MovePageUp, MoveUp,
};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, SharedString, Subscription, TestSupportExt as _, Window,
    div, px,
};
use ogm_plugin_api::schema::{Field, Kind, Widget};
use serde_json::{Value, json};

use super::text::{Steps, from_text, number_text, to_text, unit_label, with_unit};
use super::{Body, ValueEditor, check};
use crate::ui::muted;

pub(super) struct TextInput {
    state: Entity<InputState>,
    /// For Escape: the value when the user came to the field, or last pressed Enter.
    before: Value,
    _events: Subscription,
}

impl TextInput {
    pub fn new(
        field: &Rc<Field>,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Self {
        let placeholder = match field.kind {
            Kind::KeyBinding => "No action; or its id, such as media.play_pause",
            _ => "",
        };
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(to_text(&field.kind, value))
                .placeholder(placeholder)
        });
        let events = cx.subscribe_in(&state, window, |editor, _, event, window, cx| {
            editor.on_input(event, window, cx);
        });
        Self {
            state,
            before: value.clone(),
            _events: events,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    /// Shows the value, unless the user is typing another one.
    pub fn show(&mut self, editor: &ValueEditor, window: &mut Window, cx: &mut App) {
        if !editor.typing {
            self.write(&editor.field.kind, &editor.value, window, cx);
        }
    }

    pub fn write(&self, kind: &Kind, value: &Value, window: &mut Window, cx: &mut App) {
        let text = to_text(kind, value);
        self.state.update(cx, |state, cx| {
            // Setting it moves the cursor.
            if state.value() != text {
                state.set_value(text, window, cx);
            }
        });
    }

    /// The field with its keys, to put a label or buttons in.
    pub fn frame(
        &self,
        editor: &ValueEditor,
        cx: &mut Context<ValueEditor>,
        dress: impl FnOnce(Input) -> Input,
    ) -> Div {
        let input = Input::new(&self.state)
            .id("control")
            .aria_label(editor.label())
            .disabled(editor.disabled);
        let wrong = !editor.typing && !editor.own_problems().is_empty();
        let danger = cx.theme().danger;
        div()
            .w_full()
            .capture_action(cx.listener(|editor, _: &Escape, window, cx| {
                if editor.undo_typing(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(dress(input).when(wrong, |input| input.border_color(danger)))
    }

    pub fn render(&self, editor: &ValueEditor, cx: &mut Context<ValueEditor>) -> AnyElement {
        let mono = cx.theme().mono_font_family.clone();
        let code = !matches!(editor.field.kind, Kind::String { .. });
        let args = editor.value.get("args").map(|args| format!("With {args}"));
        div()
            .w_full()
            .max_w(px(420.))
            .child(self.frame(editor, cx, |input| {
                input.when(code, |input| input.font_family(mono))
            }))
            .children(args.map(|args| muted(args, cx).text_xs().pt_1()))
            .into_any_element()
    }
}

impl ValueEditor {
    fn text_input(&mut self) -> Option<&mut TextInput> {
        match &mut self.body {
            Body::Text(text) => Some(text),
            Body::Number(number) => Some(&mut number.text),
            Body::Color(color) => Some(&mut color.text),
            _ => None,
        }
    }

    /// The value of the text now.
    fn typed(&mut self, cx: &App) -> Option<Value> {
        let text = self.text_input()?.state.read(cx).value();
        Some(from_text(&self.field.kind, &text, &self.value))
    }

    fn on_input(&mut self, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Focus => {
                let value = self.value.clone();
                if let Some(input) = self.text_input() {
                    input.before = value;
                }
            }
            InputEvent::Change => {
                self.typing = true;
                if let Some(value) = self.typed(cx)
                    && check(&self.field, &value, &self.context.layouts).is_empty()
                {
                    self.edit(value, cx);
                    self.show_beside_text(window, cx);
                }
                cx.notify();
            }
            InputEvent::Blur => self.finish_typing(window, cx),
            InputEvent::PressEnter { .. } => {
                self.finish_typing(window, cx);
                let value = self.value.clone();
                if let Some(input) = self.text_input() {
                    input.before = value;
                }
            }
        }
    }

    /// Takes the text as it is, right or wrong. Untouched text says nothing: a value may
    /// have more digits than the field shows.
    fn finish_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.typing) {
            return;
        }
        if let Some(value) = self.typed(cx) {
            self.edit(value, cx);
            self.show_value(window, cx);
        }
        cx.notify();
    }

    /// `false`: there was nothing to undo, so Escape is for something else.
    fn undo_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(before) = self.text_input().map(|input| input.before.clone()) else {
            return false;
        };
        if !self.typing && before == self.value {
            return false;
        }
        self.typing = false;
        self.edit(before, cx);
        self.show_value(window, cx);
        cx.notify();
        true
    }

    /// The user is typing: the slider or color beside the text follows, the text stays.
    fn show_beside_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.body {
            Body::Number(number) => number.show_slider(&self.value, window, cx),
            Body::Color(color) => color.show_picker(&self.value, window, cx),
            _ => {}
        }
    }
}

pub(super) struct NumberInput {
    pub text: TextInput,
    slider: Option<(Entity<SliderState>, Subscription)>,
    steps: Steps,
}

impl NumberInput {
    pub fn new(
        field: &Rc<Field>,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Self {
        let steps = Steps::of(&field.kind).expect("a number");
        let wanted = field.hints.widget != Some(Widget::Spinbox) && steps.fits_slider();
        let slider = wanted.then(|| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(steps.min as f32)
                    .max(steps.max as f32)
                    .step(steps.step as f32)
                    .default_value(value.as_f64().unwrap_or(steps.min) as f32)
            });
            let events = cx.subscribe_in(&state, window, |editor, _, event, window, cx| {
                if let SliderEvent::Change(value) = event {
                    editor.typing = false;
                    editor.set_number(f64::from(value.end()), false, window, cx);
                }
            });
            (state, events)
        });
        Self {
            text: TextInput::new(field, value, window, cx),
            slider,
            steps,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.text.focus(window, cx);
    }

    pub fn show(&mut self, editor: &ValueEditor, window: &mut Window, cx: &mut App) {
        self.text.show(editor, window, cx);
        self.show_slider(&editor.value, window, cx);
    }

    fn show_slider(&self, value: &Value, window: &mut Window, cx: &mut App) {
        if let (Some((slider, _)), Some(n)) = (&self.slider, value.as_f64()) {
            slider.update(cx, |slider, cx| slider.set_value(n as f32, window, cx));
        }
    }

    pub fn render(&self, editor: &ValueEditor, cx: &mut Context<ValueEditor>) -> AnyElement {
        let (Kind::Int { unit, .. } | Kind::Float { unit, .. }) = &editor.field.kind else {
            unreachable!("made for numbers");
        };
        let unit = unit_label(unit.as_ref()).to_owned();
        let label = editor.label();
        let button = |id: &'static str, icon, verb: &str, count: f64| {
            let step = with_unit(&number_text(self.steps.step), None);
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                // The arrow keys do the same from the field.
                .tab_stop(false)
                .disabled(editor.disabled)
                .accessibility_label(SharedString::from(format!("{label}: {verb} by {step}")))
                .on_click(cx.listener(move |editor, _, window, cx| {
                    editor.step_number(count, window, cx);
                }))
        };
        let less = button("less", IconName::Minus, "less", -1.);
        let more = button("more", IconName::Plus, "more", 1.);
        let unit = (!unit.is_empty()).then(|| muted(unit, cx).text_xs());
        let after = h_flex().gap_1().children(unit).child(more);
        let field = self
            .text
            .frame(editor, cx, |input| input.prefix(less).suffix(after));
        let field = field
            .w(px(170.))
            .flex_shrink_0()
            .capture_action(cx.listener(|e, _: &MoveUp, w, cx| e.step_key(1., w, cx)))
            .capture_action(cx.listener(|e, _: &MoveDown, w, cx| e.step_key(-1., w, cx)))
            .capture_action(cx.listener(|e, _: &MovePageUp, w, cx| e.step_key(10., w, cx)))
            .capture_action(cx.listener(|e, _: &MovePageDown, w, cx| e.step_key(-10., w, cx)));
        let slider = self.slider.as_ref().map(|(slider, _)| {
            let slider = Slider::new(slider)
                .disabled(editor.disabled)
                .accessibility_label(editor.label());
            // Room for the thumb at both ends.
            let frame = div().id("slider").test_support().flex_1().px_2();
            let frame = frame.min_w(px(120.)).max_w(px(320.)).child(slider);
            frame.when(editor.disabled, |slider| slider.opacity(0.5))
        });
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_x_3()
            .children(slider)
            .child(field)
            .into_any_element()
    }
}

impl ValueEditor {
    fn step_key(&mut self, count: f64, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.step_number(count, window, cx);
    }

    fn step_number(&mut self, count: f64, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Number(number) = &self.body else {
            return;
        };
        if self.disabled {
            return;
        }
        let steps = number.steps;
        // From what the field shows, even if it is not finished.
        let typed = self.typed(cx).and_then(|v| v.as_f64());
        let now = typed.unwrap_or_else(|| steps.snap(0.));
        self.typing = false;
        self.set_number(steps.moved(now, count), true, window, cx);
    }

    fn set_number(&mut self, n: f64, slider: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Number(number) = &self.body else {
            return;
        };
        let n = number.steps.snap(n);
        let value = match self.field.kind {
            Kind::Int { .. } => json!(n as i64),
            _ => json!(n),
        };
        number.text.write(&self.field.kind, &value, window, cx);
        // The slider is where it was dragged to; it may be between two steps.
        if slider {
            number.show_slider(&value, window, cx);
        }
        self.edit(value, cx);
        cx.notify();
    }
}
