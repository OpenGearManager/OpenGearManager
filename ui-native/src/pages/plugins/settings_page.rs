// SPDX-License-Identifier: MIT
//! Settings pages that plugins bring as HTML. Each opens in a window of its own (docs/GUI.md §7.1).

use gpui_kit::App;
use ogm_plugin_api::Value;

use crate::backend::Client;
use crate::backend::client::PageAnswer;
use crate::platform::{self, PluginPage};
use crate::ui::{Notice, notify, notify_error};

const ONLY_IN_THE_APP: &str = "Plugin settings pages open in the desktop app, on the computer \
                               the devices are connected to.";

/// Opens the page of `component` (`<plugin>/<method>`), or brings it to the front. `key`: what
/// it is about; each has one window.
pub fn open_settings_page(
    client: &Client,
    component: &str,
    params: Value,
    key: String,
    title: String,
    cx: &mut App,
) {
    // Not even asked for: the plugin would start and wait for the page.
    if !platform::HAS_PLUGIN_PAGES {
        return notify(Notice::info(ONLY_IN_THE_APP), cx);
    }
    if platform::plugin_page_to_front(&key) {
        return;
    }
    let answer = client.component(component, params);
    // Not kept by the page that asked: the user may go on to another.
    cx.spawn(async move |cx| {
        let page = match answer.await {
            Ok(answer) => page(answer, key, title),
            Err(e) => return cx.update(|cx| notify_error(&e, cx)),
        };
        let notice = match page {
            Ok(page) => match platform::open_plugin_page(page).await {
                Ok(()) => None,
                Err(e) => Some(Notice::error(e)),
            },
            Err(message) => Some(Notice::info(message)),
        };
        if let Some(notice) = notice {
            cx.update(|cx| notify(notice, cx));
        }
    })
    .detach();
}

/// The error is what to say instead.
fn page(answer: PageAnswer, key: String, title: String) -> Result<PluginPage, String> {
    match answer {
        PageAnswer {
            root: Some(root),
            entry: Some(entry),
            bootstrap,
            ..
        } => Ok(PluginPage {
            key,
            title,
            root,
            entry,
            bootstrap: bootstrap.unwrap_or_default(),
        }),
        answer => Err(answer
            .message
            .unwrap_or_else(|| "This plugin has no settings page.".into())),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_a_plugin_answers() {
        let read = |answer: Value| {
            let answer = serde_json::from_value(answer).unwrap();
            page(answer, "key".into(), "Title".into())
        };
        let shown = read(json!({"root": "/x", "entry": "a.html", "bootstrap": "go()"})).unwrap();
        assert_eq!(
            (&*shown.key, &*shown.root, &*shown.entry, &*shown.bootstrap),
            ("key", "/x", "a.html", "go()")
        );
        assert_eq!(read(json!({"message": "None."})), Err("None.".into()));
        assert!(read(json!({})).is_err());
    }
}
