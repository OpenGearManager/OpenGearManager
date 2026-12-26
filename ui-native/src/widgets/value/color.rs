// SPDX-License-Identifier: MIT
//! Colors: a swatch that opens a picker, and the color as text.

use std::rc::Rc;

use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, Hsla, Rgba, SharedString, Subscription, Window};
use gpui_kit::{div, px, rgb};
use ogm_plugin_api::schema::{self, Field, Kind};
use serde_json::{Value, json};

use super::input::TextInput;
use super::{Body, ValueEditor};

/// Offered first: what lights can show clearly, and off.
const LIGHTS: [u32; 12] = [
    0xff0000, 0xff6600, 0xffaa00, 0xffff00, 0x00ff00, 0x00ffaa, 0x00ffff, 0x0066ff, 0x0000ff,
    0x8800ff, 0xff00ff, 0xffffff,
];

pub(super) struct ColorInput {
    pub text: TextInput,
    picker: Entity<ColorPickerState>,
    _events: Subscription,
}

impl ColorInput {
    pub fn new(
        field: &Rc<Field>,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Self {
        let picker = cx.new(|cx| {
            let state = ColorPickerState::new(window, cx);
            match color(value) {
                Some(color) => state.default_value(color),
                None => state,
            }
        });
        let events = cx.subscribe_in(&picker, window, |editor, _, event, window, cx| {
            let ColorPickerEvent::Change(color) = event;
            if let Some(color) = color {
                editor.pick_color(*color, window, cx);
            }
        });
        Self {
            text: TextInput::new(field, value, window, cx),
            picker,
            _events: events,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.text.focus(window, cx);
    }

    pub fn show(&mut self, editor: &ValueEditor, window: &mut Window, cx: &mut App) {
        self.text.show(editor, window, cx);
        self.show_picker(&editor.value, window, cx);
    }

    pub fn show_picker(&self, value: &Value, window: &mut Window, cx: &mut App) {
        if let Some(color) = color(value) {
            self.picker
                .update(cx, |picker, cx| picker.set_value(color, window, cx));
        }
    }

    pub fn render(&self, editor: &ValueEditor, cx: &mut Context<ValueEditor>) -> AnyElement {
        let label = SharedString::from(format!("{}: choose", editor.field.label));
        let swatch = if editor.disabled {
            let color = color(&editor.value).unwrap_or(cx.theme().muted);
            let square = div().size_8().rounded(cx.theme().radius).border_1();
            square
                .border_color(cx.theme().border)
                .bg(color)
                .opacity(0.5)
                .into_any_element()
        } else {
            ColorPicker::new(&self.picker)
                .featured_colors(LIGHTS.map(|c| rgb(c).into()).to_vec())
                .accessibility_label(label)
                .into_any_element()
        };
        let mono = cx.theme().mono_font_family.clone();
        let text = self.text.frame(editor, cx, |input| input.font_family(mono));
        h_flex()
            .gap_2()
            .child(swatch)
            .child(text.w(px(130.)))
            .into_any_element()
    }
}

impl ValueEditor {
    fn pick_color(&mut self, color: Hsla, window: &mut Window, cx: &mut Context<Self>) {
        let Kind::Color { alpha } = self.field.kind else {
            return;
        };
        let color = Rgba::from(color);
        let byte = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
        let color = schema::Rgba {
            r: byte(color.r),
            g: byte(color.g),
            b: byte(color.b),
            a: if alpha { byte(color.a) } else { 255 },
        };
        let value = json!(color.to_string());
        self.typing = false;
        if let Body::Color(input) = &self.body {
            input.text.write(&self.field.kind, &value, window, cx);
        }
        self.edit(value, cx);
        cx.notify();
    }
}

fn color(value: &Value) -> Option<Hsla> {
    let color: schema::Rgba = value.as_str()?.parse().ok()?;
    let part = |byte: u8| f32::from(byte) / 255.;
    let (r, g, b, a) = (part(color.r), part(color.g), part(color.b), part(color.a));
    Some(Rgba { r, g, b, a }.into())
}
