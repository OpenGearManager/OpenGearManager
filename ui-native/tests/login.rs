// SPDX-License-Identifier: MIT
//! A session that ends in the browser. The form is in the page around the app
//! (`web/start.js`); here is what the app does meanwhile.

mod common;

use std::cell::Cell;
use std::rc::Rc;

use common::TestApp;
use futures::channel::mpsc::UnboundedReceiver;
use futures::future::LocalBoxFuture;
use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, px, size};
use ogm_plugin_api::DeviceId;
use ogm_protocol::rpc::RpcError;
use ogm_ui::app::Shell;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::{Backend, Client, Update};
use ogm_ui::pages::PageKey;
use ogm_ui::route::Route;
use ogm_ui::state::AppState;
use serde_json::Value;

/// The mock, with a session that cannot be ended just now.
struct WithSession {
    mock: Rc<MockBackend>,
    log_outs: Rc<Cell<u32>>,
}

impl Backend for WithSession {
    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> LocalBoxFuture<'static, Result<Value, RpcError>> {
        self.mock.call(method, params)
    }

    fn updates(&self) -> UnboundedReceiver<Update> {
        self.mock.updates()
    }

    fn can_log_out(&self) -> bool {
        true
    }

    fn log_out(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        self.log_outs.set(self.log_outs.get() + 1);
        Box::pin(async { Err("Cannot reach the server.".to_owned()) })
    }
}

fn open(route: Route, cx: &mut TestAppContext) -> (TestApp, Rc<Cell<u32>>) {
    cx.update(ogm_ui::init);
    let mock = Rc::new(MockBackend::demo());
    let log_outs = Rc::default();
    let client = Client::new(Rc::new(WithSession {
        mock: mock.clone(),
        log_outs: Rc::clone(&log_outs),
    }));
    let mut made = None;
    let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
        let state = AppState::new(client, route, cx);
        let shell = cx.new(|cx| Shell::new(state.clone(), window, cx));
        made = Some((shell.clone(), state));
        Root::new(shell, window, cx)
    });
    cx.run_until_parked();
    let (shell, state) = made.unwrap();
    let window = window.into();
    let app = TestApp {
        mock,
        window,
        shell,
        state,
    };
    (app, log_outs)
}

#[gpui_kit::test]
fn a_session_that_ends_hides_the_page_but_keeps_it(cx: &mut TestAppContext) {
    let device = DeviceId::from_raw("dummy:virtual:DUMMY0000");
    let (app, _) = open(Route::device(device.clone()), cx);
    let page = PageKey::Device(device);
    let shown = |cx: &mut TestAppContext| app.shell.read_with(cx, |s, _| s.page().cloned());
    assert_eq!(shown(cx), Some(page.clone()));
    cx.update_window(app.window, |_, window, cx| {
        window.open_alert_dialog(cx, |dialog, _, _| dialog.title("Sure?"));
    })
    .unwrap();

    app.mock.lock(true);
    assert!(app.find("locked", cx).is_some());
    assert!(app.find("device-page", cx).is_none());
    assert!(app.find("log-out", cx).is_none());
    let dialog = cx.update_window(app.window, |_, window, cx| window.has_active_dialog(cx));
    assert!(!dialog.unwrap());
    assert_eq!(shown(cx), Some(page));

    app.mock.lock(false);
    assert!(app.find("locked", cx).is_none());
    assert!(app.find("device-page", cx).is_some());
}

#[gpui_kit::test]
fn logs_out_where_there_is_a_session(cx: &mut TestAppContext) {
    let (app, log_outs) = open(Route::Devices, cx);
    app.click("log-out", cx);
    assert_eq!(log_outs.get(), 1);
    // The native app has none.
    let app = common::open(MockBackend::demo(), Route::Devices, cx);
    assert!(app.find("log-out", cx).is_none());
}
