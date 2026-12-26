// SPDX-License-Identifier: MIT
//! A field with its name: what a page shows per setting, and a struct per field.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, Pixels, SharedString, TestSupportExt as _, Window, div, px,
};

use super::{ValueEditor, display};
use crate::ui::muted;

/// The label, description and state of an editor, and the editor. Large kinds get the whole
/// width below their label; others stand beside it, or below when it is narrow.
pub fn field_row(editor: &Entity<ValueEditor>, cx: &App) -> Row {
    let this = editor.read(cx);
    let changed = this.is_changed().then(|| {
        let saved = this.saved.as_ref().map(|v| display(&this.field.kind, v));
        saved.unwrap_or_default().into()
    });
    Row {
        editor: editor.clone(),
        key: this.field.key.clone().into(),
        label: this.label(),
        description: (this.field.description.as_ref()).map(|d| d.as_str().to_owned().into()),
        wide: this.is_wide(),
        disabled: this.disabled,
        changed,
        label_width: px(180.),
        tags: Vec::new(),
    }
}

#[derive(IntoElement)]
pub struct Row {
    editor: Entity<ValueEditor>,
    key: SharedString,
    label: SharedString,
    description: Option<SharedString>,
    wide: bool,
    disabled: bool,
    /// The saved value as text, if the one shown differs.
    changed: Option<SharedString>,
    label_width: Pixels,
    tags: Vec<AnyElement>,
}

impl Row {
    /// Beside the label: "on device", "needs admin rights".
    pub fn tag(mut self, tag: impl IntoElement) -> Self {
        self.tags.push(tag.into_any_element());
        self
    }

    /// 180 px unless the labels of a page need more. The same for all, to line them up.
    pub fn label_width(mut self, width: Pixels) -> Self {
        self.label_width = width;
        self
    }
}

impl RenderOnce for Row {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let editor = self.editor.clone();
        let label = self.label.clone();
        let undo = self.changed.map(|saved| {
            let was: SharedString = if saved.is_empty() {
                "Undo the change".into()
            } else {
                format!("Undo the change; it was: {saved}").into()
            };
            h_flex()
                .flex_shrink_0()
                .child(muted("changed", cx).text_xs())
                .child(
                    Button::new("undo")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Undo2)
                        .tooltip(was)
                        .disabled(self.disabled)
                        .accessibility_label(SharedString::from(format!("{label}: undo")))
                        .on_click(move |_, window, cx| {
                            editor.update(cx, |e, cx| e.undo(window, cx));
                        }),
                )
        });
        let title = h_flex()
            .flex_wrap()
            .gap_x_2()
            .min_h_8()
            .child(
                div()
                    .text_sm()
                    .when(self.wide, |label| label.font_medium())
                    .child(self.label),
            )
            .children(self.tags)
            .children(undo);
        let description = self.description.map(|text| muted(text, cx).text_xs());
        let id = SharedString::from(format!("row-{}", self.key));
        let row = div().id(id).test_support().w_full().min_w_0();
        if self.wide {
            return row.child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(title)
                    .children(description)
                    .child(self.editor),
            );
        }
        row.child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap_x_4()
                .gap_y_1()
                .child(div().w(self.label_width).flex_shrink_0().child(title))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(200.))
                        .min_h_8()
                        .justify_center()
                        .gap_1()
                        .child(self.editor)
                        .children(description),
                ),
        )
    }
}
