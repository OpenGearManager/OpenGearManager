// SPDX-License-Identifier: MIT
//! The bridge between a browser and the daemon: serves the UI's files and, at `/ws`, the
//! client API (`ogm_protocol::api`) as JSON-RPC, one message per WebSocket text frame.
//!
//! A program of its own rather than a part of `ogmd`: the daemon keeps running without an
//! HTTP server in it or a port open, and this is just another client of its socket. Every
//! WebSocket gets its own connection to the daemon, and they end together, so the browser
//! notices a daemon that went away and connects again.
//!
//! A browser that logged in may do everything, and actions run commands: **a session is a
//! shell as the daemon's user** (docs/GUI.md §6 has the threat model). So
//! - nothing but the UI's files is served without a session, also on this machine: any local
//!   user can connect to a port, unlike to the daemon's socket. Without a password, nobody
//!   gets a session ([`PasswordFile`]);
//! - requests must come from this machine or a trusted proxy and name a host of ours, and
//!   WebSockets and changes must come from a page of this server ([`Site`]): without that,
//!   any web page the user opens could use the API;
//! - there is no TLS here, so other addresses than loopback are for a reverse proxy only
//!   ([`check_listen`]).
//!
//! | Path | |
//! |---|---|
//! | `GET /api/session` | `{"state": "logged_in" \| "logged_out" \| "no_password"}` |
//! | `POST /api/login` | `{"password"}`; 204 and cookies, or 401, 409 (no password set), 429 with `Retry-After` |
//! | `POST /api/logout` | 204; ends the session and what it has open |
//! | `GET /ws` | the API; 401 without a session. Closed with [`SESSION_ENDED`] when it ends |
//! | others | the UI's files |

mod auth;
mod limits;
mod password;
mod private;
mod socket;
mod visit;

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::serve::Listener;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use ogm_platform::Endpoint;
use ogm_protocol::rpc::MAX_MESSAGE;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower_http::services::ServeDir;

use auth::{Auth, DEVICE_LIFETIME, Moment, Refused};
use limits::{Files, Timed};
pub use password::{MAX_BYTES, MIN_CHARS, PasswordFile};
pub use socket::SESSION_ENDED;
use visit::{Cookie, Refusal, Visit};
pub use visit::{PROXY_SECRET, ProxySecret, PublicUrl, Site};

#[derive(Debug, Clone)]
pub struct Options {
    /// The daemon.
    pub endpoint: Endpoint,
    /// Folder with the browser build (`ui-native/dist`).
    pub files: PathBuf,
    pub password: PasswordFile,
    /// A session ends this long after the login.
    pub session: Duration,
    pub site: Site,
    /// Listen on addresses that are not loopback.
    pub allow_remote: bool,
    pub timeouts: Timeouts,
}

#[derive(Debug, Clone)]
pub struct Timeouts {
    /// For the head of a request, also the next one on a connection, and the body of a login.
    pub read: Duration,
    /// The browser takes nothing of an answer or a message.
    pub write: Duration,
    /// A connection that is no WebSocket, whatever it does. Enough for the UI's files over a
    /// slow line; browsers open another one.
    pub connection: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            read: Duration::from_secs(10),
            write: Duration::from_secs(20),
            connection: Duration::from_secs(300),
        }
    }
}

/// Everybody together; one more is turned away.
const MAX_CONNECTIONS: usize = 256;
const MAX_SOCKETS: usize = 64;
/// How often a proxy that is not set up right is logged.
const WARN_AGAIN: Duration = Duration::from_secs(60);
/// How often sessions are looked at: the longest that a connection outlives its session.
const SWEEP: Duration = Duration::from_secs(2);
/// A password of [`MAX_BYTES`], written in the longest way JSON has.
const MAX_LOGIN: usize = 6 * MAX_BYTES + 64;

/// Whether to listen there with these options. A proxy needs its secret. Loopback always; other addresses if that was asked for, somebody
/// set a password, and there is a proxy for TLS.
pub fn check_listen(addr: SocketAddr, opts: &Options) -> io::Result<()> {
    let without_secret = !opts.site.proxies.is_empty() && opts.site.secret.is_none();
    if addr.ip().to_canonical().is_loopback() && !without_secret {
        return Ok(());
    }
    let problem = if without_secret {
        "--trusted-proxy needs a secret that the proxy sends along. Run: ogm-web proxy-secret"
            .to_owned()
    } else if !opts.allow_remote {
        "it is not a loopback address, and there is no TLS here. From another machine, use a \
         tunnel (ssh -L 7890:127.0.0.1:7890 <host>) or a reverse proxy on this machine. For a \
         proxy on another machine, add --allow-remote"
            .to_owned()
    } else if opts.site.public.is_empty() || opts.site.proxies.is_empty() {
        "only a reverse proxy may connect there, so --public-url and --trusted-proxy are needed"
            .to_owned()
    } else {
        match opts.password.read() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => "no password is set. Run: ogm-web set-password".to_owned(),
            Err(e) => e.to_string(),
        }
    };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("refusing to listen on {addr}: {problem}"),
    ))
}

struct Bridge {
    opts: Options,
    auth: Auth,
    sockets: Arc<Semaphore>,
    files: Arc<Files>,
    /// When a [`Refusal::Setup`] was last logged.
    warned: Mutex<Option<Instant>>,
}

/// The other end of the connection.
#[derive(Clone, Copy)]
struct PeerAddr(IpAddr);

/// Serve until this is dropped. Open connections go on until they end by themselves.
pub async fn serve(mut listener: TcpListener, opts: Options) -> io::Result<()> {
    check_listen(listener.local_addr()?, &opts)?;
    let bridge = Arc::new(Bridge {
        auth: Auth::new(opts.password.clone(), opts.session),
        opts,
        sockets: Arc::new(Semaphore::new(MAX_SOCKETS)),
        files: Arc::default(),
        warned: Mutex::default(),
    });
    if !bridge.auth.has_password() {
        tracing::warn!("no password is set, so nobody can log in. Run: ogm-web set-password");
    }
    let app = router(bridge.clone());
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut sweep = tokio::time::interval(SWEEP);
    loop {
        let (stream, peer) = tokio::select! {
            // axum's `accept` waits and tries again when it fails.
            accepted = Listener::accept(&mut listener) => accepted,
            _ = sweep.tick() => {
                bridge.auth.sweep(Moment::now());
                continue;
            }
        };
        // Before it takes a place.
        if !bridge.opts.site.may_connect(peer.ip()) {
            tracing::debug!(peer = %peer.ip(), "a stranger's connection");
            continue;
        }
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            tracing::debug!("too many connections");
            continue;
        };
        let _ = stream.set_nodelay(true);
        let app = app.clone().layer(Extension(PeerAddr(peer.ip())));
        let timeouts = bridge.opts.timeouts.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let stream = TokioIo::new(Timed::new(stream, timeouts.write));
            // WebSockets leave here once they are open; they have a limit of their own.
            let served = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(timeouts.read)
                .serve_connection(stream, TowerToHyperService::new(app))
                .with_upgrades();
            match tokio::time::timeout(timeouts.connection, served).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::debug!("connection ended: {e}"),
                Err(_) => tracing::debug!("connection ended: it took too long"),
            }
        });
    }
}

fn router(bridge: Arc<Bridge>) -> Router {
    let files = ServeDir::new(&bridge.opts.files).precompressed_gzip();
    Router::new()
        .route("/api/session", get(session))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/ws", get(upgrade))
        .fallback_service(files)
        .layer(middleware::from_fn_with_state(bridge.clone(), guard))
        .with_state(bridge)
}

/// Checks and headers of every request.
async fn guard(
    State(bridge): State<Arc<Bridge>>,
    Extension(PeerAddr(peer)): Extension<PeerAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let is_file = path != "/ws" && !path.starts_with("/api/");
    let visit = bridge.opts.site.visit(peer, request.headers());
    let refusal = match &visit {
        Err(refusal) => {
            if matches!(refusal, Refusal::Setup(_)) {
                bridge.warn(peer, refusal.text());
            }
            Some(refusal.text())
        }
        Ok(visit) if !visit.allows(request.method(), path, request.headers()) => {
            Some("foreign origin")
        }
        Ok(_) => None,
    };
    let visit = visit.ok();
    let mut response = match (&visit, refusal) {
        (Some(visit), None) => {
            let client = auth::one_client(visit.client);
            request.extensions_mut().insert(visit.clone());
            if !is_file {
                next.run(request).await
            } else if let Some(slot) = bridge.files.slot(client) {
                let response = next.run(request).await;
                response.map(|body| limits::hold(body, slot))
            } else {
                let again = [(header::RETRY_AFTER, "5")];
                (StatusCode::SERVICE_UNAVAILABLE, again, "too many files").into_response()
            }
        }
        (_, problem) => {
            let problem = problem.unwrap_or_default();
            tracing::debug!(%peer, "request refused: {problem}");
            (StatusCode::FORBIDDEN, problem).into_response()
        }
    };
    let status = response.status();
    let public = is_file && !status.is_client_error() && !status.is_server_error();
    add_headers(response.headers_mut(), visit.as_ref(), public);
    response
}

impl Bridge {
    /// Not for every request: anybody can send them.
    fn warn(&self, peer: IpAddr, problem: &str) {
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        if warned.is_none_or(|then| then.elapsed() >= WARN_AGAIN) {
            *warned = Some(Instant::now());
            tracing::warn!(%peer, "request refused: {problem}");
        }
    }
}

fn add_headers(headers: &mut HeaderMap, visit: Option<&Visit>, file: bool) {
    let sockets = visit.map(Visit::socket_origin).unwrap_or_default();
    // Scripts only from here (and the compiler for wasm); no plugins, frames or forms, and no
    // other server to send anything to. The page has a style element, and GPUI sets styles.
    let policy = format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' \
         'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
         connect-src 'self' {sockets}; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'"
    );
    // A host that passed has no characters that a header cannot have.
    if let Ok(policy) = HeaderValue::from_str(&policy) {
        headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    if visit.is_some_and(Visit::wants_hsts) {
        let year = HeaderValue::from_static("max-age=31536000");
        headers.insert(header::STRICT_TRANSPORT_SECURITY, year);
    }
    // File names carry no hash, so ask each time; an unchanged file is not sent again.
    let cache = if file { "no-cache" } else { "no-store" };
    for (name, value) in [
        (header::CACHE_CONTROL, cache),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (
            HeaderName::from_static("cross-origin-opener-policy"),
            "same-origin",
        ),
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

fn answer(status: StatusCode, body: &Value) -> Response {
    let json = [(header::CONTENT_TYPE, "application/json")];
    (status, json, body.to_string()).into_response()
}

fn error(status: StatusCode, name: &str) -> Response {
    answer(status, &json!({ "error": name }))
}

fn with_cookie(mut response: Response, cookie: &str) -> Response {
    if let Ok(cookie) = HeaderValue::from_str(cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

async fn session(
    State(bridge): State<Arc<Bridge>>,
    Extension(visit): Extension<Visit>,
    headers: HeaderMap,
) -> Response {
    let token = visit.cookie(Cookie::Session, &headers);
    let state = if token.is_some_and(|t| bridge.auth.check(t, Moment::now()).is_some()) {
        "logged_in"
    } else if bridge.auth.has_password() {
        "logged_out"
    } else {
        "no_password"
    };
    answer(StatusCode::OK, &json!({ "state": state }))
}

/// The password in the body of a login. Nothing of it goes into an error or a log.
fn password_in(body: &Bytes) -> Option<String> {
    let mut body: Value = serde_json::from_slice(body).ok()?;
    match body.get_mut("password")?.take() {
        Value::String(password) => Some(password),
        _ => None,
    }
}

async fn login(
    State(bridge): State<Arc<Bridge>>,
    Extension(visit): Extension<Visit>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // Another reason why no form of another page can send this.
    let kind = headers.get(header::CONTENT_TYPE);
    if kind.is_none_or(|kind| kind != "application/json") {
        return error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not_json");
    }
    let body = tokio::time::timeout(bridge.opts.timeouts.read, to_bytes(body, MAX_LOGIN)).await;
    let password = body.ok().and_then(Result::ok);
    let Some(password) = password.as_ref().and_then(password_in) else {
        return error(StatusCode::BAD_REQUEST, "bad_request");
    };
    let Visit { client, peer, .. } = visit;
    let device = visit.cookie(Cookie::Device, &headers);
    match bridge.auth.log_in(client, device, password).await {
        Ok(new) => {
            // The browser forgets the old one.
            if let Some(old) = visit.cookie(Cookie::Session, &headers) {
                bridge.auth.log_out(old);
            }
            tracing::info!(%client, %peer, "logged in");
            let session = Some((new.session.as_str(), bridge.auth.lifetime()));
            let device = Some((new.device.as_str(), DEVICE_LIFETIME));
            let response = StatusCode::NO_CONTENT.into_response();
            let response = with_cookie(response, &visit.set_cookie(Cookie::Session, session));
            with_cookie(response, &visit.set_cookie(Cookie::Device, device))
        }
        Err(Refused::NoPassword) => error(StatusCode::CONFLICT, "no_password"),
        Err(Refused::Unavailable) => error(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        Err(Refused::WrongPassword) => {
            tracing::warn!(%client, %peer, "login refused: wrong password");
            error(StatusCode::UNAUTHORIZED, "wrong_password")
        }
        Err(Refused::Wait(time)) => {
            tracing::warn!(%client, %peer, "login refused: too many attempts");
            let seconds = time.as_millis().div_ceil(1000) as u64;
            let body = json!({ "error": "wait", "seconds": seconds });
            let mut response = answer(StatusCode::TOO_MANY_REQUESTS, &body);
            let headers = response.headers_mut();
            headers.insert(header::RETRY_AFTER, seconds.into());
            response
        }
    }
}

async fn logout(
    State(bridge): State<Arc<Bridge>>,
    Extension(visit): Extension<Visit>,
    headers: HeaderMap,
) -> Response {
    let token = visit.cookie(Cookie::Session, &headers);
    if token.is_some_and(|t| bridge.auth.log_out(t)) {
        tracing::info!(client = %visit.client, peer = %visit.peer, "logged out");
    }
    // It stays a known device.
    let gone = visit.set_cookie(Cookie::Session, None);
    with_cookie(StatusCode::NO_CONTENT.into_response(), &gone)
}

async fn upgrade(
    State(bridge): State<Arc<Bridge>>,
    Extension(visit): Extension<Visit>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    // First of all, so that nobody else learns anything here.
    let token = visit.cookie(Cookie::Session, &headers);
    let Some(ended) = token.and_then(|t| bridge.auth.check(t, Moment::now())) else {
        return error(StatusCode::UNAUTHORIZED, "no_session");
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(e) => return e.into_response(),
    };
    let Ok(slot) = bridge.sockets.clone().try_acquire_owned() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "too_many");
    };
    ws.max_message_size(MAX_MESSAGE)
        .on_upgrade(async move |socket| {
            let _slot = slot;
            let client = socket::Client {
                client: visit.client,
                peer: visit.peer,
            };
            socket::run(socket, &bridge.opts.endpoint, client, ended).await;
        })
}
