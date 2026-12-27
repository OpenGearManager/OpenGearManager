// SPDX-License-Identifier: MIT
//! How the UI reaches a daemon. Pages use [`Client`]; what carries its calls is a
//! [`Backend`]: [`native`] (the daemon's local socket), `web` (a WebSocket to `ogm-web`)
//! or [`mock`] (recorded and made-up devices, for tests and for trying the UI).
//!
//! The futures and streams here belong to no runtime: they are awaited on GPUI's executor,
//! and need not be `Send` (browser objects are not).

pub mod client;
pub mod mixer;
pub mod mock;
#[cfg(not(target_family = "wasm"))]
pub mod native;
pub mod plugins;
#[cfg(target_family = "wasm")]
pub mod web;

use std::rc::Rc;

use futures::channel::mpsc::UnboundedReceiver;
use futures::future::LocalBoxFuture;
use gpui_kit::App;
use ogm_plugin_api::Event;
use ogm_protocol::rpc::RpcError;
use serde_json::Value;

pub use client::{Call, Client, errors_by_path};

/// What the UI is talking to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Connecting,
    /// Connected, with the address for display.
    Daemon(String),
    /// The mock backend: nothing here is real.
    Demo,
    /// Not connected, with the reason. The backend keeps trying.
    Disconnected(String),
}

impl Connection {
    pub fn is_ready(&self) -> bool {
        matches!(self, Connection::Daemon(_) | Connection::Demo)
    }
}

/// Something that happened on the connection, in order.
#[derive(Debug, Clone)]
pub enum Update {
    Connection(Connection),
    /// Whether the user must log in first (docs/GUI.md §6). Only in the browser, whose page has
    /// the form (`web/start.js`); nothing may show behind it.
    Locked(bool),
    Event(Event),
}

/// Carries calls of the client API (`ogm_protocol::api`) and delivers its events.
/// Implementations connect by themselves and reconnect when the daemon goes away.
pub trait Backend {
    /// One call. Fails with [`RpcError::closed`] while disconnected.
    fn call(&self, method: &str, params: Value)
    -> LocalBoxFuture<'static, Result<Value, RpcError>>;

    /// The connection's state now and every change of it, and the daemon's events. Taken
    /// once, by the [`Store`](crate::store::Store).
    fn updates(&self) -> UnboundedReceiver<Update>;

    /// Runs once the app does, for what needs time by itself. Only the mock does.
    fn start_clock(self: Rc<Self>, _: &App) {}

    /// There is a session that [`Backend::log_out`] ends.
    fn can_log_out(&self) -> bool {
        false
    }

    fn log_out(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// While there is no daemon, [`Backend::start_service`] can start it.
    fn can_start_service(&self) -> bool {
        false
    }

    /// The error is for the user.
    fn start_service(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}
