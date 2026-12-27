// SPDX-License-Identifier: MIT
//! The plugins there are, those that can be installed, and the actions they offer.

mod dialogs;
pub(super) mod errors;
mod get;
mod offers;
pub(crate) mod parts;
mod settings_page;

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::Button;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Role, SharedString, Task, TestSupportExt as _, Window, div};
use ogm_plugin_api::{Event, Platform, PluginKind};
use ogm_protocol::actions::ProviderTypes;
use ogm_protocol::api::PluginInfo;
use ogm_protocol::rpc::RpcError;

use crate::route::Route;
use crate::state::AppState;
use crate::store::DaemonEvent;
use crate::ui::{Page, count, loading, muted};
use parts::{rows, section, type_icon};

pub(crate) use errors::sentence;
pub use offers::offers;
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
        cx.observe(&state.plugins, |_, _, cx| cx.notify()).detach();
        // If it was open for long, a day may have gone by; and another client may have
        // changed something.
        (state.plugins).update(cx, |plugins, cx| plugins.refresh(cx));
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
            Some(Ok(plugins)) => {
                let store = self.state.plugins.read(cx);
                let mut list: Vec<_> = (plugins.iter())
                    .filter_map(|p| {
                        let entry = store.entry(&p.manifest.id);
                        get::installed_row(&self.state, Some(p), entry, cx)
                    })
                    .collect();
                // Those that do not run (yet).
                let entries = store.state().into_iter().flat_map(|s| &s.plugins);
                let waiting = entries.filter(|e| {
                    let loaded = plugins.iter().any(|p| p.manifest.id == e.id);
                    e.installed.is_some() && !loaded
                });
                list.extend(
                    waiting.filter_map(|e| get::installed_row(&self.state, None, Some(e), cx)),
                );
                if list.is_empty() {
                    let text = "No plugins are installed, so no devices are found either.";
                    muted(text, cx).into_any_element()
                } else {
                    rows(list, cx).into_any_element()
                }
            }
        };
        section(
            "Installed",
            "They are loaded when the service starts.",
            None,
            cx,
        )
        .child(content)
    }

    /// What there is to install, if this daemon can.
    fn available(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let store = self.state.plugins.read(cx);
        if let Some(now) = store.state() {
            return Some(get::get_plugins(&self.state, now, cx).into_any_element());
        }
        let e = store.unknown()?;
        if e.code == RpcError::NOT_FOUND {
            let text = "The service is older than this app and cannot install plugins. Restart it.";
            return Some(
                section("Get plugins", text, None, cx)
                    .id("service-too-old")
                    .test_support()
                    .into_any_element(),
            );
        }
        let title = "The plugins to install could not be read";
        Some(load_error("store-error", title, e))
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
            .children(offers(&self.state, cx))
            .child(self.loaded(cx))
            .children(self.available(cx))
            .child(self.providers(cx))
    }
}
