// SPDX-License-Identifier: MIT
//! What this window is connected to, the daemon's version, folders and uptime, and what does
//! not work.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::Button;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Hsla, Role, SharedString, Task, TestSupportExt as _, Window, div, px};
use ogm_plugin_api::Management;
use ogm_protocol::api::{DeviceSummary, Status};
use ogm_protocol::rpc::RpcError;

use crate::backend::Connection;
use crate::pages::device::{plain, plain_text};
use crate::pages::plugins::system_name;
use crate::route::Route;
use crate::state::AppState;
use crate::ui::{Notice, Page, cut, dot, frame, heading, muted, notify, notify_error};

/// The uptime moves on.
const POLL: Duration = Duration::from_secs(30);

pub struct StatusPage {
    state: AppState,
    ready: bool,
    /// `None` while not connected or not read yet.
    status: Option<Result<Status, RpcError>>,
    /// What was wrong in the configuration files when they were last read from here.
    warnings: Vec<String>,
    reloading: Option<Task<()>>,
    load: Task<()>,
    _poll: Task<()>,
}

impl StatusPage {
    pub fn new(state: &AppState, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state.store, |this, store, cx| {
            let ready = store.read(cx).connection().is_ready();
            if ready != this.ready {
                this.ready = ready;
                this.status = None;
                this.warnings.clear();
                this.refresh(cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe(&state.plugins, |_, _, cx| cx.notify()).detach();
        let mut this = Self {
            state: state.clone(),
            ready: state.store.read(cx).connection().is_ready(),
            status: None,
            warnings: Vec::new(),
            reloading: None,
            load: Task::ready(()),
            _poll: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(POLL).await;
                    if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                        break;
                    }
                }
            }),
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.ready {
            self.load = Task::ready(());
            return;
        }
        let status = self.state.client(cx).status();
        self.load = cx.spawn(async move |this, cx| {
            let result = status.await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(result);
                cx.notify();
            });
        });
    }

    fn reload_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let call = self.state.client(cx).reload_config();
        self.reloading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.reloading = None;
                match result {
                    Ok(warnings) => {
                        if warnings.is_empty() {
                            let text = "The settings files were read again.";
                            notify(Notice::success(text), cx);
                        }
                        this.warnings = warnings;
                    }
                    Err(e) => notify_error(&e, cx),
                }
                this.refresh(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The daemon: what is said once here is not said again below.
    fn daemon(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let store = self.state.store.read(cx);
        let theme = cx.theme();
        let (color, text, address) = match store.connection() {
            Connection::Connecting => (theme.warning, "Connecting…", None),
            Connection::Daemon(address) => (theme.success, "Connected", Some(address.clone())),
            Connection::Demo => (theme.success, "Demo data, no daemon", None),
            // The reason is in the banner above.
            Connection::Disconnected(_) => (theme.danger, "Not connected", None),
        };
        let list = v_flex()
            .text_sm()
            .child(state_row("connection", "Connection", color, text, cx));
        let list = list.when_some(address, |list, address| {
            list.child(row("address", "Address", address, true, cx))
        });
        let Some(Ok(s)) = &self.status else {
            return list;
        };
        // The sidebar has the app's version; it matters here when it is another one.
        let app = env!("CARGO_PKG_VERSION");
        let version = if s.version == app || *store.connection() == Connection::Demo {
            s.version.clone()
        } else {
            format!("{} (this app is {app})", s.version)
        };
        list.child(row("version", "Version", version, false, cx))
            .children(self.updates(cx))
            .child(row("system", "System", system_name(&s.platform), false, cx))
            .child(row(
                "uptime",
                "Running for",
                duration(s.uptime_s),
                false,
                cx,
            ))
            .child(row(
                "config",
                "Settings folder",
                s.config_dir.clone(),
                true,
                cx,
            ))
            .when(s.pid != 0, |list| {
                list.child(row("pid", "Process ID", s.pid.to_string(), false, cx))
            })
    }

    /// Whether there is a newer OpenGearManager, as far as that is known.
    fn updates(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let state = self.state.plugins.read(cx).state()?;
        let (text, page) = match (&state.ogm.package_manager, &state.ogm.update) {
            (Some(manager), _) => (
                format!("New versions come through your package manager ({manager})"),
                None,
            ),
            (None, Some(new)) => (
                format!("Version {} is available", new.version),
                Some(new.url.clone()),
            ),
            (None, None) if state.checked.is_none() => ("Not looked for yet".to_owned(), None),
            (None, None) => ("No newer version is known".to_owned(), None),
        };
        let line = row("updates", "Updates", text, false, cx);
        Some(line.children(page.map(|url| {
            Button::new("open-release")
                .outline()
                .small()
                .label("What is new")
                .on_click(move |_, _, cx| cx.open_url(&url))
        })))
    }

    fn devices(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let store = self.state.store.read(cx);
        if !store.is_loaded() {
            return None;
        }
        let devices: Vec<DeviceSummary> = store.listed_devices().cloned().collect();
        let summary = summary(&devices);
        let failed = devices.into_iter().filter(|d| failure(d).is_some());
        let rows: Vec<_> = failed
            .map(|d| {
                let open = Route::device(d.info.id.clone());
                let reason = plain_text(failure(&d).unwrap_or_default());
                h_flex()
                    .id(SharedString::from(format!("failed-{}", d.info.id)))
                    .test_support()
                    .role(Role::ListItem)
                    .aria_label(format!("{}: {reason}", d.info.name))
                    .gap_3()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(dot(cx.theme().danger))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(cut(d.info.name.clone()).font_medium())
                            .child(muted(reason, cx)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("open-{}", d.info.id)))
                            .outline()
                            .small()
                            .label("Open")
                            .accessibility_label(format!("Open {}", d.info.name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.state.navigate(open.clone(), cx);
                            })),
                    )
            })
            .collect();
        Some(
            v_flex()
                .child(
                    div()
                        .id("devices-summary")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(summary.clone())
                        .px_4()
                        .py_3()
                        .text_sm()
                        .child(summary),
                )
                .children(rows),
        )
    }
}

/// Why a device that should be in use is not.
fn failure(d: &DeviceSummary) -> Option<&str> {
    (d.management == Management::Managed)
        .then_some(d.error.as_deref())
        .flatten()
}

fn summary(devices: &[DeviceSummary]) -> String {
    if devices.is_empty() {
        return "No devices were found.".into();
    }
    let count = |f: fn(&DeviceSummary) -> bool| devices.iter().filter(|d| f(d)).count();
    let parts = [
        (count(|d| d.open), "in use"),
        (count(|d| failure(d).is_some()), "with an error"),
        (
            count(|d| d.management == Management::Managed && !d.open && d.error.is_none()),
            "not open",
        ),
        (count(|d| d.management == Management::Paused), "paused"),
        (
            count(|d| d.management == Management::Unmanaged),
            "not managed",
        ),
    ];
    let parts: Vec<_> = (parts.iter().filter(|(n, _)| *n > 0))
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    format!("{} found: {}.", devices.len(), parts.join(", "))
}

/// `2 days 3 h`, `1 h 23 min`, `5 min`: the two largest units.
fn duration(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    let day = if days == 1 { "day" } else { "days" };
    match (days, hours, minutes) {
        (0, 0, 0) => "less than a minute".into(),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} {day}"),
        (d, h, _) => format!("{d} {day} {h} h"),
    }
}

fn labelled(
    id: &'static str,
    label: &'static str,
    value: &str,
    cx: &gpui_kit::App,
) -> impl ParentElement + Styled + FluentBuilder + IntoElement + use<> {
    h_flex()
        .id(id)
        .test_support()
        .role(Role::ListItem)
        .aria_label(format!("{label}: {value}"))
        .min_h_10()
        .flex_wrap()
        .gap_x_4()
        .px_4()
        .py_2()
        .child(muted(label, cx).w(px(140.)).flex_shrink_0())
}

fn state_row(
    id: &'static str,
    label: &'static str,
    color: Hsla,
    text: &'static str,
    cx: &gpui_kit::App,
) -> impl IntoElement + use<> {
    labelled(id, label, text, cx).child(
        h_flex()
            .flex_1()
            .min_w(px(150.))
            .gap_2()
            .child(dot(color))
            .child(text),
    )
}

/// `copy`: a path or address, which the window's canvas gives no other way to take along.
fn row(
    id: &'static str,
    label: &'static str,
    value: String,
    copy: bool,
    cx: &gpui_kit::App,
) -> impl ParentElement + IntoElement + use<> {
    let border = cx.theme().border;
    labelled(id, label, &value, cx)
        .border_t_1()
        .border_color(border)
        .child(
            div()
                .flex_1()
                .min_w(px(150.))
                .when(copy, |this| {
                    this.text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                })
                .child(value.clone()),
        )
        .when(copy, |this| {
            this.child(
                Clipboard::new(SharedString::from(format!("copy-{id}")))
                    .value(value)
                    .accessibility_label(format!("Copy: {label}"))
                    .tooltip("Copy"),
            )
        })
}

impl Render for StatusPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let failed = match &self.status {
            Some(Err(e)) => Some(plain(e)),
            _ => None,
        };
        let warnings = (!self.warnings.is_empty()).then(|| self.warnings.join("\n"));
        Page::new("status-page", "Status")
            .action(
                Button::new("reload-config")
                    .outline()
                    .icon(IconName::RefreshCw)
                    .label("Read settings files again")
                    .tooltip("For changes made to them by hand")
                    .loading(self.reloading.is_some())
                    .disabled(!self.ready || self.reloading.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.reload_config(window, cx))),
            )
            .children(failed.map(|text| {
                div().id("status-error").test_support().child(
                    Alert::error("status-error-text", text).title("The daemon gave no status"),
                )
            }))
            .children(warnings.map(|text| {
                div()
                    .id("config-warnings")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(text.clone())
                    .child(
                        Alert::warning("config-warnings-text", text)
                            .title("The settings files were read, with warnings"),
                    )
            }))
            .child(
                v_flex()
                    .gap_2()
                    .child(heading("Daemon"))
                    .child(frame(cx).child(self.daemon(cx))),
            )
            .children(self.devices(cx).map(|devices| {
                v_flex()
                    .gap_2()
                    .child(heading("Devices"))
                    .child(frame(cx).child(devices))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_long() {
        for (seconds, text) in [
            (5, "less than a minute"),
            (300, "5 min"),
            (3600, "1 h"),
            (4980, "1 h 23 min"),
            (86_400, "1 day"),
            (2 * 86_400 + 3 * 3600 + 59, "2 days 3 h"),
        ] {
            assert_eq!(duration(seconds), text);
        }
    }
}
