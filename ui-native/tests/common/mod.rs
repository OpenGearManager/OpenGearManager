// SPDX-License-Identifier: MIT
//! The app in one of GPUI's headless test windows, over the mock backend.
#![allow(dead_code)] // Every test file uses a part of it.

use std::rc::Rc;

use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, ElementId, Entity, TestAppContext, px, size};
use ogm_ui::app::Shell;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::{Backend as _, Client};
use ogm_ui::route::Route;
use ogm_ui::state::AppState;

pub struct TestApp {
    pub mock: Rc<MockBackend>,
    pub window: AnyWindowHandle,
    pub shell: Entity<Shell>,
    pub state: AppState,
}

/// The app on `route`, 1000 × 700, with everything loaded.
pub fn open(mock: MockBackend, route: Route, cx: &mut TestAppContext) -> TestApp {
    cx.update(ogm_ui::init);
    let mock = Rc::new(mock);
    cx.update(|cx| mock.clone().start_clock(cx));
    let client = Client::new(mock.clone());
    let mut made = None;
    let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
        let state = AppState::new(client, route, cx);
        let shell = cx.new(|cx| Shell::new(state.clone(), window, cx));
        made = Some((shell.clone(), state));
        Root::new(shell, window, cx)
    });
    cx.run_until_parked();
    let (shell, state) = made.expect("built");
    TestApp {
        mock,
        window: window.into(),
        shell,
        state,
    }
}

impl TestApp {
    /// An element with `.test_support()`, as it is now.
    pub fn find(
        &self,
        id: impl Into<ElementId>,
        cx: &mut TestAppContext,
    ) -> Option<ElementSnapshot> {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id)
        })
        .unwrap()
    }

    /// The accessible name of an element, if it is there and has one.
    pub fn label(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) -> Option<String> {
        self.find(id, cx)?.label().map(str::to_owned)
    }

    pub fn click(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    /// The short messages in the header now.
    pub fn messages(&self, cx: &mut TestAppContext) -> Vec<String> {
        cx.run_until_parked();
        cx.update(|cx| {
            let list = ogm_ui::notice::notices(cx).read(cx);
            list.all().map(|n| n.text.to_string()).collect()
        })
    }

    /// Presses a key: `enter`, `alt-left`.
    pub fn press(&self, key: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    pub fn navigate(&self, route: Route, cx: &mut TestAppContext) {
        cx.update(|cx| self.state.navigate(route, cx));
        cx.run_until_parked();
    }

    pub fn route(&self, cx: &TestAppContext) -> Route {
        self.state
            .store
            .read_with(cx, |store, _| store.route().clone())
    }
}
