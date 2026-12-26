// SPDX-License-Identifier: MIT
//! Pieces the sections of the Plugins page share.

use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, Image, ImageFormat, SharedString, Window, div, img};
use ogm_protocol::actions::ActionType;

use crate::assets::named_icon;
use crate::ui::{Cut, cut, frame, heading, muted};

/// A title, what it is about, and content below.
pub fn section(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    action: Option<Button>,
    cx: &App,
) -> Div {
    v_flex().gap_3().pt_2().child(
        h_flex()
            .justify_between()
            .items_start()
            .gap_4()
            .child(
                v_flex()
                    .min_w_0()
                    .child(heading(title.into()))
                    .child(muted(description, cx)),
            )
            .children(action.map(|a| div().flex_shrink_0().child(a))),
    )
}

/// Rows in a frame, with lines between them.
pub fn rows(rows: impl IntoIterator<Item = impl IntoElement>, cx: &App) -> Div {
    let border = cx.theme().border;
    let rows = rows.into_iter().enumerate().map(|(i, row)| {
        div()
            .when(i > 0, |this| this.border_t_1().border_color(border))
            .child(row)
    });
    frame(cx).children(rows)
}

/// Small print in the font for code: ids, paths.
pub fn code(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .font_family(cx.theme().mono_font_family.clone())
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// The same in one line, which may be cut.
pub fn code_line(text: String, cx: &App) -> Cut {
    cut(text)
        .text_xs()
        .font_family(cx.theme().mono_font_family.clone())
        .text_color(cx.theme().muted_foreground)
}

/// A button that shows the current choice and opens the others.
pub fn choice<T: Clone + PartialEq + 'static>(
    id: impl Into<SharedString>,
    label: &str,
    current: &T,
    options: Vec<(T, SharedString)>,
    disabled: bool,
    pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let shown = (options.iter().find(|(value, _)| value == current))
        .map_or_else(|| "None".into(), |(_, text)| text.clone());
    let current = current.clone();
    let pick = Rc::new(pick);
    Button::new(id.into())
        .outline()
        .small()
        .label(shown.clone())
        .accessibility_label(format!("{label}: {shown}"))
        .dropdown_caret(true)
        .disabled(disabled)
        .dropdown_menu(move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, text)| {
                let (pick, value) = (pick.clone(), value.clone());
                menu.item(
                    PopupMenuItem::new(text.clone())
                        .checked(value == current)
                        .on_click(move |_, window, cx| pick(value.clone(), window, cx)),
                )
            })
        })
        .into_any_element()
}

/// The picture of an action type: one of the app's icons or the plugin's own.
pub fn type_icon(ty: &ActionType, cx: &App) -> AnyElement {
    let icon = ty.icon.as_deref().unwrap_or_default();
    if let Some(image) = data_image(icon) {
        return img(image).size_4().flex_shrink_0().into_any_element();
    }
    Icon::new(named_icon(icon).unwrap_or(IconName::Puzzle))
        .size_4()
        .flex_shrink_0()
        .text_color(cx.theme().muted_foreground)
        .into_any_element()
}

/// Plugins send pictures as `data:<type>;base64,…`.
fn data_image(url: &str) -> Option<Arc<Image>> {
    let (kind, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let format = match kind.split(';').next()? {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::Webp,
        "image/gif" => ImageFormat::Gif,
        "image/bmp" => ImageFormat::Bmp,
        "image/svg+xml" => ImageFormat::Svg,
        _ => return None,
    };
    let bytes = STANDARD.decode(data).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_pictures_of_plugins() {
        let png = data_image("data:image/png;base64,iVBORw0KGgo=").expect("a picture");
        assert_eq!(png.format, ImageFormat::Png);
        assert!(data_image("data:image/svg+xml;charset=utf8;base64,PHN2Zz4=").is_some());
        for bad in [
            "keyboard",
            "",
            "data:text/html;base64,AAAA",
            "data:image/png;base64,%",
        ] {
            assert!(data_image(bad).is_none(), "{bad}");
        }
    }
}
