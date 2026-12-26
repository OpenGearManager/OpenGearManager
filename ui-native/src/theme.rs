// SPDX-License-Identifier: MIT
//! The theme of GPUI Kit, with colors that can be read where the app uses them.
//!
//! The kit's own colors for success, warning, danger and information are made for filled
//! surfaces. Here they are the color of texts, thin frames and dots too, so they need a
//! contrast of 4.5 to 1 (WCAG AA) to the background: the test checks that. In dark mode the
//! kit also writes red on red in filled buttons.

use std::rc::Rc;

use gpui_kit::App;
use gpui_kit::component::{ActiveTheme as _, Theme};

/// Puts these colors into the light and the dark theme. Before the first window.
pub fn init(cx: &mut App) {
    let mode = cx.theme().mode;
    Theme::update(cx, |theme| {
        let mut light = (*theme.light_theme).clone();
        let colors = &mut light.colors;
        colors.success = Some("#15803d".into());
        colors.warning = Some("#92570a".into());
        colors.danger = Some("#c81e1e".into());
        colors.info = Some("#0e7490".into());
        colors.muted_foreground = Some("#636363".into());
        colors.table_head_foreground = Some("#636363".into());
        // Needs 3 to 1: it only shows where the keyboard is.
        colors.ring = Some("#737373".into());
        theme.light_theme = Rc::new(light);

        let mut dark = (*theme.dark_theme).clone();
        let colors = &mut dark.colors;
        let ink = Some("#0a0a0a".into());
        colors.success_foreground = ink.clone();
        colors.warning_foreground = ink.clone();
        colors.danger_foreground = ink.clone();
        colors.info_foreground = ink;
        colors.table_head_foreground = Some("#a3a3a3".into());
        theme.dark_theme = Rc::new(dark);
    });
    Theme::change(mode, None, cx);
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::ThemeMode;
    use gpui_kit::{Hsla, Rgba, TestAppContext};

    use super::*;

    fn over(top: Hsla, below: Hsla) -> Rgba {
        let (top, below) = (Rgba::from(top), Rgba::from(below));
        let mix = |a: f32, b: f32| a * top.a + b * (1. - top.a);
        Rgba {
            r: mix(top.r, below.r),
            g: mix(top.g, below.g),
            b: mix(top.b, below.b),
            a: 1.,
        }
    }

    fn luminance(c: Rgba) -> f32 {
        let part = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b)
    }

    fn contrast(text: Hsla, below: Rgba) -> f32 {
        let (a, b) = (luminance(over(text, below.into())), luminance(below));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[gpui_kit::test]
    fn texts_can_be_read_in_light_and_dark(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| {
                Theme::change(mode, None, cx);
                let theme = cx.theme();
                let solid = |c: Hsla| over(c, theme.background);
                let mut poor = Vec::new();
                let mut check = |what: String, text: Hsla, below: Rgba, least: f32| {
                    let found = contrast(text, below);
                    if found < least {
                        poor.push(format!("{mode:?}, {what}: {found:.2}"));
                    }
                };
                for (name, color, on_it) in [
                    ("success", theme.success, theme.success_foreground),
                    ("warning", theme.warning, theme.warning_foreground),
                    ("danger", theme.danger, theme.danger_foreground),
                    ("info", theme.info, theme.info_foreground),
                ] {
                    // Tags and messages in a frame; the bars of the Actions page and alerts
                    // have a trace of the color behind them.
                    check(name.into(), color, solid(theme.background), 4.5);
                    check(
                        format!("{name} in the sidebar"),
                        color,
                        solid(theme.sidebar),
                        4.5,
                    );
                    let tint = solid(color.opacity(0.04));
                    check(format!("{name} in an alert"), color, tint, 4.5);
                    // Filled: buttons, tags.
                    check(format!("on {name}"), on_it, solid(color), 4.5);
                }
                let muted = theme.muted_foreground;
                for (name, below) in [
                    ("the page", theme.background),
                    ("the sidebar", theme.sidebar),
                    ("a chosen entry", theme.sidebar_accent),
                    ("a tile", theme.muted),
                    ("a popup", theme.popover),
                ] {
                    check(format!("muted on {name}"), muted, solid(below), 4.5);
                    check(
                        format!("text on {name}"),
                        theme.foreground,
                        solid(below),
                        4.5,
                    );
                }
                check("focus ring".into(), theme.ring, solid(theme.background), 3.);
                assert!(poor.is_empty(), "{poor:#?}");
            });
        }
    }
}
