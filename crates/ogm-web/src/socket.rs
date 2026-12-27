// SPDX-License-Identifier: MIT
//! One browser's WebSocket and its connection to the daemon.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use futures_util::{SinkExt, StreamExt};
use ogm_platform::Endpoint;
use ogm_protocol::api::{ApiClient, ApiServer, Caller};
use ogm_protocol::rpc::{Codec, Handler, MAX_MESSAGE, Params, Peer, Reply, RpcError};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// The code a WebSocket is closed with when its session ended.
pub const SESSION_ENDED: u16 = 4401;

/// What may wait for a slow browser: the largest message twice.
const MAX_QUEUED: usize = 2 * MAX_MESSAGE;

/// Why a connection is over, for the UI to show.
type End = (u16, &'static str);

/// Calls the mixer's page makes many times a second, which only read.
const QUIET: (&str, [&str; 3]) = ("mixer", ["get", "levels", "status"]);

/// What the service that installs plugins is asked without changing anything.
const LOOKS: (&str, [&str; 3]) = (ogm_store_api::SERVICE, ["state", "check", "inspect"]);

/// The same line is not logged again for this long: a slider makes 30 changes a second.
const LOG_AGAIN: Duration = Duration::from_secs(10);

/// The daemon's API for a browser with a session: everything, with a line in the log for
/// what changes something or may run code.
struct Logged {
    server: Arc<ApiServer>,
    client: Client,
    last: Mutex<HashMap<String, Instant>>,
    /// Cancelled when the browser or its session is gone.
    gone: CancellationToken,
}

/// Who it is, for the log: the browser, as a proxy says, and who really connected.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Client {
    pub client: IpAddr,
    pub peer: IpAddr,
}

/// What to log of a call: what it is about, and never the values, which can hold secrets.
/// `None`: it only reads.
fn describe(method: &str, params: &Value) -> Option<String> {
    // The browser's own words: no line ends, and not endless.
    let word = |name: &str| {
        let text = params[name].as_str().unwrap_or("?");
        let text: String = text.chars().take(80).collect();
        text.escape_debug().to_string()
    };
    match method {
        "extension.call" if params["extension"] == LOOKS.0 => {
            let looks = params["method"].as_str();
            if looks.is_some_and(|m| LOOKS.1.contains(&m)) {
                return None;
            }
            // Installing is letting code run: also which, and from where.
            let mut line = format!("{method} {} {}", word("extension"), word("method"));
            let p = &params["params"];
            let of_install = ["listed", "repository", "file"].map(|kind| &p[kind]);
            for part in of_install.into_iter().chain([p]) {
                for key in ["id", "repository", "path"] {
                    if let Some(text) = part[key].as_str() {
                        let text: String = text.chars().take(200).collect();
                        line += &format!(" {}", text.escape_debug());
                    }
                }
            }
            Some(line)
        }
        "extension.call" => {
            let quiet = params["extension"] == QUIET.0
                && params["method"]
                    .as_str()
                    .is_some_and(|m| QUIET.1.contains(&m));
            (!quiet).then(|| format!("{method} {} {}", word("extension"), word("method")))
        }
        "device.action" => Some(format!("{method} {} {}", word("device"), word("action"))),
        "device.set" | "device.manage" | "actions.page" => {
            Some(format!("{method} {}", word("device")))
        }
        "actions.set" | "config.reload" | "agent.register" => Some(method.to_owned()),
        _ => None,
    }
}

impl Logged {
    fn log(&self, line: String) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        last.retain(|_, then| now.duration_since(*then) < LOG_AGAIN);
        if let Entry::Vacant(entry) = last.entry(line) {
            let Client { client, peer } = self.client;
            tracing::info!(%client, %peer, "{}", entry.key());
            entry.insert(now);
        }
    }
}

#[async_trait::async_trait]
impl Handler for Logged {
    async fn request(&self, peer: &Peer, method: &str, params: Params) -> Result<Reply, RpcError> {
        let params = params.into_value()?;
        if let Some(line) = describe(method, &params) {
            self.log(line);
        }
        tokio::select! {
            biased;
            () = self.gone.cancelled() => Err(RpcError::closed()),
            answer = self.server.request(peer, method, params.into()) => answer,
        }
    }
}

/// Until the browser, the daemon or the session is gone.
pub(crate) async fn run(
    mut socket: WebSocket,
    daemon: &Endpoint,
    client: Client,
    session: CancellationToken,
) {
    tracing::debug!(client = %client.client, "browser connected");
    // Calls that still run then end too. What the daemon already got, it finishes.
    let gone = session.child_token();
    let _end = gone.clone().drop_guard();
    // From outside, so that a browser that does not read cannot outlive its session.
    let end = tokio::select! {
        end = pump(&mut socket, daemon, client, gone.clone()) => end,
        () = session.cancelled() => Some((SESSION_ENDED, "The session ended.")),
    };
    gone.cancel();
    if let Some((code, reason)) = end {
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        let close = socket.send(Message::Close(Some(frame)));
        let _ = tokio::time::timeout(Duration::from_secs(2), close).await;
    }
    tracing::debug!(client = %client.client, "browser disconnected");
}

async fn pump(
    socket: &mut WebSocket,
    daemon: &Endpoint,
    client: Client,
    gone: CancellationToken,
) -> Option<End> {
    let daemon = match ogm_platform::connect(daemon).await {
        Ok((r, w)) => Arc::new(ApiClient::connect(r, w)),
        Err(e) => {
            tracing::warn!(endpoint = %daemon, "cannot connect to the daemon: {e}");
            return Some((close_code::AGAIN, "The daemon is not running."));
        }
    };
    let handler = Arc::new(Logged {
        server: ApiServer::for_caller(daemon.clone(), Caller::owner(), None),
        client,
        last: Mutex::default(),
        gone,
    });
    let (tx, mut outgoing) = mpsc::unbounded_channel::<Vec<u8>>();
    let queued = Arc::new(AtomicUsize::new(0));
    let too_slow = CancellationToken::new();
    let send = {
        let (queued, too_slow) = (queued.clone(), too_slow.clone());
        move |message: Vec<u8>| {
            if queued.fetch_add(message.len(), Ordering::Relaxed) > MAX_QUEUED {
                too_slow.cancel();
                return false;
            }
            tx.send(message).is_ok()
        }
    };
    let (_peer, incoming) = Peer::start_messages(Codec::Json, send, handler);
    let (mut sink, mut stream) = socket.split();
    let forward = async {
        while let Some(message) = outgoing.recv().await {
            let size = message.len();
            let Ok(text) = String::from_utf8(message) else {
                break;
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
            queued.fetch_sub(size, Ordering::Relaxed);
        }
    };
    let receive = async {
        loop {
            match stream.next().await {
                Some(Ok(Message::Text(text))) => incoming.push(text.as_bytes().to_vec()),
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                // Pings are answered by the library; the protocol has no binary messages.
                Some(Ok(_)) => {}
            }
        }
    };
    // Dropping `incoming` ends the connection's calls in the queue; `gone` those that run.
    tokio::select! {
        () = forward => None,
        () = receive => None,
        () = too_slow.cancelled() => Some((close_code::AGAIN, "The connection is too slow.")),
        () = daemon.peer().closed() => Some((close_code::AGAIN, "The daemon stopped.")),
    }
}

#[cfg(test)]
mod tests {
    use ogm_protocol::api::Api;
    use serde_json::json;

    use super::*;

    #[test]
    fn the_log_says_what_but_not_with_what() {
        let line = |method, params| describe(method, &params);
        let call = |extension: &str, method: &str| {
            let params = json!({"extension": extension, "method": method, "params": "secret"});
            line("extension.call", params)
        };
        let install = call("weather", "kit.install");
        let expected = "extension.call weather kit.install";
        assert_eq!(install.as_deref(), Some(expected));
        for quiet in ["get", "levels", "status"] {
            assert_eq!(call("mixer", quiet), None);
            assert!(call("other", quiet).is_some());
        }
        assert!(call("mixer", "set").is_some());
        let store = |method: &str, params: Value| {
            let call = json!({"extension": "ogm.plugins", "method": method, "params": params});
            line("extension.call", call)
        };
        for quiet in ["state", "check", "inspect"] {
            assert_eq!(store(quiet, json!({"repository": "x"})), None);
        }
        for (method, params, expected) in [
            ("install", json!({"listed": {"id": "lamp"}}), "install lamp"),
            (
                "install",
                json!({"repository": {"repository": "https://x.example/a\nb", "trust": "t"}}),
                "install https://x.example/a\\nb",
            ),
            (
                "install",
                json!({"file": {"path": "/tmp/x.so"}}),
                "install /tmp/x.so",
            ),
            ("remove", json!({"id": "lamp"}), "remove lamp"),
            ("restart", Value::Null, "restart"),
            ("new", json!(7), "new"),
        ] {
            let expected = format!("extension.call ogm.plugins {expected}");
            assert_eq!(store(method, params), Some(expected));
        }
        let set = json!({"device": "a:b:c", "values": {"token": "secret"}});
        let set = line("device.set", set);
        assert_eq!(set.as_deref(), Some("device.set a:b:c"));
        let action = json!({"device": "a:b:c", "action": "reset", "args": "secret"});
        let action = line("device.action", action);
        assert_eq!(action.as_deref(), Some("device.action a:b:c reset"));
        for method in ["actions.set", "device.manage"] {
            let text = line(method, json!({"document": "secret"})).unwrap();
            assert!(!text.contains("secret"));
        }
        for method in ["status", "devices.list", "device.get", "device.state"] {
            assert_eq!(line(method, Value::Null), None);
        }
        // No lines of the browser's own.
        let forged = call("x\nINFO logged in", &"y".repeat(500)).unwrap();
        assert!(!forged.contains('\n') && forged.len() < 200);
    }

    /// A daemon that never answers.
    #[tokio::test]
    async fn calls_end_with_the_session() {
        let (ours, theirs) = tokio::io::duplex(4096);
        let (r, w) = tokio::io::split(ours);
        let api: Arc<dyn Api> = Arc::new(ApiClient::connect(r, w));
        let gone = CancellationToken::new();
        let handler = Logged {
            server: ApiServer::for_caller(api, Caller::owner(), None),
            client: Client {
                client: [127, 0, 0, 1].into(),
                peer: [127, 0, 0, 1].into(),
            },
            last: Mutex::default(),
            gone: gone.clone(),
        };
        let (peer, _incoming) = Peer::start_messages(
            Codec::Json,
            |_| true,
            Arc::new(ogm_protocol::rpc::NoHandler),
        );
        let call = handler.request(&peer, "status", Value::Null.into());
        tokio::pin!(call);
        let wait = tokio::time::timeout(Duration::from_millis(50), &mut call).await;
        assert!(wait.is_err());
        gone.cancel();
        let answer = tokio::time::timeout(Duration::from_secs(5), call).await;
        assert!(answer.unwrap().is_err());
        drop(theirs);
    }
}
