// SPDX-License-Identifier: MIT
//! Pieces that the tabs of a device share.

use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, SharedString, div};

use crate::ui::{frame, heading, muted};

/// A frame with a title; put the content below with `child`.
pub fn card(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> Div {
    frame(cx).child(
        h_flex()
            .justify_between()
            .items_start()
            .gap_4()
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                v_flex()
                    .min_w_0()
                    .child(heading(title.into()))
                    .children(description.map(|text| muted(text, cx))),
            )
            .children(action.map(|a| div().flex_shrink_0().child(a))),
    )
}

/// A short word whose meaning is in the tooltip.
pub fn hint(
    id: impl Into<SharedString>,
    word: &'static str,
    meaning: &'static str,
) -> impl IntoElement {
    div()
        .id(id.into())
        .flex_shrink_0()
        .child(Tag::secondary().outline().xsmall().child(word))
        .tooltip(move |window, cx| Tooltip::new(meaning).build(window, cx))
}

pub fn admin(id: impl Into<SharedString>) -> impl IntoElement {
    hint(
        id,
        "admin",
        "Only an administrator, or the user at the daemon's computer, may do this.",
    )
}
