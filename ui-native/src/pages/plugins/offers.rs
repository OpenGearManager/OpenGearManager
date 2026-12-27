// SPDX-License-Identifier: MIT
//! What stands above the Plugins and the Devices page: plugins that are missing, and what
//! became of the last change.

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Hsla, Role, SharedString, TestSupportExt as _, div};
use ogm_store_api::{Origin, State, Suggestion};

use super::dialogs::install_entry;
use crate::plugin_store::Work;
use crate::state::AppState;
use crate::ui::muted;

/// A frame with a colored edge: a text and what can be done about it.
fn notice(
    id: &'static str,
    color: Hsla,
    title: String,
    text: String,
    buttons: Vec<Button>,
    cx: &App,
) -> AnyElement {
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(format!("{title} {text}"))
        .flex_wrap()
        .justify_between()
        .gap_x_4()
        .gap_y_3()
        .px_4()
        .py_3()
        .border_1()
        .border_color(color)
        .bg(color.opacity(0.06))
        .rounded(cx.theme().radius_lg)
        .child(
            v_flex()
                .flex_1()
                // The buttons go below a long text.
                .min_w(gpui_kit::px(440.))
                .gap_1()
                .child(div().font_medium().child(title))
                .child(muted(text, cx)),
        )
        .child(h_flex().flex_shrink_0().gap_2().children(buttons))
        .into_any_element()
}

/// `A`, `A and B`, `A, B and C`.
pub(super) fn listing(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Above everything else: first what is broken, then what could be better. `None`: nothing.
pub fn offers(state: &AppState, cx: &App) -> Vec<AnyElement> {
    let store = state.plugins.read(cx);
    let mut list = Vec::new();
    if let Some(failure) = store.failure() {
        let plugins = state.plugins.clone();
        list.push(
            div()
                .id("plugin-failure")
                .test_support()
                .role(Role::Alert)
                .aria_label(format!("{}. {}", failure.title, failure.text))
                .child(
                    Alert::error("plugin-failure-text", failure.text.clone())
                        .title(failure.title.clone())
                        .on_close(move |_, _, cx| {
                            plugins.update(cx, |plugins, cx| plugins.close_failure(cx));
                        }),
                )
                .into_any_element(),
        );
    }
    let Some(now) = store.state() else {
        return list;
    };
    if now.restart_needed {
        list.push(restart(state, now, cx));
    }
    if now.blocked.is_none() {
        list.extend(missing(state, now, cx));
        list.extend(unknown(state, now, cx));
        let connected = (now.suggestions.iter()).filter(|s| !s.configured);
        list.extend(connected.filter_map(|s| suggestion(state, s, cx)));
    }
    list
}

fn restart(state: &AppState, now: &State, cx: &App) -> AnyElement {
    let store = state.plugins.read(cx);
    let plugins = state.plugins.clone();
    let text = if now.can_restart {
        "Plugins are loaded when the service starts. Your devices are let go for a moment."
    } else {
        "Plugins are loaded when the service starts. Restart it yourself: this one cannot do it."
    };
    let button = Button::new("restart-service")
        .primary()
        .small()
        .label("Restart the service")
        .loading(store.work() == Some(&Work::Restarting))
        .disabled(store.is_busy())
        .on_click(move |_, _, cx| plugins.update(cx, |plugins, cx| plugins.restart(cx)));
    let buttons = if now.can_restart {
        vec![button]
    } else {
        Vec::new()
    };
    notice(
        "restart-needed",
        cx.theme().info,
        "The change takes effect after a restart of the service.".into(),
        text.into(),
        buttons,
        cx,
    )
}

/// Plugins that were there once, all in one.
fn missing(state: &AppState, now: &State, cx: &App) -> Option<AnyElement> {
    let store = state.plugins.read(cx);
    let missing = now.suggestions.iter().filter(|s| s.configured);
    // One of somebody else is installed only after a question of its own.
    let ours = missing.filter_map(|s| {
        let entry = store.entry(&s.plugin)?;
        (entry.origin == Origin::OpenGearManager).then_some(entry)
    });
    let (ids, names): (Vec<_>, Vec<_>) = ours.map(|e| (e.id.clone(), e.name.clone())).unzip();
    if ids.is_empty() {
        return None;
    }
    let one = ids.len() == 1;
    let title = format!(
        "{} {} not installed, but you have settings for {}.",
        listing(&names),
        if one { "is" } else { "are" },
        if one { "it" } else { "them" },
    );
    let text = "Plugins no longer come with OpenGearManager: you install those you need. Until \
                then these devices are not found. Your settings are kept.";
    let (plugins, all) = (state.plugins.clone(), ids.clone());
    let install = Button::new("install-missing")
        .primary()
        .small()
        .label(match (one, now.can_restart) {
            (true, true) => "Install it and restart the service",
            (false, true) => "Install them and restart the service",
            (true, false) => "Install it",
            (false, false) => "Install them",
        })
        .loading(store.is_changing(""))
        .disabled(store.is_busy())
        .on_click(move |_, _, cx| {
            plugins.update(cx, |plugins, cx| plugins.install_all(all.clone(), cx));
        });
    let plugins = state.plugins.clone();
    let not_now = Button::new("dismiss-missing")
        .ghost()
        .small()
        .label("Not needed")
        .tooltip("Do not say this again")
        .disabled(store.is_busy())
        .on_click(move |_, _, cx| {
            plugins.update(cx, |plugins, cx| plugins.dismiss(ids.clone(), cx));
        });
    let text = match store.state().and_then(|s| s.job.as_ref()) {
        Some(job) if job.total > 0 => format!("{text} {}", progress(job)),
        _ => text.to_owned(),
    };
    let color = cx.theme().warning;
    let buttons = vec![not_now, install];
    Some(notice("missing-plugins", color, title, text, buttons, cx))
}

/// Plugins that were there once, but only the user knows where they are from.
fn unknown(state: &AppState, now: &State, cx: &App) -> Option<AnyElement> {
    let ids = now.unknown.clone();
    if ids.is_empty() {
        return None;
    }
    let one = ids.len() == 1;
    let title = format!(
        "You have settings for {}, but {} in no list.",
        listing(&ids),
        if one {
            "this plugin is"
        } else {
            "these plugins are"
        },
    );
    let text = "OpenGearManager does not know where to get it. Add its repository on the page \
                Plugins, or install its file with: ogm plugin install --file <library>";
    let text = if one {
        text.to_owned()
    } else {
        text.replace("get it", "get them")
    };
    let plugins = state.plugins.clone();
    let not_now = Button::new("dismiss-unknown")
        .ghost()
        .small()
        .label("Not needed")
        .tooltip("Do not say this again")
        .disabled(state.plugins.read(cx).is_busy())
        .on_click(move |_, _, cx| {
            plugins.update(cx, |plugins, cx| plugins.dismiss(ids.clone(), cx));
        });
    let color = cx.theme().warning;
    Some(notice(
        "unknown-plugins",
        color,
        title,
        text,
        vec![not_now],
        cx,
    ))
}

fn suggestion(state: &AppState, s: &Suggestion, cx: &App) -> Option<AnyElement> {
    let store = state.plugins.read(cx);
    let entry = store.entry(&s.plugin)?.clone();
    let devices = listing(&s.connected);
    let title = format!(
        "{devices} {} connected.",
        if s.connected.len() == 1 { "is" } else { "are" }
    );
    let text = format!("The plugin {} is for it.", entry.name);
    let (id, busy) = (entry.id.clone(), store.is_busy());
    let install = Button::new(SharedString::from(format!("install-suggested-{id}")))
        .primary()
        .small()
        .label("Install the plugin")
        .loading(store.is_changing(&id))
        .disabled(busy);
    let install = {
        let state = state.clone();
        install.on_click(move |_, window, cx| install_entry(&state, &entry, window, cx))
    };
    let (plugins, ids) = (state.plugins.clone(), vec![id.clone()]);
    let dismiss = Button::new(SharedString::from(format!("dismiss-{id}")))
        .ghost()
        .small()
        .label("Not needed")
        .tooltip("Do not say this again")
        .disabled(busy)
        .on_click(move |_, _, cx| {
            plugins.update(cx, |plugins, cx| plugins.dismiss(ids.clone(), cx));
        });
    Some(
        div()
            .id(SharedString::from(format!("suggest-{id}")))
            .test_support()
            .role(Role::Group)
            .aria_label(format!("{title} {text}"))
            .child(notice(
                "suggestion",
                cx.theme().info,
                title,
                text,
                vec![dismiss, install],
                cx,
            ))
            .into_any_element(),
    )
}

/// "Logitech (HID++): 3 of 9 MB."
pub(super) fn progress(job: &ogm_store_api::Job) -> String {
    if job.total == 0 {
        return format!("{}…", job.what);
    }
    format!("{}: {} of {}.", job.what, size(job.done), size(job.total))
}

/// "9.5 MB"
pub(super) fn size(bytes: u64) -> String {
    match bytes {
        0..100_000 => format!("{} kB", bytes.div_ceil(1000)),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let names = ["A", "B", "C"].map(str::to_owned);
        assert_eq!(listing(&names), "A, B and C");
        assert_eq!(listing(&names[..2]), "A and B");
        assert_eq!(listing(&names[..1]), "A");
        assert_eq!(size(1), "1 kB");
        assert_eq!(size(9_980_472), "10.0 MB");
    }
}
