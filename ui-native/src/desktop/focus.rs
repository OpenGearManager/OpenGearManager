// SPDX-License-Identifier: MIT
//! Bringing the window to the front.
//!
//! On Wayland a program cannot take the focus by itself: it needs a token of the program the
//! user clicked in (a launcher, the tray). GPUI takes one only for its first window, so
//! [`with_token`] hands it to the compositor. Without a token the compositor may only mark the
//! window in the task bar.

use gpui_kit::Window;

pub fn to_front(window: &Window, token: Option<String>) {
    #[cfg(target_os = "linux")]
    if let Some(token) = token {
        match with_token(window, token) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => tracing::debug!("cannot use the activation token: {e}"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = token;
    window.activate_window();
}

/// `Ok(false)`: not a Wayland window.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)] // The pointers of GPUI's Wayland connection.
fn with_token(window: &Window, token: String) -> Result<bool, Box<dyn std::error::Error>> {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry::WlRegistry, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle, delegate_noop};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

    struct Nothing;
    impl Dispatch<WlRegistry, GlobalListContents> for Nothing {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as wayland_client::Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    delegate_noop!(Nothing: ignore XdgActivationV1);

    let display = HasDisplayHandle::display_handle(window)?;
    let surface = HasWindowHandle::window_handle(window)?;
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) =
        (display.as_raw(), surface.as_raw())
    else {
        return Ok(false);
    };
    // SAFETY: GPUI's display, which is open for as long as `window` is; both are only used in
    // this function. The connection made here does not close it, and has a queue of its own.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    // SAFETY: the surface of `window`, a `wl_surface` of that display.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) };
    let surface = WlSurface::from_id(&connection, id?)?;
    let (globals, queue) = registry_queue_init::<Nothing>(&connection)?;
    let activation: XdgActivationV1 = globals.bind(&queue.handle(), 1..=1, ())?;
    activation.activate(token, &surface);
    activation.destroy();
    connection.flush()?;
    Ok(true)
}
