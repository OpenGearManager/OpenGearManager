// SPDX-License-Identifier: MIT

use std::cell::RefCell;
use std::rc::Rc;

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use futures::channel::oneshot;
use gpui_kit::{App, AsyncApp};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlInputElement;

use super::enter::Enter;
use super::{FileFilter, PickedFile, PluginPage, check_size};

fn text(e: &JsValue) -> String {
    let message = e.dyn_ref::<js_sys::Error>().map(|e| e.message());
    message.map_or_else(|| format!("{e:?}"), String::from)
}

/// A hidden `<input type="file">`: the only way to a file on this computer that all browsers
/// have.
pub async fn pick_file(filter: FileFilter, _: &AsyncApp) -> Result<Option<PickedFile>, String> {
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no page")?;
    let input = document.create_element("input").map_err(|e| text(&e))?;
    let input: HtmlInputElement = input.unchecked_into();
    input.set_type("file");
    let accept: Vec<String> = filter.extensions.iter().map(|e| format!(".{e}")).collect();
    input.set_accept(&accept.join(","));
    input.set_hidden(true);
    // Firefox and Safari may drop an input that is not in the page.
    if let Some(body) = document.body() {
        let _ = body.append_child(&input);
    }

    // `change` or `cancel`, whichever comes.
    let (tx, rx) = oneshot::channel::<()>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let done = Closure::<dyn FnMut()>::new(move || {
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(());
        }
    });
    for event in ["change", "cancel"] {
        let _ = input.add_event_listener_with_callback(event, done.as_ref().unchecked_ref());
    }
    input.click();
    let _ = rx.await;
    let file = input.files().and_then(|files| files.get(0));
    input.remove();

    let Some(file) = file else { return Ok(None) };
    let name = file.name();
    filter.check(&name)?;
    check_size(&name, file.size() as u64)?;
    let buffer = JsFuture::from(file.array_buffer()).await;
    let buffer = buffer.map_err(|e| format!("cannot read `{name}`: {}", text(&e)))?;
    let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
    Ok(Some(PickedFile { name, bytes }))
}

/// The browser has back and forward, and tells of them with [`locations`].
pub const HAS_HISTORY: bool = true;

/// The part of the address from `#` on, if there is one.
pub fn location() -> Option<String> {
    let hash = web_sys::window()?.location().hash().ok()?;
    (!hash.is_empty()).then_some(hash)
}

/// Shows an address (from `#` on). With `new_entry` the back button leads to the one before.
pub fn set_location(address: &str, new_entry: bool) {
    if location().as_deref() == Some(address) {
        return;
    }
    let history = web_sys::window().and_then(|w| w.history().ok());
    let Some(history) = history else { return };
    let set = if new_entry {
        history.push_state_with_url(&JsValue::NULL, "", Some(address))
    } else {
        history.replace_state_with_url(&JsValue::NULL, "", Some(address))
    };
    if let Err(e) = set {
        tracing::debug!("cannot change the address: {}", text(&e));
    }
}

/// Addresses the user went to: back, forward, or typed. Asked for once, by the shell.
pub fn locations() -> UnboundedReceiver<String> {
    let (tx, rx) = unbounded();
    let changed = Closure::<dyn FnMut()>::new(move || {
        let _ = tx.unbounded_send(location().unwrap_or_default());
    });
    if let Some(window) = web_sys::window() {
        let callback = changed.as_ref().unchecked_ref();
        let _ = window.add_event_listener_with_callback("popstate", callback);
    }
    // Listens as long as the page lives.
    changed.forget();
    rx
}

/// Keeps a press of Enter from arriving twice; see [`Enter`]. For as long as the page lives.
pub fn one_enter(cx: &mut App) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let enter = Rc::new(Enter::default());
    // Before anything in the app sees the key.
    let seen = enter.clone();
    cx.intercept_keystrokes(move |event, _, _| {
        if event.keystroke.key == "enter" {
            seen.arrived();
        }
    })
    .detach();
    // On their way down to GPUI's text field, so before GPUI.
    let listen = |event: &str, run: Closure<dyn FnMut(web_sys::Event)>| {
        let callback = run.as_ref().unchecked_ref();
        if let Err(e) = window.add_event_listener_with_callback_and_bool(event, callback, true) {
            tracing::warn!("cannot listen to {event}: {}", text(&e));
        }
        run.forget();
    };
    let pressed = enter.clone();
    listen("keydown", Closure::new(move |_| pressed.pressed()));
    let second = move |event: web_sys::Event| {
        let input: &web_sys::InputEvent = event.unchecked_ref();
        if enter.is_second(&input.input_type()) {
            event.prevent_default();
            event.stop_immediate_propagation();
        }
    };
    listen("beforeinput", Closure::new(second));
}

/// The pages speak with their plugin over a port of the daemon's machine that only that
/// machine can reach (docs/GUI.md §7.1).
pub const HAS_PLUGIN_PAGES: bool = false;

pub async fn open_plugin_page(_: PluginPage) -> Result<(), String> {
    Err("Plugin settings pages open in the desktop app only.".into())
}

pub fn plugin_page_to_front(_: &str) -> bool {
    false
}
