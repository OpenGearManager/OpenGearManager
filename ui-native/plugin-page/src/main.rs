// SPDX-License-Identifier: MIT
//! `ogm-plugin-page`: one settings page of a plugin in a
//! window of its own. The desktop app starts it; it is of no use by itself.
//!
//! Standard input has one JSON object per line. The first is the [`Request`]; it can hold
//! passwords of the plugin's services, so it is not an argument, which others could read. Any
//! line after that brings the window to the front, and the end of the input closes it. The
//! program writes the line `ready` once the page is loaded.
//!
//! The page may load the files of its plugin's folder and what is on the network. It has no
//! way to the app: it speaks with its plugin over the WebSocket the request's script opens.

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod serve;

use std::io::BufRead as _;
use std::path::PathBuf;
use std::process::ExitCode;

use serde::Deserialize;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Window, WindowBuilder};
use wry::{NewWindowOpener, NewWindowResponse, PageLoadEvent, WebViewBuilder};

use serve::{Pages, SCHEME, address};

#[derive(Deserialize)]
struct Request {
    title: String,
    /// The app's id, for the window's icon and group in the task bar.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    app_id: String,
    /// The plugin's folder; the page gets no other files.
    root: PathBuf,
    /// The page in it.
    entry: String,
    /// Script that connects the page with its plugin.
    bootstrap: String,
}

enum Order {
    ToFront,
    Close,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    read.map_err(|e| format!("cannot read the request: {e}"))?;
    let request: Request = serde_json::from_str(&line)
        .map_err(|e| format!("bad request: {e}; the desktop app starts this program"))?;
    let pages = Pages::new(&request.root, &request.bootstrap)?;
    if !pages.has(&request.entry) {
        return Err(format!("the plugin has no page `{}`", request.entry));
    }

    // What the compositor knows the window's program by.
    #[cfg(target_os = "linux")]
    gtk::glib::set_prgname(Some(&request.app_id));
    let events = EventLoopBuilder::<Order>::with_user_event().build();
    let orders = events.create_proxy();
    #[cfg(target_os = "linux")]
    let closed = events.create_proxy();
    std::thread::spawn(move || {
        for _ in std::io::stdin().lock().lines().map_while(Result::ok) {
            let _ = orders.send_event(Order::ToFront);
        }
        let _ = orders.send_event(Order::Close);
    });

    let window = WindowBuilder::new()
        .with_title(&request.title)
        .with_inner_size(LogicalSize::new(520.0, 680.0))
        .with_min_inner_size(LogicalSize::new(320.0, 240.0))
        .build(&events)
        .map_err(|e| format!("cannot open a window: {e}"))?;
    let view = restricted(WebViewBuilder::new())
        // Nothing is kept between two windows: the plugin keeps the settings.
        .with_incognito(true)
        .with_devtools(cfg!(debug_assertions))
        .with_custom_protocol(SCHEME.into(), move |_, request| {
            pages.answer(request.uri().path())
        })
        .with_on_page_load_handler(|event, _| {
            if let PageLoadEvent::Finished = event {
                println!("ready");
            }
        })
        .with_url(address(&request.entry));
    let error = |e| format!("cannot open a web view: {e}");
    #[cfg(target_os = "linux")]
    let _view = {
        use gtk::prelude::ContainerExt as _;
        use tao::platform::unix::WindowExtUnix as _;
        use wry::WebViewBuilderExtUnix as _;
        // Not `build`, which knows no Wayland.
        let area = window.default_vbox().ok_or("the window has no content")?;
        // `window.close()` in the page takes the view out of the window.
        area.connect_remove(move |_, _| {
            let _ = closed.send_event(Order::Close);
        });
        view.build_gtk(area).map_err(error)?
    };
    #[cfg(not(target_os = "linux"))]
    let _view = view.build(&window).map_err(error)?;

    events.run(move |event, _, flow| {
        *flow = match event {
            Event::UserEvent(Order::Close)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => ControlFlow::Exit,
            _ => ControlFlow::Wait,
        };
        if let Event::UserEvent(Order::ToFront) = event {
            to_front(&window);
        }
    })
}

fn to_front(window: &Window) {
    window.set_minimized(false);
    // On Wayland the compositor raises no window that asks for it, only new ones.
    #[cfg(target_os = "linux")]
    {
        use gtk::gdk::prelude::DisplayExtManual as _;
        use gtk::prelude::{GtkWindowExt as _, WidgetExt as _};
        use tao::platform::unix::WindowExtUnix as _;
        let gtk_window = window.gtk_window();
        if gtk_window.display().backend().is_wayland() && !gtk_window.is_active() {
            gtk_window.hide();
            gtk_window.show();
        }
    }
    window.set_focus();
}

/// What holds for the page and for windows it opens.
fn restricted(view: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    // These pages are made for a dark background and often set none.
    view.with_background_color((0x2d, 0x2d, 0x2d, 0xff))
        .with_navigation_handler(|url| may_open(&url))
        .with_new_window_req_handler(|url, features| {
            if is_own(&url) {
                return own_window(&features.opener);
            }
            open_in_browser(&url);
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|_, _| false)
}

/// A window for another page of the plugin, which speaks with the one that opened it.
#[cfg(target_os = "linux")]
fn own_window(opener: &NewWindowOpener) -> NewWindowResponse {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gtk::prelude::*;
    use wry::{WebViewBuilderExtUnix as _, WebViewExtUnix as _};

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_default_size(520, 680);
    let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
    window.add(&area);
    let titled = window.clone();
    let view = restricted(WebViewBuilder::new())
        .with_related_view(opener.webview.clone())
        .with_document_title_changed_handler(move |title| titled.set_title(&title))
        .build_gtk(&area);
    match view {
        Ok(view) => {
            let webview = view.webview();
            // `window.close()` takes the view out of the window.
            let emptied = window.clone();
            area.connect_remove(move |_, _| emptied.close());
            // It must live as long as the window.
            let view = Rc::new(RefCell::new(Some(view)));
            window.connect_destroy(move |_| drop(view.take()));
            window.show_all();
            NewWindowResponse::Create { webview }
        }
        Err(e) => {
            eprintln!("cannot open a window: {e}");
            NewWindowResponse::Deny
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn own_window(_: &NewWindowOpener) -> NewWindowResponse {
    NewWindowResponse::Allow
}

fn scheme(url: &str) -> String {
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    scheme.to_ascii_lowercase()
}

/// A page of the plugin itself.
fn is_own(url: &str) -> bool {
    // Windows has no schemes of an app's own: `wry` uses a host there.
    scheme(url) == SCHEME || url.starts_with(&format!("http://{SCHEME}.localhost/"))
}

/// Not files, and nothing that starts other programs.
fn may_open(url: &str) -> bool {
    is_own(url) || ["http", "https", "about", "data", "blob"].contains(&scheme(url).as_str())
}

/// Links and logins that ask for a window: with an address bar, and where the user is logged
/// in. Only web pages.
fn open_in_browser(url: &str) {
    if !["http", "https"].contains(&scheme(url).as_str()) {
        return;
    }
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut command = std::process::Command::new("xdg-open");
    // Our own output is the app's.
    command.arg(url).stdout(std::process::Stdio::null());
    match command.spawn() {
        // Waited for, so that none stay behind as zombies.
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => eprintln!("cannot open the browser: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_pages_and_its_own() {
        assert!(is_own("ogmweb://localhost/ui/a.html"));
        assert!(!is_own("https://example.org/ogmweb://localhost/"));
        for good in ["ogmweb://localhost/a", "HTTPS://example.org", "about:blank"] {
            assert!(may_open(good), "{good}");
        }
        for bad in ["file:///etc/passwd", "steam://run/1", "javascript:x()", ""] {
            assert!(!may_open(bad), "{bad}");
        }
    }

    #[test]
    fn reads_a_request() {
        let text = r#"{"title": "T", "app_id": "a", "root": "/x", "entry": "ui/a.html", "bootstrap": "go()"}"#;
        let request: Request = serde_json::from_str(text).unwrap();
        assert_eq!(request.root, PathBuf::from("/x"));
        assert!(serde_json::from_str::<Request>("{}").is_err());
    }
}
