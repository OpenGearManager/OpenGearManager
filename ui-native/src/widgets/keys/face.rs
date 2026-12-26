// SPDX-License-Identifier: MIT
//! What is on one key, and drawing it.

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Div, Hsla, ImageSource, ObjectFit, Pixels, Rgba, SharedString, TextRun,
    Window, div, img, px, relative,
};
use ogm_plugin_api::schema::LayoutKey;

/// The smallest text; what does not fit then is cut, and in the tooltip.
const SMALLEST: Pixels = px(9.);
/// Height of a line of the title, in its size: room for what goes below the line.
const TITLE_LINE: f32 = 1.3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyShape {
    #[default]
    Key,
    /// Something to turn: a round knob beside the text.
    Dial,
    /// A wide field to touch.
    Strip,
}

/// What a key shows. An empty one has only its own label, pale.
#[derive(Clone, Default)]
pub struct KeyFace {
    pub(super) title: Option<SharedString>,
    pub(super) icon: Option<IconName>,
    pub(super) image: Option<ImageSource>,
    pub(super) fill: Option<Hsla>,
    pub(super) light: Option<Hsla>,
    pub(super) badges: Vec<IconName>,
    pub(super) marked: bool,
    pub(super) problem: bool,
    pub(super) shape: KeyShape,
    pub(super) name: Option<SharedString>,
    pub(super) tooltip: Option<SharedString>,
}

impl KeyFace {
    pub fn new() -> Self {
        Self::default()
    }

    /// What is on the key: the name of its action. The key's own label is small below it.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Above the title.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// In place of the icon.
    pub fn image(mut self, image: impl Into<ImageSource>) -> Self {
        self.image = Some(image.into());
        self
    }

    /// The color of the whole key, as its light has. The text on it is black or white.
    pub fn fill(mut self, color: impl Into<Hsla>) -> Self {
        self.fill = Some(color.into());
        self
    }

    /// The color of a small light in the corner.
    pub fn light(mut self, color: impl Into<Hsla>) -> Self {
        self.light = Some(color.into());
        self
    }

    /// Small icons in the lower corner: which parts are in use. Only a few fit.
    pub fn badge(mut self, icon: IconName) -> Self {
        self.badges.push(icon);
        self
    }

    /// Belongs to what is selected elsewhere.
    pub fn marked(mut self, marked: bool) -> Self {
        self.marked = marked;
        self
    }

    /// Something on it does not work; say what in the tooltip.
    pub fn problem(mut self, problem: bool) -> Self {
        self.problem = problem;
        self
    }

    pub fn shape(mut self, shape: KeyShape) -> Self {
        self.shape = shape;
        self
    }

    /// For screen readers, instead of the key's label and the title.
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Everything about the key. Without one, the label if it had to be made small.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// Has more than its label.
    pub(super) fn has_content(&self) -> bool {
        self.title.is_some() || self.icon.is_some() || self.image.is_some()
    }
}

/// What a key is called.
pub(super) fn label(key: &LayoutKey) -> SharedString {
    match &key.label {
        Some(label) => label.to_string().into(),
        None => key.id.clone().into(),
    }
}

/// Black or white, whichever can be read better on `color`.
pub fn text_on(color: Hsla) -> Hsla {
    // Relative luminance as WCAG defines it; both contrasts are equal at 0.179.
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let c = Rgba::from(color);
    let light = 0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b);
    if light > 0.179 {
        gpui_kit::black()
    } else {
        gpui_kit::white()
    }
}

/// The size at which the widest of `words` fits into `width`, and whether it does.
fn fit<'a>(
    words: impl IntoIterator<Item = &'a str>,
    wanted: Pixels,
    width: Pixels,
    window: &Window,
) -> (Pixels, bool) {
    let system = window.text_system();
    let font = window.text_style().font();
    let measure = |word: &str, size: Pixels| {
        let run = TextRun {
            len: word.len(),
            font: font.clone(),
            color: gpui_kit::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = system.shape_line(word.to_owned().into(), size, &[run], None);
        line.width()
    };
    let words: Vec<&str> = words.into_iter().collect();
    // A little more, or rounding cuts it.
    let widest = |size| {
        words
            .iter()
            .map(|w| measure(w, size))
            .fold(px(0.), Pixels::max)
            + px(1.)
    };
    // Measured at each size, as the width of a font does not follow its size exactly.
    let mut size = wanted;
    while widest(size) > width {
        if size <= SMALLEST {
            return (SMALLEST, false);
        }
        size = (size - px(0.5)).max(SMALLEST);
    }
    (size, true)
}

/// The inside of a key of this size, and whether all its text can be read.
pub(super) fn draw(
    key: &LayoutKey,
    face: &KeyFace,
    (width, height): (Pixels, Pixels),
    text: Hsla,
    window: &Window,
    cx: &App,
) -> (Div, bool) {
    let label = label(key);
    let pad = px(3.);
    let dial = face.shape == KeyShape::Dial;
    if !face.has_content() {
        let pad = px(1.);
        let knob_size = height * 0.5;
        let inner = width - pad * 2. - if dial { knob_size * 2. } else { px(0.) };
        let wanted = (height * 0.34).clamp(SMALLEST, px(14.));
        let (size, fits) = fit([label.as_ref()], wanted, inner, window);
        let content = h_flex()
            .size_full()
            .px(pad)
            .justify_center()
            .text_color(text)
            .text_size(size)
            .line_height(relative(1.2))
            .when(dial, |this| this.gap_1p5().child(knob(knob_size, text)))
            .child(div().min_w_0().truncate().child(label));
        return (content, fits);
    }

    // Away from the round ends of a dial.
    let side = if dial { height * 0.28 } else { pad };
    let inner = width - side * 2.;
    let foot = px(12.);
    let room = height - foot - pad * 2.;
    // The picture is beside the text on a wide key, over it on others.
    let beside = width > height * 1.4;
    let title_size = px(11.);
    // On a small key a name that needs a second line is worth more than the icon.
    let icon = face.icon.filter(|_| match &face.title {
        Some(title) if !beside && room * 0.6 < title_size * TITLE_LINE * 2. => {
            // Unless a word is too long: it would be broken in two.
            fit([title.as_ref()], title_size, inner, window).1
                || !fit(title.split_whitespace(), title_size, inner, window).1
        }
        _ => true,
    });
    let picture: Option<AnyElement> = match (&face.image, icon) {
        (Some(image), _) => Some(
            img(image.clone())
                .size(room.min(px(48.)) * if face.title.is_some() { 0.55 } else { 1. })
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
        ),
        (None, Some(icon)) => Some(
            Icon::new(icon)
                .size((room * 0.36).clamp(px(12.), px(24.)))
                .text_color(text)
                .into_any_element(),
        ),
        (None, None) => None,
    };
    let knob_size = height * 0.42;
    let mut fits = true;
    let title = face.title.as_ref().map(|title| {
        let taken = if dial {
            knob_size + px(6.) + if picture.is_some() { px(18.) } else { px(0.) }
        } else if beside && picture.is_some() {
            px(24.)
        } else {
            px(0.)
        };
        let above = if picture.is_some() && !beside {
            room * 0.4
        } else {
            px(0.)
        };
        let wanted = title_size;
        let (size, words_fit) = if room - above < wanted * TITLE_LINE * 2. {
            // One line, or two that are smaller, before it is cut.
            let line = fit([title.as_ref()], wanted, inner - taken, window);
            let smaller = (room - above) / (TITLE_LINE * 2.);
            if line.1 || smaller < SMALLEST {
                line
            } else {
                fit(title.split_whitespace(), smaller, inner - taken, window)
            }
        } else {
            fit(title.split_whitespace(), wanted, inner - taken, window)
        };
        fits = words_fit;
        let lines = if words_fit {
            ((room - above) / (size * TITLE_LINE)).floor().max(1.)
        } else {
            1.
        };
        // Over all lines, about what the words take.
        let length = title.chars().count() as f32 * f32::from(size) * 0.55;
        fits &= length < f32::from(inner - taken) * lines * 0.9;
        div()
            .min_w_0()
            .text_size(size)
            .line_height(relative(TITLE_LINE))
            .when(!beside, |this| this.text_center())
            .line_clamp(lines as usize)
            .text_ellipsis()
            .child(title.clone())
    });
    let body = if beside { h_flex() } else { v_flex() };
    let body = body
        .flex_1()
        .min_h_0()
        .w_full()
        .items_center()
        .justify_center()
        .gap_1()
        .overflow_hidden()
        .when(dial, |this| this.child(knob(knob_size, text)))
        .children(picture)
        .children(title);
    let quiet = text.opacity(0.7);
    let foot = h_flex()
        .w_full()
        .h(foot)
        .flex_none()
        .justify_between()
        .text_size(SMALLEST)
        .line_height(foot)
        .text_color(quiet)
        .child(div().min_w_0().truncate().child(label))
        .child(
            h_flex().gap_0p5().flex_none().children(
                face.badges
                    .iter()
                    .map(|icon| Icon::new(*icon).size(px(10.)).text_color(quiet)),
            ),
        );
    let content = v_flex()
        .size_full()
        .py(pad)
        .px(side)
        .text_color(text)
        .child(body)
        .child(foot)
        .when_some(face.light, |this, color| {
            let light = div()
                .absolute()
                .top(px(4.))
                .right(px(4.))
                .size(px(8.))
                .rounded_full()
                .border_1()
                .border_color(cx.theme().foreground.opacity(0.5))
                .bg(color);
            this.child(light)
        });
    (content, fits)
}

/// A dial seen from above, with the line that shows where it stands.
fn knob(size: Pixels, color: Hsla) -> Div {
    div()
        .size(size)
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(color.opacity(0.6))
        .flex()
        .justify_center()
        .child(
            div()
                .mt(size * 0.12)
                .w(px(2.))
                .h(size * 0.26)
                .rounded_full()
                .bg(color.opacity(0.6)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_has_contrast_on_every_color() {
        let (black, white) = (gpui_kit::black(), gpui_kit::white());
        for (color, text) in [
            (0xffffff, black),
            (0xff5500, black),
            (0x00ff00, black),
            (0x808080, black),
            (0x0000ff, white),
            (0x800000, white),
            (0x000000, white),
        ] {
            assert_eq!(text_on(gpui_kit::rgb(color).into()), text, "{color:06x}");
        }
    }
}
