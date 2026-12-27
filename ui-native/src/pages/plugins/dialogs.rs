// SPDX-License-Identifier: MIT
//! What is asked before a plugin of somebody else is installed, before one is removed, and
//! the form for a repository.

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, Role, SharedString, Task, TestSupportExt as _, Window, div, px,
};
use ogm_store_api::{Entry, Install, Origin, Preview};

use super::offers::size;
use super::parts::code;
use crate::plugin_store::why;
use crate::state::AppState;
use crate::ui::muted;

/// The same words wherever it is asked.
const WHAT_A_PLUGIN_CAN_DO: &str = "A plugin is a program. It runs inside the service and can do \
    everything that you can on that computer: read and change your files, start programs, use the \
    network. OpenGearManager only checks that the download is complete, not what is in it.";

const WHOM_TO_TRUST: &str = "Install it only if you trust the people behind this address.";

/// Installs a plugin of the lists, after a question if it is not OpenGearManager's.
pub fn install_entry(state: &AppState, entry: &Entry, window: &mut Window, cx: &mut App) {
    let plugins = state.plugins.clone();
    let id = entry.id.clone();
    let repository = entry.repository.clone().unwrap_or_default();
    let what = match entry.origin {
        Origin::Custom => Install::Repository {
            repository: repository.clone(),
            trust: Some(repository.clone()),
        },
        Origin::OpenGearManager => Install::Listed {
            id: id.clone(),
            trust: None,
        },
        Origin::Listed { .. } | Origin::File => Install::Listed {
            id: id.clone(),
            trust: Some(repository.clone()),
        },
    };
    if !entry.origin.needs_consent() {
        return plugins.update(cx, |plugins, cx| plugins.install(&id, what, cx));
    }
    let by = match &entry.origin {
        Origin::Listed { by } => format!(
            "This plugin is made by {by}, not by OpenGearManager. It is in OpenGearManager's \
             list, which does not mean that somebody checked it."
        ),
        _ => "This plugin is not made by OpenGearManager.".to_owned(),
    };
    let title: SharedString = format!("Install {} from {repository}?", entry.name).into();
    let text: SharedString = format!("{by} {WHAT_A_PLUGIN_CAN_DO} {WHOM_TO_TRUST}").into();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (plugins, id, what) = (plugins.clone(), id.clone(), what.clone());
        dialog
            .title(title.clone())
            .description(text.clone())
            .confirm()
            .ok_text("Trust it and install")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                plugins.update(cx, |plugins, cx| plugins.install(&id, what.clone(), cx));
                true
            })
    });
}

pub fn ask_remove(state: &AppState, entry: &Entry, window: &mut Window, cx: &mut App) {
    let plugins = state.plugins.clone();
    let id = entry.id.clone();
    let title: SharedString = format!("Remove {}?", entry.name).into();
    let text = "Its devices and actions are gone after the next restart of the service. Your \
                settings for them are kept, for when you install it again.";
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (plugins, id) = (plugins.clone(), id.clone());
        dialog
            .title(title.clone())
            .description(text)
            .confirm()
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                plugins.update(cx, |plugins, cx| plugins.remove(&id, cx));
                true
            })
    });
}

/// Asks for an address, shows what is there, and then adds or installs it.
pub fn add_repository(state: &AppState, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| AddRepository::new(state, window, cx));
    let address = form.read(cx).address.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Add a repository")
            .w(px(520.))
            // Enter looks it up; the form closes when it is done.
            .on_ok(|_, _, _| false)
            .child(form.clone())
    });
    address.update(cx, |address, cx| address.focus(window, cx));
}

struct AddRepository {
    state: AppState,
    address: Entity<InputState>,
    /// What is at the address, or why nothing is.
    found: Option<Result<Preview, SharedString>>,
    looking: Option<Task<()>>,
}

impl AddRepository {
    fn new(state: &AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://github.com/somebody/ogm-plugin-lamp")
        });
        cx.subscribe_in(&address, window, |this, _, event, _, cx| match event {
            InputEvent::PressEnter { .. } => this.look(cx),
            InputEvent::Change => {
                // What was found is not at this address.
                this.found = None;
                this.looking = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        cx.observe(&state.plugins, |_, _, cx| cx.notify()).detach();
        Self {
            state: state.clone(),
            address,
            found: None,
            looking: None,
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let address = self.address.read(cx).value().trim().to_owned();
        if address.is_empty() || self.looking.is_some() {
            return;
        }
        let call = self.state.client(cx).plugin_store().inspect(address);
        self.found = None;
        self.looking = Some(cx.spawn(async move |this, cx| {
            let found = call.await.map_err(|e| why(&e).into());
            let _ = this.update(cx, |this, cx| {
                this.looking = None;
                this.found = Some(found);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn preview(&self, p: &Preview, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut facts = vec![format!("Version {}", p.version)];
        if !p.license.is_empty() {
            facts.push(format!("{} license", p.license));
        }
        if p.size > 0 {
            facts.push(size(p.size));
        }
        let warning = p.origin.needs_consent().then(|| {
            let text = format!(
                "This is not made by OpenGearManager. {WHAT_A_PLUGIN_CAN_DO} {WHOM_TO_TRUST}"
            );
            div()
                .id("repository-warning")
                .test_support()
                .role(Role::Alert)
                .aria_label(text.clone())
                .child(Alert::warning("repository-warning-text", text))
        });
        let label = format!("{}, {}", p.name, facts.join(", "));
        v_flex()
            .id("repository-found")
            .test_support()
            .role(Role::Group)
            .aria_label(label)
            .gap_3()
            .child(
                v_flex()
                    .child(div().font_medium().child(p.name.clone()))
                    .child(muted(p.description.clone(), cx))
                    .child(muted(facts.join(" · "), cx).text_xs())
                    .child(code(p.repository.clone(), cx)),
            )
            .children(warning)
            .children(p.problem.as_ref().map(|problem| {
                let text = format!("It cannot be installed here: {problem}");
                Alert::error("repository-problem", text)
            }))
    }

    fn buttons(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let busy = self.state.plugins.read(cx).is_busy();
        let cancel = Button::new("cancel-repository")
            .outline()
            .label("Cancel")
            .on_click(|_, window, cx| window.close_dialog(cx));
        let row = h_flex().justify_end().gap_2().child(cancel);
        let Some(Ok(p)) = &self.found else {
            let empty = self.address.read(cx).value().trim().is_empty();
            return row.child(
                Button::new("look-up")
                    .primary()
                    .label("Look it up")
                    .disabled(empty)
                    .loading(self.looking.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.look(cx))),
            );
        };
        let (plugins, repository) = (self.state.plugins.clone(), p.repository.clone());
        let add = Button::new("only-add")
            .outline()
            .label("Only add it to the list")
            .disabled(busy)
            .on_click(move |_, window, cx| {
                let repository = repository.clone();
                plugins.update(cx, |plugins, cx| plugins.add_source(repository, cx));
                window.close_dialog(cx);
            });
        let (plugins, id, repository) = (
            self.state.plugins.clone(),
            p.id.clone(),
            p.repository.clone(),
        );
        let install = Button::new("trust-and-install").disabled(busy || p.problem.is_some());
        let install = if p.origin.needs_consent() {
            install.danger().label("Trust it and install")
        } else {
            install.primary().label("Install")
        };
        row.child(add).child(install.on_click(move |_, window, cx| {
            let what = Install::Repository {
                repository: repository.clone(),
                trust: Some(repository.clone()),
            };
            plugins.update(cx, |plugins, cx| plugins.install(&id, what, cx));
            window.close_dialog(cx);
        }))
    }
}

impl Render for AddRepository {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let about = "The address of a plugin's repository on GitHub, or of a folder on a web \
                     server that has the files of a release.";
        let found = match &self.found {
            None => None,
            Some(Ok(preview)) => Some(self.preview(preview, cx).into_any_element()),
            Some(Err(text)) => Some(
                div()
                    .id("repository-error")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(text.clone())
                    .child(Alert::error("repository-error-text", text.clone()))
                    .into_any_element(),
            ),
        };
        v_flex()
            .id("add-repository")
            .test_support()
            .gap_4()
            .child(muted(about, cx))
            .child(
                Input::new(&self.address)
                    .id("repository-address")
                    .aria_label("Address"),
            )
            .children(found)
            .child(self.buttons(cx))
    }
}
