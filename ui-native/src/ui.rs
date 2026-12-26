// SPDX-License-Identifier: MIT
//! Small parts every page uses, so that pages look alike.

use std::rc::Rc;

use gpui_kit::base::A11yDisabledExt;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Div, Hsla, Pixels, Role, ScrollHandle, SharedString, StyleRefinement,
    TestSupportExt as _, Window, canvas, div, px,
};
use ogm_protocol::rpc::RpcError;

pub use crate::notice::{Notice, notify};
use crate::pages::device::plain;

/// The frame of a page: scrolls, centers a column of limited width, and starts with the
/// title and buttons for the whole page.
///
/// ```ignore
/// Page::new("plugins-page", "Plugins").action(Button::new("reload")).child(table)
/// ```
#[derive(IntoElement)]
pub struct Page {
    id: &'static str,
    title: SharedString,
    description: Option<SharedString>,
    max_width: Pixels,
    actions: Vec<AnyElement>,
    children: Vec<AnyElement>,
}

impl Page {
    pub fn new(id: &'static str, title: impl Into<SharedString>) -> Self {
        Self {
            id,
            title: title.into(),
            description: None,
            max_width: px(900.),
            actions: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn description(mut self, text: impl Into<SharedString>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// 900 px unless a page needs more, as the mixer does.
    pub fn max_width(mut self, width: Pixels) -> Self {
        self.max_width = width;
        self
    }

    /// Beside the title.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl ParentElement for Page {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let heading = v_flex()
            .min_w_0()
            .child(div().text_2xl().font_semibold().child(cut(self.title)))
            .children(self.description.map(|text| muted(text, cx)));
        let content = v_flex()
            .w_full()
            .max_w(self.max_width)
            .mx_auto()
            .gap_4()
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_x_4()
                    .gap_y_2()
                    .child(heading)
                    .child(h_flex().flex_shrink_0().gap_2().children(self.actions)),
            )
            .children(self.children);
        let handle = window.use_keyed_state(self.id, cx, |_, _| ScrollHandle::default());
        let handle = handle.read(cx).clone();
        scroll_area(self.id, &handle, div().p_6().child(content))
    }
}

/// Takes the height that is left and scrolls `content` in it, with a scrollbar. Follows the
/// keyboard: what gets the focus with Tab comes into view.
pub fn scroll_area(id: &'static str, handle: &ScrollHandle, content: impl IntoElement) -> Div {
    // The scrollbar must not scroll, so the area is inside.
    div()
        .relative()
        .flex_1()
        .w_full()
        .min_h_0()
        .child(
            div()
                .id(id)
                .test_support()
                .size_full()
                .overflow_y_scroll()
                .track_scroll(handle)
                .child(content),
        )
        .vertical_scrollbar(handle)
}

/// Text beside the point: descriptions, hints, empty states.
pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// The title of a part of a page. The page's own title is [`Page`]'s.
pub fn heading(text: impl IntoElement) -> Div {
    div().font_semibold().child(text)
}

/// The frame around a card, a list or a table.
pub fn frame(cx: &App) -> Div {
    v_flex()
        .min_w_0()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius_lg)
}

/// The place of something that is being read.
pub fn loading(id: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label("Loading")
        .w_full()
        .child(Skeleton::new().h(px(120.)).w_full())
}

/// "1 change", "2 changes".
pub fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// Below a page while the user has changes that are not applied. `notes` say what else is
/// to know about them.
pub fn apply_bar(
    text: SharedString,
    notes: Vec<AnyElement>,
    discard: Button,
    apply: Button,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    h_flex()
        .id("apply-bar")
        .test_support()
        .role(Role::Group)
        .aria_label(text.clone())
        .flex_shrink_0()
        .flex_wrap()
        .justify_between()
        .gap_x_4()
        .gap_y_2()
        .px_6()
        .py_3()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.5))
        .child(
            h_flex()
                .flex_wrap()
                .min_w_0()
                .gap_x_4()
                .gap_y_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(dot(theme.warning))
                        .child(div().text_sm().font_medium().child(text)),
                )
                .children(notes),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_2()
                .child(discard.outline().label("Discard…"))
                .child(apply.primary().label("Apply")),
        )
}

/// Asks before changes that were not applied are lost.
pub fn ask_discard(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    discard: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, text) = (title.into(), text.into());
    let discard = Rc::new(discard);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let discard = discard.clone();
        dialog
            .title(title.clone())
            .description(text.clone())
            .confirm()
            .ok_text("Discard")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("Keep editing")
            .on_ok(move |_, window, cx| {
                discard(window, cx);
                true
            })
    });
}

/// One line that ends in "…" where there is no room for all of it; a tooltip has the rest
/// then. Not inside a button: that has a tooltip of its own.
pub fn cut(text: impl Into<SharedString>) -> Cut {
    Cut {
        text: text.into(),
        style: StyleRefinement::default(),
    }
}

#[derive(IntoElement)]
pub struct Cut {
    text: SharedString,
    style: StyleRefinement,
}

impl Styled for Cut {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Cut {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let text = self.text;
        let id = SharedString::from(format!("cut-{text}"));
        // Known once it was drawn.
        let is_cut = window.use_keyed_state(id.clone(), cx, |_, _| false);
        let full = is_cut.read(cx).then(|| text.clone());
        let measured = text.clone();
        let measure = canvas(
            move |bounds, window, cx| {
                let style = window.text_style();
                let size = style.font_size.to_pixels(window.rem_size());
                let runs = [style.to_run(measured.len())];
                let line = (window.text_system()).shape_line(measured, size, &runs, None);
                // Not for the rounding of a text that just fits.
                let now = line.width() > bounds.size.width + px(1.);
                if now != *is_cut.read(cx) {
                    is_cut.update(cx, |is_cut, cx| {
                        *is_cut = now;
                        cx.notify();
                    });
                }
            },
            |_, (), _, _| {},
        );
        div()
            .id(id)
            .relative()
            .min_w_0()
            .truncate()
            .refine_style(&self.style)
            .child(text)
            .child(measure.absolute().size_full().top_0().left_0())
            .when_some(full, |this, full| {
                this.tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
            })
    }
}

/// A small filled circle for a state. Always beside a text that says the same.
pub fn dot(color: Hsla) -> Div {
    div().size_2().flex_shrink_0().rounded_full().bg(color)
}

/// Makes an element with a click handler a button for the keyboard and for screen readers
/// too: Tab reaches it, Enter and Space press it, its border shows the focus and the page
/// scrolls to it. Call it last. It needs a border, which may be transparent.
pub fn pressable<E>(element: E, cx: &App) -> impl IntoElement + use<E>
where
    E: StatefulInteractiveElement + A11yDisabledExt + 'static,
{
    let ring = cx.theme().ring;
    element
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(move |style| style.border_color(ring))
        // Scrolling to what gets the focus is this wrapper's work, not GPUI's.
        .a11y_disabled(false)
}

/// Says what went wrong with a call. For errors that belong to a field, show them there
/// instead ([`crate::backend::errors_by_path`]).
pub fn notify_error(e: &RpcError, cx: &mut App) {
    notify(Notice::error(plain(e)), cx);
}
