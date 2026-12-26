// SPDX-License-Identifier: MIT
//! The editor of one action: its name, settings, and what it is linked to.

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Div, Entity, Role, SharedString, Subscription, TestSupportExt as _,
    WeakEntity, Window, div,
};
use ogm_plugin_api::schema::Field;
use ogm_protocol::actions::{
    ActionType, Instance, Link, PartKind, Port, PortRef, SlotGroup, SlotRef, split_action_id,
};
use serde_json::{Value, json};

use super::board::look;
use super::link_form::{LinkForm, LinkFormEvent};
use super::{ActionsPage, Placing, picker};
use crate::actions::edit::{
    add_link, add_slot, compatible_parts, instance_mut, remove_link, remove_slot, replace_link,
};
use crate::actions::names::{port_takes, slot_label, type_name};
use crate::pages::plugins::open_settings_page;
use crate::pages::plugins::parts::code;
use crate::state::AppState;
use crate::ui::{count, muted};
use crate::widgets::value::{Changed, EditorContext, ValueEditor};

/// The provider with the built-in actions.
const BUILT_IN: &str = "actions";

pub(super) struct InstancePanel {
    state: AppState,
    page: WeakEntity<ActionsPage>,
    pub id: String,
    name: Entity<InputState>,
    /// `None`: the type has no settings, or is not loaded.
    settings: Option<Entity<ValueEditor>>,
    /// The type the settings are made for: plugins may change it.
    made_for: Option<ActionType>,
    form: Option<(PortRef, Entity<LinkForm>, Subscription)>,
}

impl InstancePanel {
    pub fn new(
        id: String,
        page: WeakEntity<ActionsPage>,
        state: &AppState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = state.actions.read(cx);
        let instance = store.draft().instance(&id);
        let name = instance.and_then(|i| i.name.clone()).unwrap_or_default();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("A name of its own")
                .default_value(name)
        });
        cx.subscribe(&name, |this, name, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = name.read(cx).value().trim().to_owned();
                this.edit(cx, |i| i.name = (!text.is_empty()).then_some(text));
            }
        })
        .detach();
        cx.observe_in(&state.actions, window, |this, _, window, cx| {
            this.sync(window, cx);
        })
        .detach();
        let mut this = Self {
            state: state.clone(),
            page,
            id,
            name,
            settings: None,
            made_for: None,
            form: None,
        };
        this.sync(window, cx);
        this
    }

    fn edit(&self, cx: &mut Context<Self>, change: impl FnOnce(&mut Instance)) {
        self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| {
                if let Some(instance) = instance_mut(doc, &self.id) {
                    change(instance);
                }
            });
        });
    }

    /// Shows the draft as it is now, also when it was changed elsewhere (reverted, loaded).
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let store = self.state.actions.read(cx);
        let Some(instance) = store.draft().instance(&self.id).cloned() else {
            return;
        };
        let saved = store.saved().instance(&self.id).cloned();
        let ty = store.type_of(&instance.action).cloned();
        let name = instance.name.clone().unwrap_or_default();
        self.name.update(cx, |input, cx| {
            // What is typed has spaces at the end now and then.
            if input.value().trim() != name.trim() {
                input.set_value(name, window, cx);
            }
        });
        let value = Some(&instance.settings).filter(|v| !v.is_null());
        if self.made_for != ty {
            self.settings = ty.as_ref().and_then(|ty| {
                // Those have a page of their own.
                if ty.settings_component.is_some() {
                    return None;
                }
                let mut kind = ty.settings.clone()?;
                let built_in = split_action_id(&instance.action).is_some_and(|a| a.0 == BUILT_IN);
                if built_in {
                    picker::without_ids(&mut kind);
                }
                let context = EditorContext {
                    plug: built_in.then(|| picker::plug(&self.state, &instance.action)),
                    ..Default::default()
                };
                let field = Field::new("settings", "Settings", kind);
                let editor = cx.new(|cx| ValueEditor::new(field, value, &context, window, cx));
                cx.subscribe(&editor, |this, editor, _: &Changed, cx| {
                    let value = editor.read(cx).value().clone();
                    this.edit(cx, |i| i.settings = value);
                })
                .detach();
                Some(editor)
            });
            self.made_for = ty;
        }
        if let Some(editor) = &self.settings {
            editor.update(cx, |editor, cx| {
                editor.set_value(value, window, cx);
                // A new action has nothing to compare with.
                let saved = saved.map(|i| match i.settings {
                    Value::Null => Value::Object(Default::default()),
                    settings => settings,
                });
                if editor.saved() != saved.as_ref() {
                    editor.set_saved(saved.as_ref(), cx);
                }
            });
        }
    }

    /// Opens the form for a link of `port`; `link: None` for a new one.
    fn open_form(
        &mut self,
        at: PortRef,
        port: Port,
        link: Option<Link>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = link
            .clone()
            .unwrap_or_else(|| self.new_link(&at, &port, cx));
        let form = cx.new(|cx| LinkForm::new(&self.state, port, link, start, window, cx));
        let events = cx.subscribe(&form, |this, form, event: &LinkFormEvent, cx| {
            if let LinkFormEvent::Save(link) = event {
                let (new, old) = (link.clone(), form.read(cx).original.clone());
                this.state.actions.update(cx, |store, cx| {
                    store.edit(cx, |doc| match &old {
                        Some(old) => replace_link(doc, old, new),
                        None => add_link(doc, new),
                    });
                });
            }
            this.form = None;
            cx.notify();
        });
        self.form = Some((at, form, events));
        cx.notify();
    }

    /// On the control selected if the port fits there, on the page shown.
    fn new_link(&self, at: &PortRef, port: &Port, cx: &Context<Self>) -> Link {
        let page = self.page.upgrade();
        let shown = page.as_ref().map(|page| {
            let page = page.read(cx);
            let control = page.selected_control.as_deref();
            let control = control.and_then(|c| page.control(c));
            let control = control.filter(|c| !compatible_parts(port, c).is_empty());
            let control = control.map(|c| c.id.clone()).unwrap_or_default();
            (page.device.clone(), control, page.page())
        });
        let (device, control, page) = shown.unwrap_or_default();
        let device = device.unwrap_or_else(|| ogm_plugin_api::DeviceId::from_raw(""));
        let mut link = Link::new(&self.id, at.clone(), device, control, PartKind::Press);
        link.page = page;
        link
    }

    fn place(&self, slot: Option<SlotRef>, window: &mut Window, cx: &mut Context<Self>) {
        let placing = Placing::Existing {
            instance: self.id.clone(),
            slot,
        };
        let _ = self
            .page
            .update(cx, |page, cx| page.arm(placing, window, cx));
    }

    fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.state.actions.read(cx);
        let links = store.draft().links_of(&self.id).count();
        let title = format!("Delete {}?", store.names(cx).instance(&self.id));
        let text = match links {
            0 => "Its settings are lost once you apply the changes.".to_owned(),
            n => format!(
                "It is removed from {} too. That takes effect once you apply the changes.",
                count(n, "place")
            ),
        };
        let (page, id) = (self.page.clone(), self.id.clone());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (page, id) = (page.clone(), id.clone());
            dialog
                .title(title.clone())
                .description(text.clone())
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.delete_instance(&id, cx));
                    true
                })
        });
    }

    /// The action's settings page, which its plugin brings.
    fn open_settings(&mut self, component: &str, cx: &mut Context<Self>) {
        let store = self.state.actions.read(cx);
        let Some(instance) = store.draft().instance(&self.id) else {
            return;
        };
        // What the page changes comes back from the plugin (`actions_changed`).
        let params = json!({
            "instance": instance.id,
            "action": instance.action,
            "settings": instance.settings,
        });
        let title = format!("{} – settings", store.names(cx).instance(&self.id));
        let client = self.state.client(cx);
        open_settings_page(&client, component, params, self.id.clone(), title, cx);
    }

    fn render_settings(
        &self,
        instance: &Instance,
        ty: Option<&ActionType>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let title = || div().font_medium().child("Settings");
        let Some(ty) = ty else {
            let provider = split_action_id(&instance.action).map_or("", |(p, _)| p);
            let text = format!(
                "The plugin “{provider}” that has this action is not loaded. The action does \
                 nothing until it is; its settings and places are kept."
            );
            return Some(
                v_flex()
                    .gap_2()
                    .child(Alert::warning("type-missing", text).title("Plugin missing"))
                    .when(!instance.settings.is_null(), |this| {
                        this.child(code(instance.settings.to_string(), cx))
                    }),
            );
        };
        if let Some(page) = &ty.settings_component {
            let store = self.state.actions.read(cx);
            let applied = store.saved().links_of(&self.id).next().is_some();
            let hint = if applied {
                "This action has a settings page of its own. What you change there is used right \
                 away, without “Apply”."
            } else {
                "This action has a settings page of its own. What you set there is used once the \
                 action is on a key and applied."
            };
            let component = page.component.clone();
            return Some(
                v_flex()
                    .gap_2()
                    .child(title())
                    .child(muted(hint, cx))
                    .child(
                        h_flex().child(
                            Button::new("open-settings")
                                .outline()
                                .small()
                                .icon(IconName::ExternalLink)
                                .label("Open its settings")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_settings(&component, cx);
                                })),
                        ),
                    ),
            );
        }
        let editor = self.settings.clone()?;
        Some(v_flex().gap_2().child(title()).child(editor))
    }

    /// A port with its links, and the form if it is open there.
    fn render_port(&self, at: &PortRef, port: &Port, cx: &mut Context<Self>) -> AnyElement {
        let store = self.state.actions.read(cx);
        let names = store.names(cx);
        let mut rows = Vec::new();
        for (i, link) in store.draft().links_of(&self.id).enumerate() {
            if link.port != *at {
                continue;
            }
            let device = names.device(&link.device);
            let control = names.control(&link.device, &link.control);
            let mut detail = device;
            match &link.page {
                Some(page) => detail += &format!(", page {page}"),
                None if store.draft().pages.contains_key(&link.device) => detail += ", every page",
                None => {}
            }
            let ms = link.hold_ms.or(link.double_ms);
            let ms = ms.map(|ms| format!(" ({ms} ms)")).unwrap_or_default();
            let text = format!("{control}: {}{ms}", names.gesture(link));
            rows.push((i, link.clone(), text, detail, names.problem(link)));
        }
        let unlinked = rows.is_empty();
        let theme = cx.theme();
        let (danger, border) = (theme.danger, theme.border);
        let rows: Vec<_> = rows
            .into_iter()
            .map(|(i, link, text, detail, problem)| {
                let (change, remove) = (link.clone(), link);
                let (at, port) = (at.clone(), port.clone());
                h_flex()
                    .id(("link", i))
                    .test_support()
                    .aria_label(format!("{text}, {detail}"))
                    .gap_1()
                    .pl_2()
                    .border_1()
                    .border_color(border)
                    .rounded(cx.theme().radius)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .py_1()
                            .child(div().text_sm().child(text.clone()))
                            .child(muted(detail, cx).text_xs())
                            .children(problem.map(|p| div().text_xs().text_color(danger).child(p))),
                    )
                    .child(
                        Button::new(("link-change", i))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Pencil)
                            .tooltip("Change this link")
                            .accessibility_label(format!("Change link: {text}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let (at, port) = (at.clone(), port.clone());
                                this.open_form(at, port, Some(change.clone()), window, cx);
                            })),
                    )
                    .child(
                        Button::new(("link-remove", i))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Remove this link")
                            .accessibility_label(format!("Remove link: {text}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.form = None;
                                this.state.actions.update(cx, |store, cx| {
                                    store.edit(cx, |doc| remove_link(doc, &remove));
                                });
                            })),
                    )
            })
            .collect();
        let form = self.form.as_ref().filter(|(open, ..)| open == at);
        let form = form.map(|(_, form, _)| form.clone());
        let key = SharedString::from(format!("port-{at}"));
        let needed = unlinked && !port.optional;
        // "Screen", which takes a screen.
        let takes = Some(port_takes(port)).filter(|takes| *takes != port.label.to_string());
        let (add_at, add_port) = (at.clone(), port.clone());
        v_flex()
            .id(key)
            .test_support()
            .role(Role::Group)
            .aria_label(port.label.to_string())
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_sm().child(port.label.to_string()))
                    .child(
                        muted(takes.unwrap_or_default(), cx)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs(),
                    )
                    .when(needed, |this| {
                        let color = cx.theme().warning;
                        this.child(div().text_xs().text_color(color).child("not linked"))
                    })
                    .child(
                        Button::new(SharedString::from(format!("add-link-{at}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .label("Link")
                            .accessibility_label(format!("Add a link for {}", port.label))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let (at, port) = (add_at.clone(), add_port.clone());
                                this.open_form(at, port, None, window, cx);
                            })),
                    ),
            )
            .children(rows)
            .children(form)
            .into_any_element()
    }

    fn render_group(
        &self,
        instance: &Instance,
        ty: &ActionType,
        group: &SlotGroup,
        cx: &mut Context<Self>,
    ) -> Div {
        let n = instance.slot_count(ty, &group.id).unwrap_or_default();
        let slots: Vec<_> = (0..n)
            .map(|index| {
                let mut name = slot_label(group, index);
                if let Some(own) = look(instance, Some(&SlotRef::new(&group.id, index)), "label") {
                    name += &format!(": {own}");
                }
                let (removed, placed) = (group.id.clone(), SlotRef::new(&group.id, index));
                let ports: Vec<_> = (group.ports.iter())
                    .map(|port| {
                        let at = PortRef::slot(&group.id, index, &port.id);
                        self.render_port(&at, port, cx)
                    })
                    .collect();
                v_flex()
                    .gap_2()
                    .p_2()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_1()
                            .child(div().flex_1().text_sm().font_medium().child(name.clone()))
                            .child(
                                Button::new(("slot-place", index))
                                    .outline()
                                    .xsmall()
                                    .label("Place")
                                    .tooltip("Choose the key for it on the board")
                                    .accessibility_label(format!("Place {name}"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.place(Some(placed.clone()), window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("slot-remove", index))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .disabled(n <= group.min)
                                    .tooltip("Remove it and its links")
                                    .accessibility_label(format!("Remove {name}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_slot(&removed, index, cx);
                                    })),
                            ),
                    )
                    .children(ports)
            })
            .collect();
        let added = group.id.clone();
        let full = group.max.is_some_and(|max| n >= max);
        let one = slot_label(group, 0);
        let one = one.trim_end_matches(" 1").to_lowercase();
        v_flex()
            .gap_2()
            .child(div().font_medium().child(format!("Links: {}", group.label)))
            .children(slots)
            .child(
                h_flex().child(
                    Button::new(SharedString::from(format!("slot-add-{}", group.id)))
                        .outline()
                        .small()
                        .icon(IconName::Plus)
                        .label(format!("Add {one}"))
                        .disabled(full)
                        .on_click(cx.listener(move |this, _, _, cx| this.add_slot(&added, cx))),
                ),
            )
    }

    fn add_slot(&mut self, group: &str, cx: &mut Context<Self>) {
        let Some(ty) = self.made_for.clone() else {
            return;
        };
        self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| add_slot(doc, &self.id, &ty, group));
        });
    }

    fn remove_slot(&mut self, group: &str, index: u32, cx: &mut Context<Self>) {
        let Some(ty) = self.made_for.clone() else {
            return;
        };
        self.form = None;
        self.state.actions.update(cx, |store, cx| {
            store.edit(cx, |doc| remove_slot(doc, &self.id, &ty, group, index));
        });
    }
}

impl Render for InstancePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.state.actions.read(cx);
        let Some(instance) = store.draft().instance(&self.id).cloned() else {
            return div();
        };
        let ty = self.made_for.clone();
        let provider = split_action_id(&instance.action).map_or("", |(p, _)| p);
        let provider = (store.types().iter())
            .find(|p| p.provider == provider)
            .map_or_else(|| provider.to_owned(), |p| p.name.to_string());
        let kind = type_name(&instance.action, ty.as_ref());
        let description = ty.as_ref().and_then(|t| t.description.clone());
        let picture = ty.as_ref().and_then(|ty| {
            let page = self.page.upgrade()?;
            // The page is not being drawn: it has given this view its place already.
            Some(page.update(cx, |page, cx| page.picture_of(ty, cx)))
        });
        let settings = self.render_settings(&instance, ty.as_ref(), cx);
        let mut ports = Vec::new();
        let mut groups = Vec::new();
        if let Some(ty) = &ty {
            for port in &ty.ports {
                ports.push(self.render_port(&PortRef::new(&port.id), port, cx));
            }
            for group in &ty.slot_groups {
                groups.push(self.render_group(&instance, ty, group, cx));
            }
        }
        // Without its type nothing is known of its ports; the links can still go.
        let lost = ty.is_none().then(|| self.render_lost(cx));
        div().child(
            v_flex()
                .id("instance-panel")
                .test_support()
                .role(Role::Group)
                .aria_label(SharedString::from(format!("Action {kind}")))
                .gap_4()
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .children(picture)
                                .child(div().font_semibold().child(kind.clone()))
                                .child(muted(provider, cx).text_xs().min_w_0().truncate()),
                        )
                        .children(description.map(|d| muted(d.to_string(), cx)))
                        .child(Input::new(&self.name).small().aria_label("Name"))
                        .child(
                            h_flex()
                                .gap_2()
                                .when(ty.is_some(), |this| {
                                    this.child(
                                        Button::new("instance-place")
                                            .outline()
                                            .small()
                                            .icon(IconName::Pin)
                                            .label("Put on a key")
                                            .tooltip("Choose another key for it on the board")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.place(None, window, cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("instance-delete")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Trash)
                                        .label("Delete…")
                                        .text_color(cx.theme().danger)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.ask_delete(window, cx);
                                        })),
                                ),
                        ),
                )
                .children(settings)
                .when(!ports.is_empty(), |this| {
                    this.child(
                        v_flex()
                            .gap_3()
                            .child(
                                v_flex()
                                    .child(div().font_medium().child("Links"))
                                    .child(muted("What it does, and which keys do it.", cx)),
                            )
                            .children(ports),
                    )
                })
                .children(groups)
                .children(lost),
        )
    }
}

impl InstancePanel {
    fn render_lost(&self, cx: &mut Context<Self>) -> Div {
        let store = self.state.actions.read(cx);
        let names = store.names(cx);
        let links = store.draft().links_of(&self.id);
        let links: Vec<_> = links
            .map(|l| muted(format!("{} ({})", names.target(l), l.port), cx))
            .collect();
        v_flex()
            .gap_1()
            .when(!links.is_empty(), |this| {
                this.child(div().font_medium().child("Links"))
            })
            .children(links)
    }
}
