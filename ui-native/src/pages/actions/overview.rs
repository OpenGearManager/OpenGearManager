// SPDX-License-Identifier: MIT
//! Below the board: all actions, the pages of the device, and the timing of presses.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Div, Entity, KeyDownEvent, Role, SharedString, Subscription, TestSupportExt as _,
    Window, div, px,
};
use ogm_plugin_api::DeviceId;

use super::ActionsPage;
use crate::actions::edit::{
    add_page, delete_page, move_page, page_links, pages_of, remove_unlinked, rename_page, unlinked,
};
use crate::actions::names::type_name;
use crate::pages::plugins::parts::{choice, rows, section};
use crate::ui::{count, cut, muted, pressable};
use crate::widgets::value::field_row;

/// Which actions are listed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Device,
    Unlinked,
}

/// A page whose name is being changed.
pub(super) struct Renaming {
    page: String,
    name: Entity<InputState>,
    _events: Subscription,
}

impl ActionsPage {
    pub(super) fn render_overview(&mut self, cx: &mut Context<Self>) -> Div {
        let store = self.state.actions.clone();
        let store = store.read(cx);
        let names = store.names(cx);
        let doc = store.draft();
        let unused: Vec<String> = unlinked(doc).iter().map(|i| i.id.clone()).collect();
        let mut listed = Vec::new();
        for instance in &doc.instances {
            let links: Vec<_> = doc.links_of(&instance.id).collect();
            let shown = match self.filter {
                Filter::All => true,
                Filter::Device => links
                    .iter()
                    .any(|l| Some(&l.device) == self.device.as_ref()),
                Filter::Unlinked => links.is_empty(),
            };
            if !shown {
                continue;
            }
            // One text per control, not per link.
            let mut places: Vec<String> = Vec::new();
            for link in &links {
                let mut place = format!(
                    "{} {}",
                    names.device(&link.device),
                    names.control(&link.device, &link.control)
                );
                if let Some(page) = &link.page {
                    place += &format!(" ({page})");
                }
                if !places.contains(&place) {
                    places.push(place);
                }
            }
            let ty = store.type_of(&instance.action);
            let problem = match ty {
                None => Some("Its plugin is not loaded".to_owned()),
                Some(_) => links.iter().find_map(|l| names.problem(l)),
            };
            listed.push((
                instance.id.clone(),
                names.instance(&instance.id),
                type_name(&instance.action, ty),
                places,
                problem,
                ty.cloned(),
            ));
        }
        let total = doc.instances.len();
        let theme = cx.theme();
        let (accent, warning) = (theme.accent, theme.warning);
        let quiet = theme.muted_foreground;
        let selected_color = theme.primary.opacity(0.15);
        let list: Vec<_> = listed
            .into_iter()
            .map(|(id, name, kind, places, problem, ty)| {
                let picture = match &ty {
                    Some(ty) => self.picture_of(ty, cx),
                    None => Icon::new(IconName::TriangleAlert)
                        .size_4()
                        .text_color(warning)
                        .into_any_element(),
                };
                let selected = self.selected.as_ref() == Some(&id);
                let place = if places.is_empty() {
                    "On no key: it does nothing yet".to_owned()
                } else {
                    places.join(", ")
                };
                let label = format!("{name}, {place}");
                let kind = (kind != name).then(|| muted(kind, cx).text_xs());
                let row = h_flex()
                    .id(SharedString::from(format!("instance-{id}")))
                    .test_support()
                    .aria_label(label)
                    .aria_selected(selected)
                    .gap_3()
                    .px_3()
                    .py_1p5()
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .when(selected, |this| this.bg(selected_color))
                    .hover(move |style| style.bg(accent))
                    .child(div().size_4().flex_shrink_0().child(picture))
                    .child(
                        v_flex()
                            .w(px(180.))
                            .min_w_0()
                            .child(cut(name).text_sm())
                            .children(kind),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(cut(place).text_sm().text_color(quiet))
                            .children(
                                problem.map(|p| div().text_xs().text_color(warning).child(p)),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_instance(&id, window, cx);
                    }))
                    .cursor_pointer();
                pressable(row, cx)
            })
            .collect();
        let this = cx.weak_entity();
        let filter = choice(
            "overview-filter",
            "Show",
            &self.filter,
            vec![
                (Filter::All, "All actions".into()),
                (Filter::Device, "On this device".into()),
                (Filter::Unlinked, "On no key".into()),
            ],
            false,
            move |filter, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.filter = filter;
                    cx.notify();
                });
            },
        );
        let empty = list.is_empty().then(|| {
            let text = match (total, self.filter) {
                (0, _) => "There are no actions yet. Drag one from the library onto a key.",
                (_, Filter::Device) => "There is no action on this device.",
                _ => "Every action is on a key.",
            };
            div()
                .id("overview-empty")
                .test_support()
                .child(muted(text, cx))
        });
        let unused_count = unused.len();
        section("All actions", "On all devices and pages.", None, cx)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(filter)
                    .when(unused_count > 0, |this| {
                        let text = match unused_count {
                            1 => "1 action is on no key and does nothing.".to_owned(),
                            n => format!("{n} actions are on no key and do nothing."),
                        };
                        this.child(muted(text, cx)).child(
                            Button::new("remove-unlinked")
                                .ghost()
                                .small()
                                .label("Remove…")
                                .accessibility_label("Remove the actions that are on no key")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ask_remove_unlinked(window, cx);
                                })),
                        )
                    }),
            )
            .children(empty)
            .when(!list.is_empty(), |this| this.child(rows(list, cx)))
    }

    fn ask_remove_unlinked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.state.actions.read(cx);
        let names = store.names(cx);
        let unused = unlinked(store.draft());
        let title = format!("Remove {}?", count(unused.len(), "unused action"));
        let list: Vec<String> = unused.iter().map(|i| names.instance(&i.id)).collect();
        let text = format!(
            "{}. They are on no key. Their settings are lost once you apply the changes.",
            list.join(", ")
        );
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let this = this.clone();
            dialog
                .title(title.clone())
                .description(text.clone())
                .confirm()
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.state.actions.update(cx, |store, cx| {
                            store.edit(cx, remove_unlinked);
                        });
                    });
                    true
                })
        });
    }

    // ---- pages

    pub(super) fn render_pages(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let device = self.device.clone()?;
        let store = self.state.actions.read(cx);
        let doc = store.draft();
        let pages = pages_of(doc, &device).to_vec();
        let shown = store.saved().current_page(&device).map(str::to_owned);
        let links: Vec<usize> = (pages.iter())
            .map(|page| page_links(doc, &device, page).count())
            .collect();
        let last = pages.len().saturating_sub(1);
        let names = pages.clone();
        let list: Vec<_> =
            pages
                .into_iter()
                .enumerate()
                .map(|(i, page)| {
                    let renaming = self.renaming.as_ref().filter(|r| r.page == page);
                    let title = match renaming {
                        Some(r) => div()
                            .w(px(220.))
                            .child(Input::new(&r.name).small().aria_label("New name"))
                            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                                if e.keystroke.key == "escape" {
                                    this.renaming = None;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            }))
                            .into_any_element(),
                        None => {
                            let mut about = count(links[i], "link");
                            if shown.as_ref() == Some(&page) {
                                about += ", shown now";
                            }
                            v_flex()
                                .child(div().text_sm().child(page.clone()))
                                .child(muted(about, cx).text_xs())
                                .into_any_element()
                        }
                    };
                    let button = |id: &'static str, icon: IconName, what: &str| {
                        Button::new((id, i))
                            .ghost()
                            .small()
                            .icon(icon)
                            .tooltip(what.to_owned())
                            .accessibility_label(format!("{what}: {page}"))
                    };
                    let (up, down) = (page.clone(), page.clone());
                    let (rename, delete) = (page.clone(), page.clone());
                    h_flex()
                        .id(("page", i))
                        .test_support()
                        .aria_label(page.clone())
                        .gap_1()
                        .px_3()
                        .py_1p5()
                        .child(div().flex_1().min_w_0().child(title))
                        .child(
                            button("page-up", IconName::ArrowUp, "Move up")
                                .disabled(i == 0)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.move_page(&up, -1, cx);
                                })),
                        )
                        .child(
                            button("page-down", IconName::ArrowDown, "Move down")
                                .disabled(i == last)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.move_page(&down, 1, cx);
                                })),
                        )
                        .child(button("page-rename", IconName::Pencil, "Rename").on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.start_renaming(&rename, window, cx);
                            }),
                        ))
                        .child(button("page-delete", IconName::Trash, "Delete").on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.ask_delete_page(&delete, window, cx);
                            }),
                        ))
                })
                .collect();
        let new_name = self.new_page.read(cx).value().trim().to_owned();
        let taken = names.contains(&new_name);
        let error = taken.then(|| {
            div()
                .id("page-error")
                .test_support()
                .role(Role::Alert)
                .aria_label("There is a page with this name already.")
                .text_sm()
                .text_color(cx.theme().danger)
                .child("There is a page with this name already.")
        });
        let text = "A key can do something else on every page. An action “Go to page” on a key \
                    changes the page; what is on every page is always there.";
        Some(
            section(format!("Pages of {}", self.device_name(cx)), text, None, cx)
                .when(!list.is_empty(), |this| this.child(rows(list, cx)))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .w(px(220.))
                                .child(Input::new(&self.new_page).small().aria_label("New page")),
                        )
                        .child(
                            Button::new("page-add")
                                .outline()
                                .small()
                                .icon(IconName::Plus)
                                .label("Add page")
                                .disabled(new_name.is_empty() || taken)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_page(window, cx);
                                })),
                        ),
                )
                .children(error),
        )
    }

    pub(super) fn add_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let name = self.new_page.read(cx).value().trim().to_owned();
        let added = self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| add_page(doc, &device, &name))
        });
        if added {
            self.new_page
                .update(cx, |input, cx| input.set_value("", window, cx));
            // To put something on it.
            self.pages.insert(device, Some(name));
        }
        cx.notify();
    }

    fn move_page(&mut self, page: &str, by: isize, cx: &mut Context<Self>) {
        let Some(device) = self.device.clone() else {
            return;
        };
        self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| move_page(doc, &device, page, by));
        });
    }

    fn start_renaming(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = page.to_owned();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let events = cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_renaming(cx);
            }
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        self.renaming = Some(Renaming {
            page: page.to_owned(),
            name,
            _events: events,
        });
        cx.notify();
    }

    fn finish_renaming(&mut self, cx: &mut Context<Self>) {
        let (Some(renaming), Some(device)) = (self.renaming.take(), self.device.clone()) else {
            return;
        };
        cx.notify();
        let to = renaming.name.read(cx).value().trim().to_owned();
        if to == renaming.page {
            return;
        }
        // A name that is taken or empty: the old one stays.
        let renamed = self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| rename_page(doc, &device, &renaming.page, &to))
        });
        if renamed && self.pages.get(&device) == Some(&Some(renaming.page)) {
            self.pages.insert(device, Some(to));
        }
    }

    fn ask_delete_page(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let doc = self.state.actions.read(cx).draft();
        let links = page_links(doc, &device, page).count();
        let delete =
            move |this: &mut Self, device: &DeviceId, page: &str, cx: &mut Context<Self>| {
                this.state.actions.update(cx, |store, cx| {
                    store.edit(cx, |doc| delete_page(doc, device, page));
                });
            };
        if links == 0 {
            return delete(self, &device, page, cx);
        }
        let title = format!("Delete the page “{page}”?");
        let text = format!(
            "{} on it are removed too. The actions themselves stay in the list of all actions.",
            count(links, "link")
        );
        let (this, page) = (cx.weak_entity(), page.to_owned());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, device, page) = (this.clone(), device.clone(), page.clone());
            dialog
                .title(title.clone())
                .description(text.clone())
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| delete(this, &device, &page, cx));
                    true
                })
        });
    }

    // ---- timing

    pub(super) fn render_timing(&self, cx: &mut Context<Self>) -> Div {
        section(
            "Timing of presses",
            "For all actions. A link can have times of its own.",
            None,
            cx,
        )
        .child(
            v_flex()
                .gap_2()
                .children(self.timing.iter().map(|editor| field_row(editor, cx))),
        )
    }
}
