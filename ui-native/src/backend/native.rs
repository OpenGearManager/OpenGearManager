// SPDX-License-Identifier: MIT
//! The daemon's local socket or named pipe, on a tokio runtime of its own.
//!
//! Unlike the Tauri app this does not start a core in the process when no daemon runs, but
//! offers to start the service.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use ogm_platform::{Endpoint, Paths, Scope};
use ogm_protocol::api::{Api, ApiClient, dispatch};
use ogm_protocol::rpc::RpcError;
use serde_json::Value;

use super::{Backend, Connection, Update};
use crate::desktop::agent::{self, NewAgent};
use crate::desktop::service;

const RETRY: Duration = Duration::from_secs(2);

/// The API of the current connection, if there is one.
type Current = Arc<Mutex<Option<Arc<dyn Api>>>>;

pub struct NativeBackend {
    runtime: tokio::runtime::Runtime,
    current: Current,
    updates: Mutex<Option<UnboundedReceiver<Update>>>,
}

impl NativeBackend {
    /// Connect to the default daemon endpoint (`OGM_SOCKET` overrides it).
    pub fn start() -> io::Result<Self> {
        let scope = Scope::default_daemon();
        let endpoint = Endpoint::default_for(scope, &Paths::new(scope)?);
        Self::connect(endpoint, agent::for_this_system())
    }

    /// `agent`: offers the daemon to act as its desktop agent.
    pub fn connect(endpoint: Endpoint, agent: Option<NewAgent>) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("ogm-client")
            .enable_all()
            .build()?;
        let (tx, rx) = unbounded();
        let current = Current::default();
        runtime.spawn(connection_loop(endpoint, agent, current.clone(), tx));
        Ok(Self {
            runtime,
            current,
            updates: Mutex::new(Some(rx)),
        })
    }
}

fn set(current: &Current, api: Option<Arc<dyn Api>>) {
    *current.lock().unwrap_or_else(|e| e.into_inner()) = api;
}

/// Connect, forward events, reconnect when the daemon goes away; ends with the UI.
async fn connection_loop(
    endpoint: Endpoint,
    agent: Option<NewAgent>,
    current: Current,
    tx: UnboundedSender<Update>,
) {
    while !tx.is_closed() {
        let lost = match session(&endpoint, agent, &current, &tx).await {
            Ok(()) => "The connection to the daemon was lost.".to_owned(),
            Err(e) => e,
        };
        set(&current, None);
        tracing::debug!(%endpoint, "disconnected: {lost}");
        let _ = tx.unbounded_send(Update::Connection(Connection::Disconnected(lost)));
        tokio::time::sleep(RETRY).await;
    }
}

async fn session(
    endpoint: &Endpoint,
    agent: Option<NewAgent>,
    current: &Current,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    let (r, w) = ogm_platform::connect(endpoint)
        .await
        .map_err(|e| no_daemon(endpoint, &e))?;
    let client = Arc::new(ApiClient::connect(r, w));
    // A daemon that reaches the desktop itself declines; that is fine.
    if let Some(agent) = agent
        && let Err(e) = client.register_agent(agent()).await
    {
        tracing::debug!("not acting as desktop agent: {}", e.message);
    }
    // Subscribed first: nothing is missed between this and the store's first read.
    let mut events = client.subscribe().await.map_err(|e| e.message)?;
    set(current, Some(client.clone()));
    tracing::info!(%endpoint, "connected");
    let _ = tx.unbounded_send(Update::Connection(Connection::Daemon(endpoint.to_string())));
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { return Ok(()) };
                if tx.unbounded_send(Update::Event(event)).is_err() {
                    return Ok(());
                }
            }
            // The client keeps the event channel open, so its end is not the signal.
            _ = client.peer().closed() => return Ok(()),
        }
    }
}

fn no_daemon(endpoint: &Endpoint, e: &io::Error) -> String {
    let text = format!("No daemon at {endpoint}: {e}.");
    if service::can_start() {
        text
    } else {
        format!("{text} {}", service::hint())
    }
}

impl Backend for NativeBackend {
    fn call(
        &self,
        method: &str,
        params: Value,
    ) -> LocalBoxFuture<'static, Result<Value, RpcError>> {
        let api = self
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let method = method.to_owned();
        let (tx, rx) = oneshot::channel();
        // On the runtime: an `Api` may be a core in this process, which needs one.
        self.runtime.spawn(async move {
            let result = match api {
                Some(api) => dispatch(api.as_ref(), &method, params).await,
                None => Err(RpcError::closed()),
            };
            let _ = tx.send(result);
        });
        async move { rx.await.unwrap_or_else(|_| Err(RpcError::closed())) }.boxed_local()
    }

    fn can_start_service(&self) -> bool {
        service::can_start()
    }

    fn start_service(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        self.runtime.spawn_blocking(move || {
            let _ = tx.send(service::start());
        });
        let ended = |_| Err("The app is closing.".to_owned());
        async move { rx.await.unwrap_or_else(ended) }.boxed_local()
    }

    fn updates(&self) -> UnboundedReceiver<Update> {
        self.updates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_else(|| unbounded().1)
    }
}
