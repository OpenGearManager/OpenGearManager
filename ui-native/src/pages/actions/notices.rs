// SPDX-License-Identifier: MIT
//! Below everything, always in view: changes that are not applied, and what is wrong with them.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Role, SharedString, TestSupportExt as _, Window, div, px};

use super::ActionsPage;
use crate::ui::{apply_bar, ask_discard, muted};

impl ActionsPage {
    /// `None`: there is nothing to say.
    pub(super) fn render_notices(&self, cx: &mut Context<Self>) -> Option<Div> {
        let store = self.state.actions.read(cx);
        if !store.is_dirty() {
            return None;
        }
        let theme = cx.theme();
        let (danger, warning) = (theme.danger, theme.warning);
        let applying = store.is_applying();
        let elsewhere = store.changed_elsewhere().then(|| {
            let text = "The actions were changed elsewhere too. “Apply” replaces those changes \
                        with yours.";
            h_flex()
                .id("changed-elsewhere")
                .test_support()
                .role(Role::Alert)
                .aria_label(text)
                .gap_2()
                .flex_wrap()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(260.))
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .text_color(warning)
                                .child("Changed elsewhere"),
                        )
                        .child(muted(text, cx)),
                )
                .child(
                    Button::new("load-theirs")
                        .outline()
                        .small()
                        .label("Discard mine…")
                        .on_click(cx.listener(|this, _, window, cx| this.ask_discard(window, cx))),
                )
                .child(
                    Button::new("keep-mine")
                        .ghost()
                        .small()
                        .label("Keep mine")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state
                                .actions
                                .update(cx, |store, cx| store.keep_draft(cx));
                        })),
                )
        });
        let errors = store.errors();
        let errors = (!errors.is_empty()).then(|| {
            let items: Vec<_> = errors
                .iter()
                .enumerate()
                .map(|(i, error)| {
                    let show = error.instance.clone();
                    let text = if error.subject.is_empty() {
                        error.reason.clone()
                    } else {
                        format!("{}: {}", error.subject, error.reason)
                    };
                    h_flex()
                        .id(("apply-error", i))
                        .test_support()
                        .aria_label(text)
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .when(!error.subject.is_empty(), |this| {
                                    this.child(muted(error.subject.clone(), cx).text_xs())
                                })
                                .child(div().text_sm().child(error.reason.clone())),
                        )
                        .children(show.map(|id| {
                            Button::new(("show-error", i))
                                .outline()
                                .xsmall()
                                .label("Show")
                                .accessibility_label(SharedString::from(format!(
                                    "Show {}",
                                    error.subject
                                )))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_instance(&id, window, cx);
                                }))
                        }))
                })
                .collect();
            v_flex()
                .id("apply-errors")
                .test_support()
                .role(Role::Alert)
                .aria_label("Not applied")
                .max_h(px(180.))
                .overflow_y_scroll()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(danger)
                        .child("Not applied. Correct this first:"),
                )
                .children(items)
        });
        let discard = Button::new("discard")
            .disabled(applying)
            .on_click(cx.listener(|this, _, window, cx| this.ask_discard(window, cx)));
        let apply = Button::new("apply")
            .loading(applying)
            .disabled(applying)
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.actions.update(cx, |store, cx| store.apply(cx));
            }));
        let text = "Unapplied changes".into();
        let bar = apply_bar(text, Vec::new(), discard, apply, cx);
        let above = (elsewhere.is_some() || errors.is_some()).then(|| {
            v_flex()
                .gap_2()
                .px_6()
                .py_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .children(elsewhere)
                .children(errors)
        });
        Some(v_flex().flex_none().children(above).child(bar))
    }

    fn ask_discard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let actions = self.state.actions.clone();
        ask_discard(
            "Discard your changes?",
            "The actions are again as they were applied last. What you added, removed or \
             linked since is lost.",
            move |_, cx| actions.update(cx, |store, cx| store.revert(cx)),
            window,
            cx,
        );
    }
}
