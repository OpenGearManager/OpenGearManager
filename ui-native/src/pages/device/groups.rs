// SPDX-License-Identifier: MIT
//! The settings of one group: its own in a frame, groups below it as cards.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, SharedString, canvas, div, px};
use ogm_plugin_api::Values;
use ogm_plugin_api::schema::{Group, Importance, Kind, Persist, Setting, Widget};

use super::parts::{admin, card, hint};
use super::{DevicePage, is_visible};
use crate::ui::{frame, muted};
use crate::widgets::value::field_row;

impl DevicePage {
    pub(super) fn group_tab(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let group =
            (self.device.as_ref()).and_then(|d| d.descriptor.groups.iter().find(|g| g.key == key));
        let Some(group) = group else {
            return div().into_any_element();
        };
        let now = self.values(cx);
        let settings = self.shown(group, key, &now, cx);
        let cards: Vec<_> = (group.groups.iter())
            .filter_map(|g| self.card(g, &format!("{key}.{}", g.key), &now, cx))
            .collect();
        let empty = settings.is_empty() && cards.is_empty();
        v_flex()
            .gap_4()
            .children((group.description.as_ref()).map(|text| muted(text.to_string(), cx)))
            .when(!settings.is_empty(), |this| {
                this.child(frame(cx).child(self.rows(settings, false, cx)))
            })
            .when(!cards.is_empty(), |this| this.child(grid(cards)))
            .when(empty, |this| this.child(self.nothing(group, cx)))
            .into_any_element()
    }

    /// The settings of the group to show now, with their paths.
    fn shown<'a>(
        &self,
        group: &'a Group,
        path: &str,
        now: &Values,
        cx: &Context<Self>,
    ) -> Vec<(String, &'a Setting)> {
        let drafts = self.state.drafts.read(cx);
        let settings = group.settings.iter();
        settings
            .map(|s| (format!("{path}.{}", s.key), s))
            .filter(|(path, s)| {
                // What the user changed stays, or it could not be found again.
                let wanted = self.advanced
                    || s.hints.importance != Importance::Advanced
                    || drafts.contains(&self.id, path);
                wanted && s.hints.widget != Some(Widget::Hidden) && is_visible(s, now)
            })
            .collect()
    }

    fn rows(&self, settings: Vec<(String, &Setting)>, beside: bool, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let mut rows = v_flex().px_4();
        // Room for "admin" beside most names.
        let admin_here = settings.iter().any(|(_, s)| s.requires_privilege);
        // Cards side by side have less for the values.
        let label_width = px(match (admin_here, beside) {
            (true, _) => 220.,
            (false, false) => 180.,
            (false, true) => 160.,
        });
        for (i, (path, setting)) in settings.into_iter().enumerate() {
            let editor = (self.device.as_ref()).and_then(|d| d.editors.get(&path));
            let Some(editor) = editor else { continue };
            let mut row = field_row(editor, cx).label_width(label_width);
            if setting.requires_privilege {
                row = row.tag(admin(format!("admin-{path}")));
            }
            if setting.persist == Persist::Device {
                row = row.tag(hint(
                    format!("on-device-{path}"),
                    "on device",
                    "Stored on the device itself",
                ));
            }
            let reveal = (self.reveal.as_ref() == Some(&path)).then(|| {
                let page = cx.weak_entity();
                canvas(
                    move |bounds, window, cx| {
                        window.defer(cx, move |_, cx| {
                            _ = page.update(cx, |page, cx| page.scroll_to(bounds, cx));
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            });
            rows = rows.child(
                div()
                    .relative()
                    .py_3()
                    .when(i > 0, |this| this.border_t_1().border_color(border))
                    .children(reveal)
                    .child(row),
            );
        }
        rows
    }

    /// `None`: nothing in it is shown now. The first value: it needs the whole width.
    fn card(
        &self,
        group: &Group,
        path: &str,
        now: &Values,
        cx: &mut Context<Self>,
    ) -> Option<(bool, AnyElement)> {
        let settings = self.shown(group, path, now, cx);
        let below: Vec<_> = (group.groups.iter())
            .filter_map(|g| self.card(g, &format!("{path}.{}", g.key), now, cx))
            .collect();
        if settings.is_empty() && below.is_empty() {
            return None;
        }
        let wide = !below.is_empty() || settings.iter().any(|(_, s)| is_wide(&s.kind));
        let description = group.description.as_ref().map(|d| d.to_string().into());
        let title: SharedString = group.label.to_string().into();
        let card = card(title, description, None, cx)
            .when(!settings.is_empty(), |this| {
                this.child(self.rows(settings, !wide, cx))
            })
            .when(!below.is_empty(), |this| {
                this.child(div().p_4().child(grid(below)))
            });
        Some((wide, card.into_any_element()))
    }

    fn nothing(&self, group: &Group, cx: &mut Context<Self>) -> Div {
        fn has_advanced(group: &Group) -> bool {
            let mut settings = group.settings.iter();
            settings.any(|s| s.hints.importance == Importance::Advanced)
                || group.groups.iter().any(has_advanced)
        }
        if self.advanced || !has_advanced(group) {
            return muted("There is nothing to set here now.", cx);
        }
        v_flex()
            .gap_2()
            .items_start()
            .child(muted("These settings are rarely needed.", cx))
            .child(
                Button::new("show-advanced")
                    .small()
                    .outline()
                    .label("Show advanced settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.advanced = true;
                        cx.notify();
                    })),
            )
    }
}

fn is_wide(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Layout { .. } | Kind::Curve { .. } | Kind::Struct { .. } | Kind::List { .. }
    )
}

/// Two cards side by side if there is room, and one that is wide alone.
fn grid(cards: Vec<(bool, AnyElement)>) -> Div {
    let cards = cards.into_iter().map(|(wide, card)| {
        div()
            .min_w_0()
            .flex_grow(1.)
            .map(|this| {
                if wide {
                    this.w_full()
                } else {
                    this.flex_basis(px(400.))
                }
            })
            .child(card)
    });
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_4()
        .children(cards)
}
