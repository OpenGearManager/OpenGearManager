// SPDX-License-Identifier: MIT
//! A WebSocket to `ogm-web` (`crates/ogm-web`), which served this page: the same JSON-RPC
//! as on the daemon's socket, one message per text frame. The server wants a login first
//! ([`session`]); before every socket it is asked whether there is a session, as a refused
//! WebSocket does not say why. The page has the form for it (`web/start.js`), in HTML so that
//! password managers can fill it in.

mod session;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use futures::FutureExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use ogm_plugin_api::Event;
use ogm_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;
use web_sys::{CloseEvent, Location, MessageEvent, WebSocket};

use super::{Backend, Connection, Update};

const RETRY_MS: i32 = 2000;
/// Events of the window: this asks the page for a login, and the page says that it is done.
const LOG_IN: &str = "ogm:log-in";
const LOGGED_IN: &str = "ogm:logged-in";
/// `ogm_web::SESSION_ENDED`.
const SESSION_ENDED: u16 = 4401;

type Answer = Result<Value, RpcError>;

pub struct WebBackend(Rc<Shared>);

struct Shared {
    url: String,
    socket: RefCell<Option<Socket>>,
    /// The daemon answered on the current socket.
    ready: Cell<bool>,
    /// What was last told with [`Update::Locked`].
    locked: Cell<bool>,
    /// The last call of `start`; earlier ones stop.
    attempt: Cell<u64>,
    /// There was a session.
    was_in: Cell<bool>,
    next_id: Cell<u64>,
    pending: RefCell<HashMap<u64, oneshot::Sender<Answer>>>,
    tx: UnboundedSender<Update>,
    updates: RefCell<Option<UnboundedReceiver<Update>>>,
}

/// A WebSocket with its callbacks, which must live as long as it can call them.
struct Socket {
    ws: WebSocket,
    _open: Closure<dyn FnMut()>,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _close: Closure<dyn FnMut(CloseEvent)>,
}

/// A response, or a notification from the daemon.
#[derive(Deserialize)]
struct Message {
    id: Option<u64>,
    method: Option<String>,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    result: Value,
    error: Option<RpcError>,
}

impl WebBackend {
    /// Connect to `/ws` on the server the page came from.
    pub fn connect(location: &Location) -> Self {
        let secure = location.protocol().is_ok_and(|p| p == "https:");
        let host = location.host().unwrap_or_default();
        let (tx, rx) = unbounded();
        let shared = Rc::new(Shared {
            url: format!("{}://{host}/ws", if secure { "wss" } else { "ws" }),
            socket: RefCell::default(),
            ready: Cell::new(false),
            locked: Cell::new(false),
            attempt: Cell::new(0),
            was_in: Cell::new(false),
            next_id: Cell::new(1),
            pending: RefCell::default(),
            tx,
            updates: RefCell::new(Some(rx)),
        });
        shared.start();
        let this = shared.clone();
        let logged_in = Closure::<dyn FnMut()>::new(move || this.start());
        if let Some(window) = web_sys::window() {
            let callback = logged_in.as_ref().unchecked_ref();
            let _ = window.add_event_listener_with_callback(LOGGED_IN, callback);
        }
        // Listens as long as the page lives.
        logged_in.forget();
        Self(shared)
    }
}

impl Shared {
    /// Connects, if there is a session. Otherwise has the page ask for a login.
    fn start(self: &Rc<Self>) {
        let attempt = self.attempt.get() + 1;
        self.attempt.set(attempt);
        let this = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let state = session::is_logged_in().await;
            if this.attempt.get() != attempt {
                return;
            }
            match state {
                Ok(true) => {
                    this.was_in.set(true);
                    this.lock(false);
                    this.open();
                }
                Ok(false) => {
                    this.lock(true);
                    let event = web_sys::Event::new(LOG_IN);
                    if let (Some(window), Ok(event)) = (web_sys::window(), event) {
                        let _ = window.dispatch_event(&event);
                    }
                }
                Err(e) => {
                    this.update(Connection::Disconnected(e));
                    this.start_in(RETRY_MS);
                }
            }
        });
    }

    fn start_in(self: &Rc<Self>, ms: i32) {
        let (this, attempt) = (self.clone(), self.attempt.get());
        let retry = Closure::once_into_js(move || {
            if this.attempt.get() == attempt {
                this.start();
            }
        });
        if let Some(window) = web_sys::window() {
            let _ = window
                .set_timeout_with_callback_and_timeout_and_arguments_0(retry.unchecked_ref(), ms);
        }
    }

    fn lock(&self, locked: bool) {
        if self.locked.replace(locked) != locked {
            let _ = self.tx.unbounded_send(Update::Locked(locked));
        }
    }

    fn open(self: &Rc<Self>) {
        let ws = match WebSocket::new(&self.url) {
            Ok(ws) => ws,
            Err(e) => {
                self.update(Connection::Disconnected(format!("{e:?}")));
                return;
            }
        };
        let this = self.clone();
        let open = Closure::<dyn FnMut()>::new(move || this.opened());
        let this = self.clone();
        let message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if let Some(text) = e.data().as_string() {
                this.received(&text);
            }
        });
        let this = self.clone();
        let close = Closure::<dyn FnMut(CloseEvent)>::new(move |e: CloseEvent| {
            this.closed(e.code(), &e.reason());
        });
        ws.set_onopen(Some(open.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(message.as_ref().unchecked_ref()));
        // A failed connection also ends in `close`, so `error` adds nothing.
        ws.set_onclose(Some(close.as_ref().unchecked_ref()));
        *self.socket.borrow_mut() = Some(Socket {
            ws,
            _open: open,
            _message: message,
            _close: close,
        });
    }

    /// Subscribed first: nothing is missed between this and the store's first read.
    fn opened(self: &Rc<Self>) {
        let this = self.clone();
        let subscribed = self.send("events.subscribe", Value::Null);
        wasm_bindgen_futures::spawn_local(async move {
            if let Ok(Ok(_)) = subscribed.await {
                this.ready.set(true);
                this.update(Connection::Daemon(this.url.clone()));
            }
        });
    }

    fn received(&self, text: &str) {
        let Ok(m) = serde_json::from_str::<Message>(text) else {
            tracing::debug!("malformed message");
            return;
        };
        if m.method.as_deref() == Some("event") {
            // Unknown events come from a newer daemon.
            if let Ok(event) = serde_json::from_value::<Event>(m.params) {
                let _ = self.tx.unbounded_send(Update::Event(event));
            }
        } else if let Some(answer) = m.id.and_then(|id| self.pending.borrow_mut().remove(&id)) {
            let _ = answer.send(m.error.map_or(Ok(m.result), Err));
        }
    }

    fn closed(self: &Rc<Self>, code: u16, reason: &str) {
        self.ready.set(false);
        // Dropped senders end the waiting calls.
        self.pending.borrow_mut().clear();
        let reason = if reason.is_empty() {
            "The connection to the server was lost."
        } else {
            reason
        };
        self.update(Connection::Disconnected(reason.to_owned()));
        // Not here but later: `open` replaces the callback that is running now.
        self.start_in(if code == SESSION_ENDED { 0 } else { RETRY_MS });
    }

    fn update(&self, connection: Connection) {
        let _ = self.tx.unbounded_send(Update::Connection(connection));
    }

    fn send(&self, method: &str, params: Value) -> oneshot::Receiver<Answer> {
        let id = self.next_id.replace(self.next_id.get() + 1);
        let (tx, rx) = oneshot::channel();
        let text = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let sent = match &*self.socket.borrow() {
            Some(s) => s.ws.send_with_str(&text.to_string()).is_ok(),
            None => false,
        };
        if sent {
            self.pending.borrow_mut().insert(id, tx);
        }
        rx
    }
}

impl Backend for WebBackend {
    fn call(&self, method: &str, params: Value) -> LocalBoxFuture<'static, Answer> {
        if !self.0.ready.get() {
            return futures::future::ready(Err(RpcError::closed())).boxed_local();
        }
        let answer = self.0.send(method, params);
        async move { answer.await.unwrap_or_else(|_| Err(RpcError::closed())) }.boxed_local()
    }

    fn updates(&self) -> UnboundedReceiver<Update> {
        self.0
            .updates
            .borrow_mut()
            .take()
            .unwrap_or_else(|| unbounded().1)
    }

    fn can_log_out(&self) -> bool {
        self.0.was_in.get()
    }

    /// Loads the page anew: nothing of the session stays in it.
    fn log_out(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        async move {
            session::log_out().await?;
            if let Some(window) = web_sys::window() {
                let _ = window.location().reload();
            }
            Ok(())
        }
        .boxed_local()
    }
}
