// SPDX-License-Identifier: MIT
//! Browser entry point: runs when the page has loaded the wasm module (`web/index.html`).
//!
//! Options in the address, before the route: `?mock` for made-up devices instead of the
//! daemon, `?renderer=webgl` or `?renderer=webgpu`. Example: `/?mock&renderer=webgl#page=mixer`.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::web::{CanvasFontFallback, WebBackendPreference, WebPlatform};
use gpui_kit::{Application, ApplicationHandle, WindowOptions};

use crate::backend::Backend;
use crate::backend::mock::MockBackend;
use crate::backend::web::WebBackend;
use crate::platform;
use crate::route::Route;

thread_local! {
    /// The running app; dropping the handle would end it.
    static APP: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

pub fn start() {
    gpui_kit::platform::web_init();
    // Debug builds would write every step of the shader compiler, for half a minute.
    log::set_max_level(log::LevelFilter::Info);
    let location = web_sys::window().expect("runs in a page").location();
    let search = location.search().unwrap_or_default();
    let has = |option: &str| {
        search
            .trim_start_matches('?')
            .split('&')
            .any(|o| o == option)
    };
    // Unless told otherwise: WebGPU, then WebGL2.
    let renderer = if has("renderer=webgl") {
        WebBackendPreference::WebGl
    } else if has("renderer=webgpu") {
        WebBackendPreference::WebGpu
    } else {
        WebBackendPreference::Auto
    };
    // `false`: single-threaded, which stable Rust can build. The browser draws the
    // characters the bundled fonts lack.
    let platform = Rc::new(WebPlatform::new_with_backend_and_font_fallback(
        false,
        renderer,
        CanvasFontFallback::EmojiAndCjk,
    ));
    let backend: Rc<dyn Backend> = if has("mock") {
        Rc::new(MockBackend::demo())
    } else {
        Rc::new(WebBackend::connect(&location))
    };
    let route = platform::location().and_then(|address| Route::parse(&address));
    let route = route.unwrap_or_default();
    let app = Application::with_platform(platform)
        .with_assets(crate::assets::Assets)
        .run_embedded(move |cx| crate::launch(backend, route, WindowOptions::default(), cx));
    APP.with(|slot| *slot.borrow_mut() = Some(app));
}
