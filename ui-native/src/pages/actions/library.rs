// SPDX-License-Identifier: MIT
//! The kinds of actions there are, to drag onto a key or to choose.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Role, SharedString, TestSupportExt as _, Window, div, img, px,
};
use ogm_protocol::actions::{ActionType, action_id};

use super::board::icon_of;
use super::{ActionsPage, Placing};
use crate::ui::{muted, pressable};
use crate::widgets::keys::DragLabel;

/// Every word is in the name, the description or the provider.
fn matches(ty: &ActionType, provider: &str, query: &str) -> bool {
    let description = ty.description.as_ref().map_or("", |d| d.as_str());
    let text = format!("{} {description} {provider}", ty.name).to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

impl ActionsPage {
    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }

    /// Enter in the search takes the first that is found.
    pub(super) fn choose_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if query.is_empty() {
            return;
        }
        let types = self.state.actions.read(cx).types().clone();
        let mut all = types
            .iter()
            .flat_map(|p| p.types.iter().map(move |ty| (p, ty)));
        if let Some((p, ty)) = all.find(|(p, ty)| matches(ty, &p.name.to_string(), &query)) {
            self.choose(action_id(&p.provider, &ty.id), window, cx);
        }
    }

    pub(super) fn picture_of(&mut self, ty: &ActionType, cx: &App) -> AnyElement {
        let icon = match icon_of(ty) {
            Ok(icon) => icon,
            Err(url) => match self.picture(&url) {
                Some(image) => return img(image).size_4().flex_shrink_0().into_any_element(),
                None => IconName::Puzzle,
            },
        };
        Icon::new(icon)
            .size_4()
            .flex_shrink_0()
            .text_color(cx.theme().muted_foreground)
            .into_any_element()
    }

    pub(super) fn render_library(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let query = self.query(cx);
        let types = self.state.actions.read(cx).types().clone();
        let mut groups = Vec::new();
        for provider in types.iter() {
            let name = provider.name.to_string();
            let items: Vec<_> = (provider.types.iter())
                .filter(|ty| matches(ty, &name, &query))
                .map(|ty| {
                    self.library_item(action_id(&provider.provider, &ty.id), ty, cx)
                        .into_any_element()
                })
                .collect();
            if !items.is_empty() {
                let list = v_flex()
                    .gap_1()
                    .child(muted(name, cx).text_xs())
                    .child(h_flex().flex_wrap().gap_1().children(items));
                groups.push(list);
            }
        }
        let empty = groups.is_empty().then(|| {
            let text = if query.is_empty() {
                "No plugin with actions is loaded."
            } else {
                "No action has this in its name."
            };
            div()
                .id("library-empty")
                .test_support()
                .child(muted(text, cx))
        });
        let hint = match self.empty_target(cx) {
            Some(name) => format!("Choose an action to put it on {name}, or drag it to a key."),
            None => "Drag an action onto a key, or choose it and then the key.".into(),
        };
        v_flex()
            .id("library")
            .test_support()
            .role(Role::Group)
            .aria_label("Action library")
            .gap_3()
            .child(muted(hint, cx))
            .child(
                Input::new(&self.search)
                    .small()
                    .prefix(Icon::new(IconName::Search).size_4())
                    .cleanable(true)
                    .aria_label("Search actions"),
            )
            .children(groups)
            .children(empty)
    }

    fn library_item(
        &mut self,
        action: String,
        ty: &ActionType,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let armed = matches!(&self.placing, Some(Placing::New { action: a }) if *a == action);
        let name: SharedString = ty.name.to_string().into();
        let icon = icon_of(ty).unwrap_or(IconName::Puzzle);
        let picture = self.picture_of(ty, cx);
        let theme = cx.theme();
        let accent = theme.accent;
        // The name may not fit.
        let tooltip = match &ty.description {
            Some(about) => format!("{name}\n{about}"),
            None => name.to_string(),
        };
        let placing = Placing::New {
            action: action.clone(),
        };
        let dragged = name.clone();
        let item = h_flex()
            .id(SharedString::from(format!("action-{action}")))
            .test_support()
            .aria_label(name.clone())
            .aria_selected(armed)
            .flex_1()
            .min_w(px(146.))
            .max_w(px(220.))
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(if armed { theme.primary } else { theme.border })
            .when(armed, |this| this.bg(theme.primary.opacity(0.15)))
            .hover(move |style| style.bg(accent))
            .child(picture)
            .child(div().min_w_0().text_sm().truncate().child(name))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.choose(action.clone(), window, cx);
            }))
            .on_drag(placing, move |_, offset, _, cx| {
                let label = DragLabel::new(dragged.clone()).icon(icon).at(offset);
                cx.new(|_| label)
            })
            .cursor_grab();
        pressable(item, cx)
    }
}
