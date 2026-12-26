// SPDX-License-Identifier: MIT
//! The window's content: navigation on the left, a header, and the page shown.

use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::sidebar::SidebarToggleButton;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, Context, Entity, FocusHandle, KeyBinding, MouseButton, NavigationDirection,
    SharedString, StyleRefinement, Task, TestSupportExt as _, Window, actions, div, px, relative,
};

use crate::APP_NAME;
use crate::disconnected::Disconnected;
use crate::nav::{FOLDED, Nav, WIDTH};
use crate::notice::notices;
use crate::pages::PageKey;
use crate::platform;
use crate::route::Route;
use crate::state::AppState;
use crate::store::Store;
use crate::ui::{Notice, muted, notify};

actions!(shell, [Back, Forward, ToggleSidebar]);

const CONTEXT: &str = "Shell";

/// In a narrower window the navigation starts folded, to leave room for the page.
const NARROW: f32 = 720.;

/// A little longer than the sidebar takes for it.
const FOLDING: Duration = Duration::from_millis(300);

/// The app's own shortcuts. In the browser these keys belong to the browser, whose back and
/// forward work too ([`platform::locations`]).
pub(crate) fn bind_keys(cx: &mut App) {
    // Else Tab goes on behind an open menu, which then has no key left to close it.
    cx.bind_keys(["tab", "shift-tab"].map(|key| KeyBinding::new(key, Cancel, Some("PopupMenu"))));
    if platform::HAS_HISTORY {
        return;
    }
    let sidebar = if cfg!(target_os = "macos") {
        "cmd-b"
    } else {
        "ctrl-b"
    };
    cx.bind_keys([
        KeyBinding::new("alt-left", Back, Some(CONTEXT)),
        KeyBinding::new("alt-right", Forward, Some(CONTEXT)),
        KeyBinding::new(sidebar, ToggleSidebar, Some(CONTEXT)),
    ]);
}

pub struct Shell {
    state: AppState,
    nav: Entity<Nav>,
    /// Over every page while there is no daemon; what the page shows is out of date then.
    disconnected: Entity<Disconnected>,
    /// The window is so narrow that the navigation is folded unless the user opens it.
    narrow: bool,
    /// While the navigation opens or folds, it changes with every frame.
    folding: Option<Task<()>>,
    /// The page shown, and what it was made for.
    page: Option<(PageKey, AnyView)>,
    /// The user must log in; the browser's page has a form for it. The page here stays, with
    /// what the user changed there, but nothing is shown.
    locked: bool,
    logging_out: Task<()>,
    /// The window's.
    title: SharedString,
    focus: FocusHandle,
    _addresses: Task<()>,
}

impl Shell {
    pub fn new(state: AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_in(&state.store, window, |this, _, window, cx| {
            this.update_page(window, cx);
            this.update_lock(window, cx);
            cx.notify();
        })
        .detach();
        let store = state.store.downgrade();
        let mut addresses = platform::locations();
        let addresses = cx.spawn(async move |_, cx| {
            while let Some(address) = addresses.next().await {
                let shown = store.update(cx, |store, cx| store.show_address(&address, cx));
                if shown.is_err() {
                    break;
                }
            }
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let nav = cx.new(|cx| Nav::new(&state, cx));
        let disconnected = cx.new(|cx| Disconnected::new(state.store.clone(), cx));
        let mut this = Self {
            state,
            nav,
            disconnected,
            narrow: false,
            folding: None,
            page: None,
            locked: false,
            logging_out: Task::ready(()),
            title: SharedString::default(),
            focus,
            _addresses: addresses,
        };
        this.fit(window, cx);
        cx.observe_window_bounds(window, Self::fit).detach();
        this.update_page(window, cx);
        this.update_lock(window, cx);
        this
    }

    fn update_lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locked = self.state.store.read(cx).is_locked();
        if locked && !self.locked {
            // They would stay in front, and what they show is for who is logged in.
            window.close_all_dialogs(cx);
            window.close_sheet(cx);
            notices(cx).update(cx, |list, cx| list.clear(cx));
        }
        self.locked = locked;
    }

    fn log_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let done = self.state.client(cx).log_out();
        self.logging_out = cx.spawn_in(window, async move |_, cx| {
            if let Err(e) = done.await {
                let _ = cx.update(|_, cx| {
                    notify(Notice::error(e), cx);
                });
            }
        });
    }

    /// What the page shown was made for.
    pub fn page(&self) -> Option<&PageKey> {
        self.page.as_ref().map(|(key, _)| key)
    }

    /// Makes another view if the route, or what is known about its device, asks for one.
    fn update_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let route_changed_page = |old: &PageKey, route: &Route| match (old, route) {
            (
                PageKey::Device(old) | PageKey::Manage(old) | PageKey::NoDevice(old),
                Route::Device { id, .. },
            ) => old != id,
            _ => true,
        };
        let title = self.page_title(cx);
        if title != self.title {
            window.set_window_title(&format!("{title} · {APP_NAME}"));
            self.title = title;
        }
        let store = self.state.store.read(cx);
        match PageKey::of(store) {
            Some(key) if self.page() == Some(&key) => {}
            Some(key) => {
                let view = key.open(&self.state, window, cx);
                self.page = Some((key, view));
                // What had the focus may be gone with the old page.
                self.focus.focus(window, cx);
            }
            None => {
                let route = store.route();
                if (self.page()).is_some_and(|old| route_changed_page(old, route)) {
                    self.page = None;
                }
            }
        }
    }

    fn page_title(&self, cx: &App) -> SharedString {
        let store = self.state.store.read(cx);
        match store.route() {
            Route::Devices => "Devices".into(),
            Route::Device { id, .. } => match store.device(id) {
                Some(d) => d.info.name.clone().into(),
                None => id.to_string().into(),
            },
            Route::Actions { .. } => "Actions".into(),
            Route::Mixer { .. } => "Mixer".into(),
            Route::Plugins => "Plugins".into(),
            Route::Status => "Status".into(),
            Route::Gallery { .. } => "Widgets".into(),
        }
    }

    /// Folds or opens the navigation when the window becomes narrow or wide.
    fn fit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let narrow = window.viewport_size().width < px(NARROW);
        if narrow != self.narrow {
            self.narrow = narrow;
            if self.nav.read(cx).collapsed != narrow {
                self.toggle_sidebar(cx);
            }
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.nav.update(cx, |nav, cx| {
            nav.collapsed = !nav.collapsed;
            cx.notify();
        });
        self.folding = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FOLDING).await;
            _ = this.update(cx, |this, cx| {
                this.folding = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn sidebar(&self, cx: &App) -> gpui_kit::AnyElement {
        if self.folding.is_some() {
            return self.nav.clone().into_any_element();
        }
        let width = if self.nav.read(cx).collapsed {
            FOLDED
        } else {
            WIDTH
        };
        let place = StyleRefinement::default().h_full().w(px(width));
        self.nav
            .clone()
            .cached(place.flex_shrink_0())
            .into_any_element()
    }

    /// The bar over the page, which keeps the place for messages.
    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let messages = notices(cx);
        let toggle = SidebarToggleButton::new()
            .collapsed(self.nav.read(cx).collapsed)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)));
        h_flex()
            .h_12()
            .flex_shrink_0()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(toggle)
            .child(
                muted(self.title.clone(), cx)
                    .min_w_0()
                    .max_w(relative(0.4))
                    .truncate(),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .py_1()
                    .justify_end()
                    .child(messages),
            )
            .when(self.state.client(cx).can_log_out(), |this| {
                this.child(
                    Button::new("log-out")
                        .ghost()
                        .small()
                        .flex_shrink_0()
                        .label("Log out")
                        .on_click(cx.listener(|this, _, window, cx| this.log_out(window, cx))),
                )
            })
    }

    fn go(&self, way: fn(&mut Store, &mut Context<Store>), cx: &mut Context<Self>) {
        self.state.store.update(cx, way);
    }

    fn content(&self) -> gpui_kit::AnyElement {
        match &self.page {
            Some((_, view)) => view.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.locked {
            let empty = div().id("locked").test_support().size_full();
            return empty.bg(cx.theme().background).into_any_element();
        }
        let back = MouseButton::Navigate(NavigationDirection::Back);
        let forward = MouseButton::Navigate(NavigationDirection::Forward);
        h_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Back, _, cx| this.go(Store::go_back, cx)))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.go(Store::go_forward, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.toggle_sidebar(cx);
            }))
            .on_mouse_down(
                back,
                cx.listener(|this, _, _, cx| this.go(Store::go_back, cx)),
            )
            .on_mouse_down(
                forward,
                cx.listener(|this, _, _, cx| this.go(Store::go_forward, cx)),
            )
            .size_full()
            .items_start()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.sidebar(cx))
            .child(
                v_flex()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .child(self.header(cx))
                    .child(self.disconnected.clone())
                    .child(self.content()),
            )
            .into_any_element()
    }
}
