// SPDX-License-Identifier: MIT
//! Parts of a desktop app the browser has no use for (docs/GUI.md §7.1 to §7.2). Not compiled
//! for the browser.
//!
//! - [`run`]: the app's start and end, and its window, which can be closed and come back.
//! - [`instance`]: one app per user. [`tray`]: its icon. [`focus`]: its window to the front.
//! - [`service`]: starts the daemon. [`agent`]: acts for a daemon that has no desktop.
//! - [`plugin_page`]: settings pages of plugins, in a program of their own.

pub mod agent;
mod focus;
pub mod instance;
pub mod plugin_page;
pub mod service;
pub mod tray;

use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Global, QuitMode, TitlebarOptions, WindowBounds, WindowOptions,
    px, size,
};

use crate::backend::Backend;
use crate::backend::mock::MockBackend;
use crate::backend::native::NativeBackend;
use crate::route::Route;
use crate::state::AppState;
use instance::{Instance, Show, Start};
use tray::Tray;

/// What the desktop knows the app by: the name of its `.desktop` file, for the window's icon.
pub const APP_ID: &str = "ogm-ui";
pub const TITLE: &str = "OpenGearManager";

/// A tray that starts with the session may be slower than the app.
const TRAY_WAIT: Duration = Duration::from_secs(15);

/// From outside the window: a second start, the tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Show(Show),
    Quit,
}

/// The command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Made-up devices and no daemon. Such an app is not the user's: it does not know of
    /// others and has no tray icon.
    pub mock: bool,
    /// Only the tray icon at first; closing the window brings the app back to it.
    pub hidden: bool,
    pub route: Option<Route>,
}

impl Options {
    pub const USAGE: &str = "usage: ogm-ui [--hidden] [--mock] ['#page=mixer']";

    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut options = Self::default();
        for arg in args {
            match (arg.as_str(), Route::parse(&arg)) {
                ("--mock", _) => options.mock = true,
                ("--hidden", _) => options.hidden = true,
                (_, Some(route)) => options.route = Some(route),
                _ => return Err(format!("unknown argument `{arg}`")),
            }
        }
        Ok(options)
    }
}

/// Runs the app until the user quits it.
pub fn run(options: Options) -> ExitCode {
    let (events, received) = unbounded();
    let mut instance = None;
    let mut tray = None;
    if !options.mock {
        // GPUI takes the token out of the environment for the first window, if there is one.
        let show = Show {
            route: options.route.as_ref().map(Route::to_string),
            token: activation_token(),
        };
        let show = (!options.hidden).then_some(show);
        let started = instance::endpoint()
            .and_then(|endpoint| instance::start(&endpoint, show.as_ref(), events.clone()));
        match started {
            Ok(Start::First(first)) => instance = Some(first),
            Ok(Start::Second) => return ExitCode::SUCCESS,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                eprintln!("cannot start: {e}");
                return ExitCode::FAILURE;
            }
            // Better two windows than none.
            Err(e) => tracing::warn!("cannot tell whether the app runs already: {e}"),
        }
        tray = Some(Tray::start(events));
    }
    let backend: Rc<dyn Backend> = if options.mock {
        Rc::new(MockBackend::demo())
    } else {
        match NativeBackend::start() {
            Ok(backend) => Rc::new(backend),
            Err(e) => {
                eprintln!("cannot start: {e}");
                return ExitCode::FAILURE;
            }
        }
    };
    gpui_kit::application()
        .with_assets(crate::assets::Assets)
        .run(move |cx| {
            let state = crate::start(backend, options.route.unwrap_or_default(), cx);
            cx.set_global(Desktop {
                state,
                window: None,
                opening: false,
                bounds: None,
                in_background: options.hidden && !options.mock,
                tray,
                _instance: instance,
            });
            start(options.hidden && !options.mock, received, cx);
        });
    ExitCode::SUCCESS
}

fn activation_token() -> Option<String> {
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    token.filter(|token| !token.is_empty())
}

/// The app without its window.
struct Desktop {
    state: AppState,
    window: Option<AnyWindowHandle>,
    /// It is on its way: it opens asynchronously.
    opening: bool,
    /// Where the window was when it was closed.
    bounds: Option<WindowBounds>,
    /// The app stays when its window is closed, as long as the tray can bring it back.
    in_background: bool,
    tray: Option<Tray>,
    _instance: Option<Instance>,
}

impl Global for Desktop {}

impl Desktop {
    fn has_icon(&self) -> bool {
        self.tray.as_ref().is_some_and(Tray::is_shown)
    }
}

fn start(hidden: bool, mut events: UnboundedReceiver<Event>, cx: &mut App) {
    // Decided below.
    cx.set_quit_mode(QuitMode::Explicit);
    cx.on_window_closed(|cx, id| {
        let desktop = cx.global_mut::<Desktop>();
        if desktop.window.is_some_and(|w| w.window_id() == id) {
            desktop.window = None;
            let stays = desktop.in_background && desktop.has_icon();
            if !stays {
                cx.quit();
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            cx.update(|cx| match event {
                Event::Show(request) => show(request, cx),
                Event::Quit => cx.quit(),
            });
        }
    })
    .detach();
    if !hidden {
        return show(Show::default(), cx);
    }
    // Without an icon nobody could reach the app.
    cx.spawn(async move |cx| {
        cx.background_executor().timer(TRAY_WAIT).await;
        cx.update(|cx| {
            let desktop = cx.global::<Desktop>();
            if !desktop.has_icon() && desktop.window.is_none() {
                show(Show::default(), cx);
            }
        });
    })
    .detach();
}

/// Brings the window to the front, on the route asked for; opens it if it was closed.
fn show(request: Show, cx: &mut App) {
    let route = request.route.as_deref().and_then(Route::parse);
    let desktop = cx.global_mut::<Desktop>();
    let state = desktop.state.clone();
    if let Some(route) = route {
        state.navigate(route, cx);
    }
    let desktop = cx.global_mut::<Desktop>();
    if let Some(window) = desktop.window {
        let token = request.token;
        let _ = window.update(cx, |_, window, _| focus::to_front(window, token));
        return;
    }
    if std::mem::replace(&mut desktop.opening, true) {
        return;
    }
    let bounds = desktop.bounds;
    let opened = crate::open_window(state, window_options(bounds, cx), cx);
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| {
            let desktop = cx.global_mut::<Desktop>();
            desktop.opening = false;
            match opened {
                Ok(window) => {
                    desktop.window = Some(window);
                    let _ = window.update(cx, |_, window, cx| {
                        window.on_window_should_close(cx, |window, cx| {
                            cx.global_mut::<Desktop>().bounds = Some(window.window_bounds());
                            true
                        });
                        // The first window takes GPUI's own token.
                        if request.token.is_some() {
                            focus::to_front(window, request.token);
                        }
                    });
                    cx.activate(true);
                }
                Err(e) => {
                    tracing::error!("cannot open the window: {e:#}");
                    if !(desktop.in_background && desktop.has_icon()) {
                        cx.quit();
                    }
                }
            }
        });
    })
    .detach();
}

/// The size and limits of the previous app's window.
fn window_options(bounds: Option<WindowBounds>, cx: &mut App) -> WindowOptions {
    let bounds = bounds.unwrap_or_else(|| {
        WindowBounds::Windowed(Bounds::centered(None, size(px(1200.), px(800.)), cx))
    });
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(760.), px(480.))),
        titlebar: Some(TitlebarOptions {
            title: Some(TITLE.into()),
            ..Default::default()
        }),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::parse(args.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn the_command_line() {
        assert_eq!(parse(&[]), Ok(Options::default()));
        let options = parse(&["--hidden", "#page=mixer"]).unwrap();
        assert!(options.hidden && !options.mock);
        assert_eq!(options.route, Some(Route::mixer()));
        assert!(parse(&["--mock"]).unwrap().mock);
        assert!(parse(&["--privileged"]).is_err());
        assert!(parse(&["#page=nowhere"]).is_err());
    }
}
