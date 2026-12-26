// SPDX-License-Identifier: MIT
//! What only the desktop app offers: starting the service, settings pages of plugins. Its tray,
//! single instance and agent have their tests in `src/desktop`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use common::{TestApp, open};
use futures::channel::mpsc::UnboundedReceiver;
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, TestAppContext, px, size};
use ogm_protocol::actions::Instance;
use ogm_protocol::rpc::RpcError;
use ogm_ui::app::Shell;
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::{Backend, Client, Connection, Update};
use ogm_ui::route::Route;
use ogm_ui::state::AppState;
use serde_json::{Value, json};

/// An action of the example plugin with a settings page.
const ACTION: &str = "example/volume";

type Answer = oneshot::Sender<Result<(), String>>;

/// The mock, with a service that starts when the test says so.
struct WithService {
    mock: Rc<MockBackend>,
    starts: Rc<RefCell<Vec<Answer>>>,
}

impl Backend for WithService {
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

    fn can_start_service(&self) -> bool {
        true
    }

    fn start_service(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        self.starts.borrow_mut().push(tx);
        Box::pin(async { rx.await.unwrap() })
    }
}

fn with_service(cx: &mut TestAppContext) -> (TestApp, Rc<RefCell<Vec<Answer>>>) {
    cx.update(ogm_ui::init);
    let mock = Rc::new(MockBackend::demo());
    let starts = Rc::default();
    let client = Client::new(Rc::new(WithService {
        mock: mock.clone(),
        starts: Rc::clone(&starts),
    }));
    let mut made = None;
    let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
        let state = AppState::new(client, Route::Devices, cx);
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
    (app, starts)
}

fn lost() -> Connection {
    Connection::Disconnected("No daemon.".into())
}

#[gpui_kit::test]
fn starts_the_service(cx: &mut TestAppContext) {
    let (app, starts) = with_service(cx);
    assert!(app.find("start-service", cx).is_none());
    app.mock.connection(lost());
    let result = |cx: &mut TestAppContext| app.label("start-result", cx).unwrap();
    assert!(app.find("not-connected", cx).is_some());

    app.click("start-service", cx);
    assert_eq!(result(cx), "Starting the service…");
    // Not twice.
    app.click("start-service", cx);
    assert_eq!(starts.borrow().len(), 1);
    let answer = starts.borrow_mut().pop().unwrap();
    answer.send(Err("The service is blocked.".into())).unwrap();
    assert_eq!(result(cx), "The service is blocked.");

    app.click("start-service", cx);
    let answer = starts.borrow_mut().pop().unwrap();
    answer.send(Ok(())).unwrap();
    assert_eq!(result(cx), "The service runs. Connecting…");
    app.mock.connection(Connection::Demo);
    assert!(app.find("not-connected", cx).is_none());

    // The next time starts anew.
    app.mock.connection(lost());
    assert!(result(cx).starts_with("The service `ogmd`"));
}

#[gpui_kit::test]
fn says_when_the_service_does_not_answer(cx: &mut TestAppContext) {
    let (app, starts) = with_service(cx);
    app.mock.connection(lost());
    cx.run_until_parked();
    app.click("start-service", cx);
    let answer = starts.borrow_mut().pop().unwrap();
    answer.send(Ok(())).unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(16));
    let result = app.label("start-result", cx).unwrap();
    assert!(result.contains("cannot reach it"), "{result}");
    app.click("start-service", cx);
    assert_eq!(starts.borrow().len(), 1);
}

#[gpui_kit::test]
fn offers_nothing_where_there_is_no_service(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::Devices, cx);
    app.mock.connection(lost());
    assert!(app.find("not-connected", cx).is_some());
    assert!(app.find("start-service", cx).is_none());
}

#[gpui_kit::test]
fn asks_the_plugin_for_an_actions_settings_page(cx: &mut TestAppContext) {
    let app = open(MockBackend::demo(), Route::actions(), cx);
    app.mock.change_actions(|doc| {
        let mut instance = Instance::new("emote", ACTION);
        instance.settings = json!({"channel": "x"});
        doc.instances.push(instance);
    });
    cx.simulate_window_resize(app.window, size(px(1280.), px(3000.)));
    cx.run_until_parked();
    app.click("instance-emote", cx);
    app.click("open-settings", cx);
    let calls = app.mock.calls("example/page");
    let params = json!({
        "instance": "emote", "action": ACTION, "settings": {"channel": "x"},
    });
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["params"], params);
    // The mock has none, and says so.
    assert_eq!(app.messages(cx), ["The mock has no plugin settings pages."]);
}
