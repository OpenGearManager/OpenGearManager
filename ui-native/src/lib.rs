// SPDX-License-Identifier: MIT
//! OpenGearManager UI on GPUI and GPUI Kit: one set of pages for the native app and
//! the browser build (docs/GUI.md).
//!
//! - [`backend`]: how the UI reaches a daemon, and the typed client.
//! - [`platform`]: the other differences between the native app and the browser.
//! - [`store`], [`actions`], [`mixer_store`]: state that outlives a page. [`state`] hands
//!   them to the pages.
//! - [`route`]: which page is shown.
//! - [`app`]: the window's content: [`nav`]igation and the page shown.
//! - [`pages`]: the pages. [`widgets`]: what several of them use. [`ui`]: small parts.
//! - [`theme`]: colors. [`notice`]: short messages in the window's header.
//! - [`model`]: logic without UI.

pub mod actions;
pub mod app;
pub mod assets;
pub mod backend;
#[cfg(not(target_family = "wasm"))]
pub mod desktop;
pub mod disconnected;
pub mod mixer_store;
pub mod model;
pub mod nav;
pub mod notice;
pub mod pages;
pub mod platform;
pub mod plugin_store;
pub mod route;
pub mod state;
pub mod store;
pub mod theme;
pub mod ui;
#[cfg(target_family = "wasm")]
pub mod web;
pub mod widgets;

use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, App, Task, WindowOptions};

use backend::{Backend, Client};
use route::Route;
use state::AppState;

pub const APP_NAME: &str = "OpenGearManager";

/// Set up GPUI Kit and this app. Tests and the screenshot tool call it too.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    theme::init(cx);
    assets::load_fonts(cx);
    app::bind_keys(cx);
    platform::one_enter(cx);
}

/// Set up the app and open its window on `route`: all there is to it in the browser.
pub fn launch(backend: Rc<dyn Backend>, route: Route, options: WindowOptions, cx: &mut App) {
    let state = start(backend, route, cx);
    open_window(state, options, cx).detach_and_log_err(cx);
    cx.activate(true);
}

/// Set up what outlives the window. Runs once per process, on both targets.
pub fn start(backend: Rc<dyn Backend>, route: Route, cx: &mut App) -> AppState {
    init(cx);
    backend.clone().start_clock(cx);
    AppState::new(Client::new(backend), route, cx)
}

/// Open the window. The desktop app can close it and open another one.
pub fn open_window(
    state: AppState,
    options: WindowOptions,
    cx: &mut App,
) -> Task<gpui_kit::Result<AnyWindowHandle>> {
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        assets::follow_system_theme(window, cx);
        cx.new(|cx| app::Shell::new(state, window, cx))
    });
    cx.spawn(async move |_| Ok(opened.await?.0))
}
