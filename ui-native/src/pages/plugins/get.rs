// SPDX-License-Identifier: MIT
//! The sections "Installed" and "Get plugins".

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, Role, SharedString, TestSupportExt as _, div};
use ogm_plugin_api::PluginTransport;
use ogm_protocol::api::PluginInfo;
use ogm_store_api::{Entry, Installed, Keeper, Origin, Pending, Source, State, Todo};

use super::dialogs::{add_repository, ask_remove, install_entry};
use super::offers::progress;
use super::parts::{code, code_line, rows, section};
use super::{kind_label, systems};
use crate::plugin_store::Work;
use crate::state::AppState;
use crate::ui::{cut, muted};

/// A loaded plugin and what the service knows about where it is from; one of them may be
/// missing (just installed; an old daemon).
pub fn installed_row(
    state: &AppState,
    plugin: Option<&PluginInfo>,
    entry: Option<&Entry>,
    cx: &App,
) -> Option<AnyElement> {
    let manifest = plugin.map(|p| &p.manifest);
    let installed = entry.and_then(|e| e.installed.as_ref());
    let id = manifest.map_or_else(|| entry.map(|e| e.id.clone()), |m| Some(m.id.clone()))?;
    let name = manifest.map_or_else(|| entry.map(|e| e.name.clone()), |m| Some(m.name.clone()))?;
    let version = (installed.map(|i| &i.version)).or(manifest.map(|m| &m.version))?;
    let description = manifest.map(|m| m.description.clone());
    let description = description.or_else(|| Some(entry?.description.clone()));

    let mut facts = vec![format!("Version {version}")];
    if let Some(m) = manifest {
        facts.push(format!("{} license", m.license));
        facts.push(systems(&m.platforms));
    }
    let source = plugin.and_then(|p| p.source.as_ref());
    facts.extend(match (entry, installed) {
        (Some(entry), Some(installed)) => Some(match installed.keeper {
            Keeper::Ogm => from(&entry.origin),
            Keeper::System => "Came with OpenGearManager".into(),
            Keeper::Hand => "Put there by hand".into(),
        }),
        _ => source.map(|s| match s.transport {
            PluginTransport::Builtin => "Built into the daemon".to_owned(),
            PluginTransport::Library => "Library".into(),
        }),
    });
    let mut notes = Vec::new();
    if let (Some(entry), Some(i)) = (entry, installed) {
        notes = remarks(entry, i);
    }
    let label = [name.clone()].into_iter().chain(facts.clone());
    let label = label.chain(notes.iter().map(|(text, _)| text.clone()));
    let label = label.collect::<Vec<_>>().join(", ");

    let path = installed.and_then(|i| i.path.clone());
    let path = path.or_else(|| Some(source?.path.as_ref()?.display().to_string()));
    let kinds = manifest.map(|m| m.kinds.clone()).unwrap_or_default();
    let warning = cx.theme().warning;
    let row = v_flex()
        .id(SharedString::from(format!("plugin-{id}")))
        .test_support()
        .role(Role::ListItem)
        .aria_label(label)
        .gap_1()
        .px_4()
        .py_3()
        .child(
            h_flex()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(cut(name).font_medium())
                        .child(code(id, cx)),
                )
                .child(
                    h_flex().flex_shrink_0().gap_1().children(
                        kinds
                            .iter()
                            .map(|k| Tag::secondary().outline().small().child(kind_label(k))),
                    ),
                ),
        )
        .children(description.map(|text| muted(text, cx)))
        .child(muted(facts.join(" · "), cx).text_xs())
        .children(path.map(|path| code_line(path, cx)))
        .children(notes.into_iter().map(|(text, bad)| {
            div()
                .text_sm()
                .when(bad, |this| this.text_color(warning))
                .child(text)
        }));
    let todo = installed.map(|i| i.todo.clone()).unwrap_or_default();
    let row = row.children((todo.iter().enumerate()).map(|(n, t)| to_do(n, t, cx)));
    let buttons = entry.map(|entry| changes(state, entry, cx));
    let buttons = buttons.filter(|buttons| !buttons.is_empty());
    let row = row.children(buttons.map(|b| h_flex().flex_wrap().pt_1().gap_2().children(b)));
    Some(row.into_any_element())
}

fn from(origin: &Origin) -> String {
    match origin {
        Origin::OpenGearManager => "From OpenGearManager".into(),
        Origin::Listed { by } => format!("From {by}"),
        Origin::Custom => "From a repository you added".into(),
        Origin::File => "From a file".into(),
    }
}

/// What is to know about it, and whether something is wrong.
fn remarks(entry: &Entry, i: &Installed) -> Vec<(String, bool)> {
    let mut notes = Vec::new();
    match i.pending {
        Some(Pending::Start) => notes.push(("Runs after a restart of the service".into(), false)),
        Some(Pending::Change) => notes.push((
            "Another version runs until the service restarts".into(),
            false,
        )),
        Some(Pending::Stop) => {
            notes.push(("Removed; it runs until the service restarts".into(), false))
        }
        None => {}
    }
    if let (true, Some(latest)) = (entry.update, &entry.latest) {
        notes.push((format!("Version {latest} is available"), false));
    }
    if entry.disabled {
        notes.push(("Turned off in ogm.toml".into(), false));
    }
    if let Some(version) = &i.hides {
        notes.push((
            format!("Used instead of version {version}, which came with OpenGearManager"),
            false,
        ));
    }
    if let Some(problem) = &i.problem {
        notes.push((super::sentence(problem), true));
    }
    notes
}

/// The buttons for a plugin that OGM installed itself.
fn changes(state: &AppState, entry: &Entry, cx: &App) -> Vec<Button> {
    let Some(i) = &entry.installed else {
        return Vec::new();
    };
    let store = state.plugins.read(cx);
    let blocked = store.state().is_none_or(|s| s.blocked.is_some());
    if i.keeper != Keeper::Ogm || i.pending == Some(Pending::Stop) || blocked {
        return Vec::new();
    }
    let (id, busy) = (entry.id.clone(), store.is_busy());
    let button = |what: &str, text: String| {
        Button::new(SharedString::from(format!("{what}-{id}")))
            .outline()
            .small()
            .accessibility_label(format!("{}: {text}", entry.name))
            .label(text)
            .disabled(busy)
    };
    let mut buttons = Vec::new();
    if let (true, Some(latest)) = (entry.update, &entry.latest) {
        let (plugins, id) = (state.plugins.clone(), id.clone());
        buttons.push(
            button("update", format!("Update to {latest}"))
                .primary()
                .loading(store.is_changing(&id))
                .on_click(move |_, _, cx| {
                    plugins.update(cx, |plugins, cx| plugins.update(&id, cx));
                }),
        );
    }
    if let Some(previous) = &i.previous {
        let (plugins, id) = (state.plugins.clone(), id.clone());
        buttons.push(
            button("rollback", format!("Back to {previous}"))
                .tooltip("The version you had before")
                .on_click(move |_, _, cx| {
                    plugins.update(cx, |plugins, cx| plugins.rollback(&id, cx));
                }),
        );
    }
    let (state, entry) = (state.clone(), entry.clone());
    let remove = button("remove", "Remove…".into());
    buttons.push(remove.on_click(move |_, window, cx| ask_remove(&state, &entry, window, cx)));
    buttons
}

/// What is left for an administrator.
fn to_do(n: usize, todo: &Todo, cx: &App) -> impl IntoElement + use<> {
    let commands = todo.commands.join("\n");
    let theme = cx.theme();
    v_flex()
        .id(("todo", n))
        .test_support()
        .role(Role::Group)
        .aria_label(todo.text.clone())
        .mt_1()
        .gap_2()
        .pl_3()
        .border_l_2()
        .border_color(theme.warning)
        .child(div().text_sm().child(todo.text.clone()))
        .when(!commands.is_empty(), |this| {
            this.child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .p_2()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .children((todo.commands.iter()).map(|line| code(line.clone(), cx))),
                    )
                    .child(
                        Clipboard::new(("copy-todo", n))
                            .value(commands)
                            .accessibility_label("Copy the commands")
                            .tooltip("Copy"),
                    ),
            )
        })
}

/// "Get plugins": what can be installed, where from, and how new versions are looked for.
pub fn get_plugins(state: &AppState, now: &State, cx: &App) -> Div {
    let store = state.plugins.read(cx);
    let blocked = now.blocked.is_some();
    let add = {
        let state = state.clone();
        Button::new("add-repository")
            .outline()
            .small()
            .label("Add a repository…")
            .disabled(blocked)
            .on_click(move |_, window, cx| add_repository(&state, window, cx))
    };
    let available = now.plugins.iter().filter(|e| e.installed.is_none());
    let available: Vec<_> = available
        .map(|e| available_row(state, e, blocked, cx))
        .collect();
    let list = if available.is_empty() {
        muted("You have all plugins that there are.", cx)
    } else {
        rows(available, cx)
    };
    let job = store.state().and_then(|s| s.job.as_ref()).map(|job| {
        let text = progress(job);
        div()
            .id("plugin-progress")
            .test_support()
            .role(Role::Status)
            .aria_label(text.clone())
            .child(muted(text, cx))
    });
    section(
        "Get plugins",
        "Each adds support for some devices, or something else to do with them.",
        Some(add),
        cx,
    )
    .children(now.blocked.as_ref().map(|why| {
        div()
            .id("plugins-blocked")
            .test_support()
            .text_sm()
            .child(why.clone())
    }))
    .child(list)
    .children(job)
    .children((!now.sources.is_empty()).then(|| {
        v_flex()
            .gap_2()
            .pt_2()
            .child(
                div()
                    .text_sm()
                    .font_medium()
                    .child("Repositories you added"),
            )
            .child(rows(
                now.sources
                    .iter()
                    .map(|s| source_row(state, s, blocked, cx)),
                cx,
            ))
    }))
    .child(checks(state, now, cx))
}

fn available_row(state: &AppState, entry: &Entry, blocked: bool, cx: &App) -> AnyElement {
    let store = state.plugins.read(cx);
    let from = match &entry.origin {
        Origin::OpenGearManager => (Tag::success(), "OpenGearManager".to_owned()),
        Origin::Listed { by } => (Tag::secondary(), format!("By {by}")),
        Origin::Custom | Origin::File => (Tag::warning(), "You added it".to_owned()),
    };
    let latest = entry.latest.as_ref().map(|v| format!("Version {v}"));
    let mut label = vec![entry.name.clone(), from.1.clone()];
    label.extend(latest.clone());
    label.extend(entry.unavailable.clone());
    let install = {
        let (state, entry) = (state.clone(), entry.clone());
        Button::new(SharedString::from(format!("install-{}", entry.id)))
            .outline()
            .small()
            .label(if entry.origin.needs_consent() {
                "Install…"
            } else {
                "Install"
            })
            .accessibility_label(format!("Install {}", entry.name))
            .loading(store.is_changing(&entry.id))
            .disabled(store.is_busy() || blocked || entry.unavailable.is_some())
            .on_click(move |_, window, cx| install_entry(&state, &entry, window, cx))
    };
    let repository = entry.repository.clone();
    h_flex()
        .id(SharedString::from(format!("available-{}", entry.id)))
        .test_support()
        .role(Role::ListItem)
        .aria_label(label.join(", "))
        .gap_4()
        .px_4()
        .py_3()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(cut(entry.name.clone()).font_medium())
                        .child(from.0.outline().small().child(from.1)),
                )
                .child(muted(entry.description.clone(), cx))
                .children(latest.map(|text| muted(text, cx).text_xs()))
                .children(repository.map(|r| code_line(r, cx)))
                .children(entry.unavailable.as_ref().map(|why| {
                    let text = format!("Not for this computer: {why}.");
                    div().text_sm().child(text)
                })),
        )
        .child(div().flex_shrink_0().child(install))
        .into_any_element()
}

fn source_row(state: &AppState, source: &Source, blocked: bool, cx: &App) -> AnyElement {
    let store = state.plugins.read(cx);
    let repository = source.repository.clone();
    let remove = {
        let (plugins, repository) = (state.plugins.clone(), repository.clone());
        Button::new(SharedString::from(format!("remove-source-{repository}")))
            .ghost()
            .small()
            .label("Remove")
            .accessibility_label(format!("Remove {repository}"))
            .disabled(store.is_busy() || blocked)
            .on_click(move |_, _, cx| {
                let repository = repository.clone();
                plugins.update(cx, |plugins, cx| plugins.remove_source(repository, cx));
            })
    };
    h_flex()
        .id(SharedString::from(format!("source-{repository}")))
        .test_support()
        .role(Role::ListItem)
        .aria_label(repository.clone())
        .gap_4()
        .px_4()
        .py_2()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(code_line(repository, cx))
                .children((source.problem.as_ref()).map(|p| muted(super::sentence(p), cx))),
        )
        .child(div().flex_shrink_0().child(remove))
        .into_any_element()
}

fn checks(state: &AppState, now: &State, cx: &App) -> Div {
    let store = state.plugins.read(cx);
    let title = "Look for new versions once a day";
    let about = "When the app opens, the service asks GitHub for the list of plugins and for new \
                 versions of those you installed. It says nothing about you or your devices, and \
                 installs nothing by itself.";
    let (plugins, asked) = (state.plugins.clone(), state.plugins.clone());
    let errors = now.check_errors.iter().enumerate().map(|(n, e)| {
        div()
            .id(("check-error", n))
            .test_support()
            .role(Role::Status)
            .aria_label(e.clone())
            .text_sm()
            .text_color(cx.theme().warning)
            .child(super::sentence(e))
    });
    v_flex()
        .gap_2()
        .pt_2()
        .child(
            h_flex()
                .flex_wrap()
                .items_start()
                .gap_3()
                .child(
                    Switch::new("look-daily")
                        .checked(now.checks)
                        .disabled(store.is_busy() || now.blocked.is_some())
                        .accessibility_label(title)
                        .on_change(move |on: &bool, _, cx| {
                            let on = *on;
                            plugins.update(cx, |plugins, cx| plugins.set_checks(on, cx));
                        }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(gpui_kit::px(260.))
                        .gap_1()
                        .child(div().text_sm().child(title))
                        .child(muted(about, cx).text_xs()),
                )
                .child(
                    Button::new("look-now")
                        .outline()
                        .small()
                        .icon(IconName::RefreshCw)
                        .label("Look now")
                        .loading(store.work() == Some(&Work::Looking))
                        .disabled(store.is_busy())
                        .on_click(move |_, _, cx| {
                            asked.update(cx, |plugins, cx| plugins.look(cx));
                        }),
                ),
        )
        .children(errors)
}
