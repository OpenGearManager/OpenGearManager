// SPDX-License-Identifier: MIT
//! Loaded plugins and the actions they offer.

pub(super) mod errors;
pub(crate) mod parts;
mod settings_page;

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::Button;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Role, SharedString, Task, TestSupportExt as _, Window, div};
use ogm_plugin_api::{Event, Platform, PluginKind, PluginTransport};
use ogm_protocol::actions::ProviderTypes;
use ogm_protocol::api::PluginInfo;
use ogm_protocol::rpc::RpcError;

use crate::route::Route;
use crate::state::AppState;
use crate::store::DaemonEvent;
use crate::ui::{Page, count, cut, loading, muted};
use parts::{code, code_line, rows, section, type_icon};

pub use settings_page::open_settings_page;

pub struct PluginsPage {
    state: AppState,
    /// Connected when last looked, so that a new connection is noticed.
    ready: bool,
    /// `None` until they were read. The store has the plugins too, but not why they could not
    /// be read.
    plugins: Option<Result<Vec<PluginInfo>, RpcError>>,
    types: Option<Result<Vec<ProviderTypes>, RpcError>>,
    load: Task<()>,
    load_types: Task<()>,
}

impl PluginsPage {
    pub fn new(state: &AppState, cx: &mut Context<Self>) -> Self {
        cx.observe(&state.store, |this, store, cx| {
            let ready = store.read(cx).connection().is_ready();
            if ready && !this.ready {
                this.refresh(cx);
            }
            this.ready = ready;
        })
        .detach();
        cx.subscribe(&state.store, |this, _, event: &DaemonEvent, cx| {
            if matches!(event.0, Event::ActionsChanged) {
                this.refresh_types(cx);
            }
        })
        .detach();
        let mut this = Self {
            state: state.clone(),
            ready: state.store.read(cx).connection().is_ready(),
            plugins: None,
            types: None,
            load: Task::ready(()),
            load_types: Task::ready(()),
        };
        if this.ready {
            this.refresh(cx);
        }
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let plugins = self.state.client(cx).plugins();
        self.load = cx.spawn(async move |this, cx| {
            let result = plugins.await;
            let _ = this.update(cx, |this, cx| {
                this.plugins = Some(result);
                cx.notify();
            });
        });
        self.refresh_types(cx);
    }

    fn refresh_types(&mut self, cx: &mut Context<Self>) {
        let types = self.state.client(cx).actions_types();
        self.load_types = cx.spawn(async move |this, cx| {
            let result = types.await;
            let _ = this.update(cx, |this, cx| {
                this.types = Some(result);
                cx.notify();
            });
        });
    }

    fn loaded(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let content = match &self.plugins {
            None => muted("The plugins appear here as soon as the daemon answers.", cx)
                .into_any_element(),
            Some(Err(e)) => load_error("plugins-error", "The plugins could not be read", e),
            Some(Ok(plugins)) if plugins.is_empty() => {
                muted("No plugins are loaded, so no devices are found either.", cx)
                    .into_any_element()
            }
            Some(Ok(plugins)) => {
                rows(plugins.iter().map(|p| plugin_row(p, cx)), cx).into_any_element()
            }
        };
        section(
            "Loaded plugins",
            "Each adds devices, actions or both. They are loaded when the daemon starts.",
            None,
            cx,
        )
        .child(content)
    }

    fn providers(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let content = match &self.types {
            None => loading("types-loading").into_any_element(),
            Some(Err(e)) => load_error("types-error", "The actions could not be read", e),
            Some(Ok(providers)) if providers.is_empty() => {
                muted("No loaded plugin offers actions.", cx).into_any_element()
            }
            Some(Ok(providers)) => v_flex()
                .gap_4()
                .children(providers.iter().map(|p| provider(p, cx)))
                .into_any_element(),
        };
        let open = Button::new("open-actions")
            .outline()
            .small()
            .label("Open Actions")
            .on_click(cx.listener(|this, _, _, cx| this.state.navigate(Route::actions(), cx)));
        section(
            "Actions",
            "What keys, dials and other controls can be made to do.",
            Some(open),
            cx,
        )
        .child(content)
    }
}

fn load_error(id: &'static str, title: &'static str, e: &RpcError) -> gpui_kit::AnyElement {
    let text = errors::plain(e);
    div()
        .id(id)
        .test_support()
        .role(Role::Alert)
        .aria_label(text.clone())
        .child(Alert::error("load-error", text).title(title))
        .into_any_element()
}

fn plugin_row(p: &PluginInfo, cx: &gpui_kit::App) -> impl IntoElement + use<> {
    let m = &p.manifest;
    let source = p.source.as_ref();
    let mut facts = vec![
        format!("Version {}", m.version),
        format!("{} license", m.license),
    ];
    facts.push(systems(&m.platforms));
    facts.extend(source.map(|s| {
        match s.transport {
            PluginTransport::Builtin => "Built into the daemon",
            PluginTransport::Library => "Library",
        }
        .to_owned()
    }));
    let path = source.and_then(|s| s.path.as_ref());
    v_flex()
        .id(SharedString::from(format!("plugin-{}", m.id)))
        .test_support()
        .role(Role::ListItem)
        .aria_label(format!("{}, {}", m.name, facts.join(", ")))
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
                        .child(cut(m.name.clone()).font_medium())
                        .child(code(m.id.clone(), cx)),
                )
                .child(
                    h_flex().flex_shrink_0().gap_1().children(
                        (m.kinds.iter())
                            .map(|k| Tag::secondary().outline().small().child(kind_label(k))),
                    ),
                ),
        )
        .child(muted(m.description.clone(), cx))
        .child(muted(facts.join(" · "), cx).text_xs())
        .children(path.map(|path| code_line(path.display().to_string(), cx)))
}

fn provider(p: &ProviderTypes, cx: &gpui_kit::App) -> impl IntoElement + use<> {
    let name = if p.name.is_empty() {
        &p.provider
    } else {
        &p.name
    };
    let theme = cx.theme();
    let types = p.types.iter().map(|ty| {
        let hint = (ty.description.as_ref()).map_or_else(|| ty.name.to_string(), |d| d.to_string());
        h_flex()
            .id(SharedString::from(format!("type-{}/{}", p.provider, ty.id)))
            .test_support()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .bg(theme.muted)
            .text_sm()
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(type_icon(ty, cx))
            .child(ty.name.to_string())
    });
    v_flex()
        .id(SharedString::from(format!("provider-{}", p.provider)))
        .test_support()
        .role(Role::Group)
        .aria_label(format!("{name}, {}", count(p.types.len(), "action")))
        .gap_2()
        .child(
            h_flex()
                .gap_2()
                .child(div().font_medium().child(name.clone()))
                .child(muted(count(p.types.len(), "action"), cx).text_xs()),
        )
        .child(if p.types.is_empty() {
            muted("None right now.", cx)
        } else {
            h_flex().flex_wrap().gap_2().children(types)
        })
}

fn kind_label(kind: &PluginKind) -> SharedString {
    match kind {
        PluginKind::Driver => "Devices".into(),
        PluginKind::Extension => "Extension".into(),
        PluginKind::Actions => "Actions".into(),
        PluginKind::Other(other) => other.clone().into(),
    }
}

/// The name of an operating system, as its makers write it.
pub(super) fn system_name(platform: &Platform) -> String {
    match platform {
        Platform::Linux => "Linux".into(),
        Platform::Windows => "Windows".into(),
        Platform::Macos => "macOS".into(),
        Platform::Freebsd => "FreeBSD".into(),
        Platform::Other(other) => other.clone(),
    }
}

fn systems(platforms: &[Platform]) -> String {
    if platforms.is_empty() {
        return "Any system".into();
    }
    let names: Vec<_> = platforms.iter().map(system_name).collect();
    names.join(", ")
}

impl Render for PluginsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Page::new("plugins-page", "Plugins")
            .child(self.loaded(cx))
            .child(self.providers(cx))
    }
}
