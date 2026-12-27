// SPDX-License-Identifier: MIT
//! A browser's side of the bridge, against a daemon of the test's own with the dummy plugin.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use argon2::password_hash::PasswordHasher;
use argon2::password_hash::phc::PasswordHash;
use argon2::{Algorithm, Argon2, Params, Version};
use futures_util::{SinkExt, StreamExt};
use ogm_daemon::{DaemonOptions, run};
use ogm_platform::{Endpoint, Paths, Scope};
use ogm_plugins::PluginFolder;
use ogm_web::{
    Options, PasswordFile, ProxySecret, SESSION_ENDED, Site, Timeouts, check_listen, serve,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const DEVICE: &str = "dummy:virtual:DUMMY0000";
const PASSWORD: &str = "correct horse battery";
const HOUR: Duration = Duration::from_secs(3600);

struct Setup {
    port: u16,
    stop: Option<oneshot::Sender<()>>,
    base: PathBuf,
}

/// Only its owner can read it, and it is quick to check.
fn write_password(path: &std::path::Path, password: &str) {
    let params = Params::new(8, 1, 1, None).unwrap();
    let hash: PasswordHash = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(password.as_bytes())
        .unwrap();
    let new = path.with_extension("new");
    fs::write(&new, hash.to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&new, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::rename(new, path).unwrap();
}

fn folder(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("ogm-web-test-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    base
}

fn endpoint(tag: &str, base: &std::path::Path) -> Endpoint {
    if cfg!(windows) {
        Endpoint::Pipe(format!("ogm-web-test-{tag}-{}", std::process::id()))
    } else {
        Endpoint::Path(base.join("run/ogm.sock"))
    }
}

fn options(tag: &str, base: &std::path::Path) -> Options {
    Options {
        endpoint: endpoint(tag, base),
        files: base.join("files"),
        password: PasswordFile::new(base.join("web-password")),
        session: HOUR,
        site: Site::default(),
        allow_remote: false,
        timeouts: Timeouts::default(),
    }
}

/// A bridge with a password, and no daemon behind it.
async fn bridge(tag: &str, change: impl FnOnce(&mut Options)) -> Setup {
    let base = folder(tag);
    fs::create_dir_all(base.join("files")).unwrap();
    fs::write(base.join("files/index.html"), "the page").unwrap();
    write_password(&base.join("web-password"), PASSWORD);
    let mut opts = options(tag, &base);
    change(&mut opts);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(serve(listener, opts));
    Setup {
        port,
        stop: None,
        base,
    }
}

/// The same with a daemon that has one unmanaged dummy device.
async fn setup(tag: &str, change: impl FnOnce(&mut Options)) -> Setup {
    let mut s = bridge(tag, change).await;
    let paths = Paths {
        config_dir: s.base.join("config"),
        data_dir: s.base.join("data"),
        runtime_dir: s.base.join("run"),
    };
    fs::create_dir_all(&paths.config_dir).unwrap();
    fs::write(paths.main_config(), "[plugins]\ndummy_devices = 1\n").unwrap();
    let plugins = s.base.join("plugins");
    ogm_plugins::testing::dummy_library_copy(&plugins, &format!("web-{tag}"));
    let (stop, stopped) = oneshot::channel::<()>();
    let daemon = DaemonOptions {
        agents: None,
        scope: Scope::User,
        paths,
        endpoint: endpoint(tag, &s.base),
        plugin_folders: Some(vec![PluginFolder::new(plugins)]),
        store: Default::default(),
    };
    tokio::spawn(run(daemon, async {
        let _ = stopped.await;
    }));
    s.stop = Some(stop);
    s
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (n, value) = line.split_once(": ")?;
            n.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    /// `name=token`, as the browser sends it back.
    fn cookie(&self) -> Option<&str> {
        self.header("set-cookie")?.split(';').next()
    }

    /// All of them.
    fn cookies(&self) -> String {
        let lines = self.head.lines().filter_map(|line| line.split_once(": "));
        let set = lines.filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"));
        let pairs: Vec<_> = set
            .filter_map(|(_, value)| value.split(';').next())
            .collect();
        pairs.join("; ")
    }
}

impl Setup {
    fn origin(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    /// Exactly these headers.
    async fn request(&self, line: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut tcp = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let mut request = format!("{line} HTTP/1.1\r\nConnection: close\r\n");
        for (name, value) in headers {
            request += &format!("{name}: {value}\r\n");
        }
        request += &format!("Content-Length: {}\r\n\r\n{body}", body.len());
        tcp.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        tcp.read_to_string(&mut answer).await.unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").expect("a head");
        Answer {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head: head.to_owned(),
            body: body.to_owned(),
        }
    }

    /// As a page of `origin` sends it.
    async fn send(&self, line: &str, origin: Option<&str>, cookie: &str, body: &str) -> Answer {
        let host = format!("localhost:{}", self.port);
        let mut headers = vec![
            ("Host", host.as_str()),
            ("Cookie", cookie),
            ("Content-Type", "application/json"),
        ];
        headers.extend(origin.map(|origin| ("Origin", origin)));
        self.request(line, &headers, body).await
    }

    async fn try_password(&self, password: &str) -> Answer {
        let body = json!({ "password": password }).to_string();
        self.send("POST /api/login", Some(&self.origin()), "", &body)
            .await
    }

    /// The cookie of a new session.
    async fn log_in(&self) -> String {
        let answer = self.try_password(PASSWORD).await;
        assert_eq!(answer.status, 204, "{}", answer.body);
        answer.cookie().unwrap().to_owned()
    }

    async fn state(&self, cookie: &str) -> String {
        let answer = self.send("GET /api/session", None, cookie, "").await;
        assert_eq!(answer.status, 200);
        let body: Value = serde_json::from_str(&answer.body).unwrap();
        body["state"].as_str().unwrap().to_owned()
    }

    async fn open_from(&self, origin: Option<&str>, cookie: &str) -> Result<Ws, Error> {
        let mut request = format!("ws://localhost:{}/ws", self.port)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("cookie", cookie.parse().unwrap());
        if let Some(origin) = origin {
            headers.insert("origin", origin.parse().unwrap());
        }
        connect_async(request).await.map(|(ws, _)| ws)
    }

    async fn open(&self, cookie: &str) -> Result<Ws, Error> {
        self.open_from(Some(&self.origin()), cookie).await
    }

    /// Connect once the daemon answers.
    async fn ready(&self, cookie: &str) -> Ws {
        for _ in 0..100 {
            let mut ws = self.open(cookie).await.unwrap();
            if call(&mut ws, "status", Value::Null).await.is_some() {
                return ws;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the daemon did not start");
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        drop(self.stop.take());
        let _ = fs::remove_dir_all(&self.base);
    }
}

async fn message(ws: &mut Ws) -> Option<Result<Message, Error>> {
    tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .expect("an answer in time")
}

async fn next(ws: &mut Ws) -> Option<Value> {
    match message(ws).await? {
        Ok(Message::Text(text)) => Some(serde_json::from_str(&text).unwrap()),
        _ => None,
    }
}

/// The response to a call; `None` if the bridge closed the connection.
async fn call(ws: &mut Ws, method: &str, params: Value) -> Option<Value> {
    let text = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
    ws.send(Message::text(text.to_string())).await.ok()?;
    loop {
        let message = next(ws).await?;
        if message["id"] == 7 {
            return Some(message);
        }
    }
}

/// The code the bridge closes with.
async fn closed(ws: &mut Ws) -> u16 {
    loop {
        match message(ws).await {
            Some(Ok(Message::Close(Some(frame)))) => return frame.code.into(),
            Some(Ok(_)) => {}
            other => panic!("no reason: {other:?}"),
        }
    }
}

fn refused(result: Result<Ws, Error>) -> u16 {
    match result {
        Err(Error::Http(response)) => response.status().as_u16(),
        other => panic!("not refused: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_may_do_everything_and_gets_events() {
    let mut s = setup("calls", |_| {}).await;
    let cookie = s.log_in().await;
    let mut ws = s.ready(&cookie).await;
    let list = call(&mut ws, "devices.list", Value::Null).await.unwrap();
    assert_eq!(list["result"][0]["id"], DEVICE);

    call(&mut ws, "events.subscribe", Value::Null)
        .await
        .unwrap();
    let mut other = s.open(&cookie).await.unwrap();
    // A privileged call.
    let manage = json!({"device": DEVICE, "management": "managed"});
    let done = call(&mut other, "device.manage", manage).await.unwrap();
    assert_eq!(done["result"]["open"], true, "{done}");
    loop {
        let event = next(&mut ws).await.expect("an event");
        assert_eq!(event["method"], "event");
        if event["params"]["type"] == "management_changed" {
            break;
        }
    }

    // The daemon's end closes the WebSocket, but not the session.
    drop(s.stop.take());
    assert_eq!(closed(&mut ws).await, 1013);
    assert_eq!(s.state(&cookie).await, "logged_in");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_without_a_session() {
    let s = bridge("no-session", |_| {}).await;
    let port = s.port;
    for cookie in [
        String::new(),
        "ogm_session=".into(),
        format!("ogm_session_{port}="),
        format!("ogm_session_{port}={}", "0".repeat(64)),
        // The token of a session, but not where it belongs.
        s.log_in().await.replace(&format!("_{port}"), ""),
        format!("__Host-{}", s.log_in().await),
        s.log_in().await.replace("session", "device"),
    ] {
        assert_eq!(refused(s.open(&cookie).await), 401, "{cookie}");
        assert_eq!(s.state(&cookie).await, "logged_out");
    }
    // Not a WebSocket at all: the same answer.
    let get = s.send("GET /ws", Some(&s.origin()), "", "").await;
    assert_eq!(get.status, 401);
}

/// Installing plugins lets code run, so it needs what everything else needs, and nothing less.
#[tokio::test(flavor = "multi_thread")]
async fn plugins_are_installed_through_a_session_only() {
    let s = setup("store", |_| {}).await;
    let cookie = s.log_in().await;
    let mut ws = s.ready(&cookie).await;
    let service = |method: &str, params: Value| json!({"extension": "ogm.plugins", "method": method, "params": params});
    let state = call(&mut ws, "extension.call", service("state", Value::Null));
    let state = state.await.unwrap();
    assert!(state["result"]["plugins"].is_array(), "{state}");
    // It is the daemon that insists on consent, whatever the page does.
    let custom = json!({"repository": {"repository": "https://github.com/a/b"}});
    let refused_by = call(&mut ws, "extension.call", service("install", custom));
    let refused_by = refused_by.await.unwrap();
    let message = refused_by["error"]["message"].as_str().unwrap();
    assert!(message.contains("trust"), "{refused_by}");

    let evil = Some("https://evil.example");
    assert_eq!(refused(s.open_from(evil, &cookie).await), 403);
    assert_eq!(refused(s.open("").await), 401);
    let body = service("install", json!({"listed": {"id": "logitech"}})).to_string();
    for path in ["POST /ws", "POST /api/extension.call", "POST /api/plugins"] {
        let answer = s.send(path, Some(&s.origin()), &cookie, &body).await;
        assert!(answer.status >= 400, "{path}: {}", answer.status);
    }
    let origin = s.origin();
    s.send("POST /api/logout", Some(&origin), &cookie, "").await;
    assert_eq!(closed(&mut ws).await, SESSION_ENDED);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_logs_in_without_a_password_set() {
    let s = bridge("no-password", |_| {}).await;
    fs::remove_file(s.base.join("web-password")).unwrap();
    assert_eq!(s.state("").await, "no_password");
    for password in ["", PASSWORD, "admin"] {
        assert_eq!(s.try_password(password).await.status, 409);
    }
    assert_eq!(refused(s.open("").await), 401);
    // Set while it runs.
    write_password(&s.base.join("web-password"), PASSWORD);
    assert_eq!(s.state("").await, "logged_out");
    s.log_in().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn logging_in() {
    let s = bridge("login", |_| {}).await;
    let wrong = s.try_password("wrong horse battery").await;
    assert_eq!(wrong.status, 401);
    assert_eq!(wrong.cookie(), None);
    assert!(!wrong.body.contains("horse"));

    let right = s.try_password(PASSWORD).await;
    assert_eq!(right.status, 204);
    let set = right.header("set-cookie").unwrap();
    let attributes = "; Path=/; Max-Age=3600; HttpOnly; SameSite=Strict";
    assert!(set.ends_with(attributes), "{set}");
    assert_eq!(right.header("cache-control"), Some("no-store"));
    let first = right.cookie().unwrap().to_owned();
    assert_eq!(s.state(&first).await, "logged_in");

    // Another login of the same browser replaces its session.
    let origin = s.origin();
    let body = json!({ "password": PASSWORD }).to_string();
    let again = s.send("POST /api/login", Some(&origin), &first, &body);
    let second = again.await.cookie().unwrap().to_owned();
    assert_ne!(first, second);
    assert_eq!(s.state(&first).await, "logged_out");
    assert_eq!(s.state(&second).await, "logged_in");

    // Only as JSON, in the body, and of a sensible size.
    let host = format!("localhost:{}", s.port);
    let mut headers = vec![("Host", host.as_str()), ("Origin", origin.as_str())];
    let no_type = s.request("POST /api/login", &headers, &body).await;
    assert_eq!(no_type.status, 415);
    headers.push(("Content-Type", "text/plain"));
    let form = s.request("POST /api/login", &headers, &body).await;
    assert_eq!(form.status, 415);
    let get = format!("GET /api/login?password={}", PASSWORD.replace(' ', "%20"));
    assert_eq!(s.send(&get, None, "", "").await.status, 405);
    let huge = json!({ "password": "x".repeat(10_000) }).to_string();
    for bad in ["", "x", "{}", r#"{"password": 1}"#, &huge] {
        let answer = s.send("POST /api/login", Some(&origin), "", bad).await;
        assert_eq!(answer.status, 400);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn logging_out_closes_what_is_open() {
    let s = setup("logout", |_| {}).await;
    let (cookie, other) = (s.log_in().await, s.log_in().await);
    let mut ws = s.ready(&cookie).await;
    let mut others = s.ready(&other).await;
    let origin = s.origin();
    let out = s.send("POST /api/logout", Some(&origin), &cookie, "").await;
    assert_eq!(out.status, 204);
    assert!(out.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(closed(&mut ws).await, SESSION_ENDED);
    assert_eq!(refused(s.open(&cookie).await), 401);
    // The other browser is still there.
    assert!(call(&mut others, "status", Value::Null).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_session_closes_what_is_open() {
    let s = setup("expiry", |o| o.session = Duration::from_secs(4)).await;
    let cookie = s.log_in().await;
    let mut ws = s.ready(&cookie).await;
    assert_eq!(closed(&mut ws).await, SESSION_ENDED);
    assert_eq!(refused(s.open(&cookie).await), 401);
    assert_eq!(s.state(&cookie).await, "logged_out");
}

#[tokio::test(flavor = "multi_thread")]
async fn another_password_closes_what_is_open() {
    let s = setup("change", |_| {}).await;
    let cookie = s.log_in().await;
    let mut ws = s.ready(&cookie).await;
    write_password(&s.base.join("web-password"), "another password");
    assert_eq!(closed(&mut ws).await, SESSION_ENDED);
    assert_eq!(refused(s.open(&cookie).await), 401);
    assert_eq!(s.try_password(PASSWORD).await.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_pages_of_this_server_get_in() {
    let s = setup("origin", |_| {}).await;
    let cookie = s.log_in().await;
    s.ready(&cookie).await;
    let body = json!({ "password": PASSWORD }).to_string();
    let same_port_other_name = format!("http://127.0.0.1:{}", s.port);
    let https = format!("https://localhost:{}", s.port);
    for foreign in [
        Some("http://example.com"),
        Some("null"),
        // Other pages of this machine: the browser sends them our cookie.
        Some("http://localhost:1"),
        Some("http://localhost"),
        Some(&same_port_other_name),
        Some(&https),
        None,
    ] {
        assert_eq!(refused(s.open_from(foreign, &cookie).await), 403);
        for path in ["POST /api/login", "POST /api/logout"] {
            let answer = s.send(path, foreign, &cookie, &body).await;
            assert_eq!(answer.status, 403, "{path} from {foreign:?}");
            assert_eq!(answer.cookie(), None);
        }
        if foreign.is_some() {
            let state = s.send("GET /api/session", foreign, &cookie, "").await;
            assert_eq!(state.status, 403);
        }
    }
    let allowed = s.send("GET /", None, "", "").await;
    assert_eq!(allowed.header("access-control-allow-origin"), None);
    assert_eq!(s.state(&cookie).await, "logged_in");
}

const HTTPS: (&str, &str) = ("X-Forwarded-Proto", "https");
const FROM: (&str, &str) = ("X-Forwarded-For", "192.0.2.1");
const PUBLIC: &str = "ogm.example.com";
const PUBLIC_ORIGIN: &str = "https://ogm.example.com";

/// As documented: the proxy is on the same machine, as are the strangers. The secret it has.
fn beside_a_proxy(o: &mut Options) {
    let file = o.password.path().with_file_name("web-proxy-secret");
    o.site.public = vec![PUBLIC_ORIGIN.parse().unwrap()];
    o.site.proxies = vec!["127.0.0.1".parse().unwrap()];
    o.site.secret = Some(ProxySecret::create(&file).unwrap());
}

impl Setup {
    fn secret(&self) -> String {
        let secret = fs::read_to_string(self.base.join("web-proxy-secret")).unwrap();
        secret.trim().to_owned()
    }

    /// A login with exactly these headers besides its type.
    async fn log_in_as(&self, headers: &[(&str, &str)], password: &str) -> Answer {
        let mut all = vec![("Content-Type", "application/json")];
        all.extend_from_slice(headers);
        let body = json!({ "password": password }).to_string();
        self.request("POST /api/login", &all, &body).await
    }

    async fn open_with(&self, headers: &[(&'static str, &str)]) -> Result<Ws, Error> {
        let mut request = format!("ws://127.0.0.1:{}/ws", self.port)
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        connect_async(request).await.map(|(ws, _)| ws)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn behind_a_proxy() {
    let s = setup("proxy", beside_a_proxy).await;
    let secret = s.secret();
    let proof = ("X-Ogm-Proxy-Secret", secret.as_str());
    let (host, origin) = (("Host", PUBLIC), ("Origin", PUBLIC_ORIGIN));
    let answer = s
        .log_in_as(&[host, origin, HTTPS, FROM, proof], PASSWORD)
        .await;
    assert_eq!(answer.status, 204, "{}", answer.body);
    let cookie = answer.header("set-cookie").unwrap();
    assert!(cookie.starts_with("__Host-ogm_session=") && cookie.ends_with("; Secure"));
    let policy = answer.header("content-security-policy").unwrap();
    assert!(policy.contains("connect-src 'self' wss://ogm.example.com;"));
    let hsts = answer.header("strict-transport-security");
    assert_eq!(hsts, Some("max-age=31536000"));

    // The proxy speaks HTTP with the browser, does not say who it is, or the page is another.
    let http = ("X-Forwarded-Proto", "http");
    for bad in [
        &[host, origin, FROM, proof][..],
        &[host, origin, http, FROM, proof],
        &[host, origin, HTTPS, proof],
        &[host, ("Origin", "https://example.com"), HTTPS, FROM, proof],
        &[("Host", "example.com"), origin, HTTPS, FROM, proof],
        &[
            ("Host", "localhost"),
            ("Origin", "https://localhost"),
            HTTPS,
            FROM,
            proof,
        ],
    ] {
        assert_eq!(s.log_in_as(bad, PASSWORD).await.status, 403, "{bad:?}");
    }

    // The WebSocket by the public name.
    let cookies = answer.cookies();
    s.ready(&s.log_in().await).await;
    let open = async |origin: &str, cookie: &str, proof: &str| {
        let (proto, from) = (
            ("x-forwarded-proto", "https"),
            ("x-forwarded-for", "192.0.2.1"),
        );
        let headers = [
            ("host", PUBLIC),
            ("origin", origin),
            ("cookie", cookie),
            ("x-ogm-proxy-secret", proof),
            proto,
            from,
        ];
        s.open_with(&headers).await
    };
    let mut ws = open(PUBLIC_ORIGIN, &cookies, &secret).await.unwrap();
    assert!(call(&mut ws, "status", Value::Null).await.is_some());
    assert_eq!(refused(open(PUBLIC_ORIGIN, "", &secret).await), 401);
    let plain = cookies.replace("__Host-", "");
    assert_eq!(refused(open(PUBLIC_ORIGIN, &plain, &secret).await), 401);
    for origin in ["https://example.com", "http://ogm.example.com", &s.origin()] {
        assert_eq!(refused(open(origin, &cookies, &secret).await), 403);
    }
    assert_eq!(refused(open(PUBLIC_ORIGIN, &cookies, "wrong").await), 403);
}

/// Anybody on this machine connects from the proxy's address, but does not know the secret.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_user_is_not_the_proxy() {
    let s = bridge("not-proxy", beside_a_proxy).await;
    let (host, origin) = (format!("localhost:{}", s.port), s.origin());
    for (host, origin) in [(PUBLIC, PUBLIC_ORIGIN), (host.as_str(), origin.as_str())] {
        let names = [("Host", host), ("Origin", origin)];
        for proof in ["", "wrong", &"0".repeat(64)] {
            let proof = ("X-Ogm-Proxy-Secret", proof);
            let headers = [names[0], names[1], HTTPS, FROM, proof];
            assert_eq!(s.log_in_as(&headers, PASSWORD).await.status, 403);
        }
        let headers = [names[0], names[1], HTTPS, FROM];
        assert_eq!(s.log_in_as(&headers, PASSWORD).await.status, 403);
    }
    let public = [("Host", PUBLIC), ("Origin", PUBLIC_ORIGIN)];
    assert_eq!(s.log_in_as(&public, PASSWORD).await.status, 403);
    // None of that was an attempt, and a tunnel to the same port works.
    for _ in 0..5 {
        assert_eq!(s.try_password("wrong").await.status, 401);
    }
    assert_eq!(s.try_password(PASSWORD).await.status, 429);
    // Clients of the proxy have attempts of their own.
    let secret = s.secret();
    let proof = ("X-Ogm-Proxy-Secret", secret.as_str());
    let headers = [public[0], public[1], HTTPS, FROM, proof];
    assert_eq!(s.log_in_as(&headers, PASSWORD).await.status, 204);
}

/// A proxy nobody told the bridge about would make everybody look local.
#[tokio::test(flavor = "multi_thread")]
async fn forwarded_requests_need_a_trusted_proxy() {
    let s = bridge("stranger", |_| {}).await;
    let (host, origin) = (format!("localhost:{}", s.port), s.origin());
    let names = [("Host", host.as_str()), ("Origin", origin.as_str())];
    for header in [HTTPS, FROM, ("Forwarded", "for=192.0.2.1")] {
        let answer = s.log_in_as(&[names[0], names[1], header], PASSWORD).await;
        assert_eq!(answer.status, 403);
    }
    let direct = s.log_in_as(&names, PASSWORD).await;
    assert_eq!(direct.status, 204);
    assert!(!direct.head.contains("Secure"));
    assert_eq!(direct.header("strict-transport-security"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_known_browser_has_attempts_of_its_own() {
    let s = bridge("known", |_| {}).await;
    let known = s.try_password(PASSWORD).await.cookies();
    assert!(known.contains(&format!("ogm_device_{}=", s.port)));
    while s.try_password("wrong").await.status == 401 {}
    let body = json!({ "password": PASSWORD }).to_string();
    let log_in = async |cookie: &str| {
        let origin = s.origin();
        let answer = s.send("POST /api/login", Some(&origin), cookie, &body);
        answer.await.status
    };
    assert_eq!(log_in("").await, 429);
    assert_eq!(log_in(&known).await, 204);
    // It is no session.
    let device = known.split("; ").nth(1).unwrap();
    assert_eq!(s.state(device).await, "logged_out");
    assert_eq!(refused(s.open(device).await), 401);
}

/// Who fetches files and does not read them neither keeps others out nor stays.
#[tokio::test(flavor = "multi_thread")]
async fn clients_that_stop_reading() {
    let s = bridge("reading", |o| o.timeouts.write = Duration::from_secs(4)).await;
    // More than fits into the buffers of the system.
    fs::write(s.base.join("files/large"), vec![b'x'; 32 << 20]).unwrap();
    let ask = async || {
        let mut tcp = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
        let get = "GET /large HTTP/1.1\r\nHost: localhost\r\n\r\n";
        tcp.write_all(get.as_bytes()).await.unwrap();
        let mut head = [0; 12];
        tcp.read_exact(&mut head).await.unwrap();
        (tcp, String::from_utf8(head.to_vec()).unwrap())
    };
    let mut held = Vec::new();
    for _ in 0..32 {
        let (tcp, head) = ask().await;
        assert_eq!(head, "HTTP/1.1 200");
        held.push(tcp);
    }
    assert_eq!(ask().await.1, "HTTP/1.1 503");
    // Logins and the API have room.
    let cookie = s.log_in().await;
    assert_eq!(s.state(&cookie).await, "logged_in");
    assert_eq!(refused(s.open("").await), 401);
    // They are dropped in the end, and files are served again.
    tokio::time::sleep(Duration::from_millis(5500)).await;
    let page = s.send("GET /", None, "", "").await;
    assert_eq!((page.status, page.body.as_str()), (200, "the page"));
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), held[0].read_to_end(&mut rest));
    let _ = read.await.expect("the connection ended");
    assert!(rest.len() < 32 << 20);
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_connections_end_but_websockets_stay() {
    let age = Duration::from_secs(2);
    let s = setup("age", |o| o.timeouts.connection = age).await;
    fs::write(s.base.join("files/large"), vec![b'x'; 32 << 20]).unwrap();
    let cookie = s.log_in().await;
    let mut ws = s.ready(&cookie).await;
    let mut tcp = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
    let get = "GET /large HTTP/1.1\r\nHost: localhost\r\n\r\n";
    tcp.write_all(get.as_bytes()).await.unwrap();
    // It reads all the time, but little.
    let mut some = [0; 64 << 10];
    let mut read = 0;
    for _ in 0..40 {
        match tcp.read(&mut some).await {
            Ok(n) if n > 0 => read += n,
            _ => break,
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut rest = Vec::new();
    let _ = tcp.read_to_end(&mut rest).await;
    assert!(read + rest.len() < 32 << 20);
    assert!(call(&mut ws, "status", Value::Null).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn guessing_is_slowed_down() {
    let s = bridge("guessing", |_| {}).await;
    let cookie = s.log_in().await;
    // At once, so that counting must come before checking.
    let mut guesses = Vec::new();
    for _ in 0..8 {
        guesses.push(s.try_password("wrong horse battery"));
    }
    let answers = futures_util::future::join_all(guesses).await;
    let count = |status| answers.iter().filter(|a| a.status == status).count();
    assert_eq!((count(401), count(429)), (5, 3));
    let wait = answers.iter().find(|a| a.status == 429).unwrap();
    assert_eq!(wait.header("retry-after"), Some("1"));
    // Also for the right password, but not for who is in.
    assert_eq!(s.try_password(PASSWORD).await.status, 429);
    assert_eq!(s.state(&cookie).await, "logged_in");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    s.log_in().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_and_headers() {
    let s = bridge("files", |_| {}).await;
    fs::write(s.base.join("secret"), "secret").unwrap();
    let page = s.send("GET /", None, "", "").await;
    assert_eq!((page.status, page.body.as_str()), (200, "the page"));
    assert_eq!(page.header("cache-control"), Some("no-cache"));
    let api = s.send("GET /api/session", None, "", "").await;
    assert_eq!(api.header("cache-control"), Some("no-store"));
    let missing = s.send("GET /api/none", None, "", "").await;
    assert_eq!(missing.status, 404);
    let foreign = s.request("GET /", &[("Host", "example.com")], "").await;
    assert_eq!(foreign.status, 403);
    for answer in [&page, &api, &missing, &foreign] {
        for (name, value) in [
            ("x-content-type-options", "nosniff"),
            ("x-frame-options", "DENY"),
            ("referrer-policy", "no-referrer"),
            ("cross-origin-resource-policy", "same-origin"),
        ] {
            assert_eq!(answer.header(name), Some(value));
        }
        let policy = answer.header("content-security-policy").unwrap();
        assert!(policy.starts_with("default-src 'none'; script-src 'self' 'wasm-unsafe-eval';"));
        assert!(policy.contains("frame-ancestors 'none'"));
    }
    for path in ["/../secret", "/%2e%2e/secret", "/..%2fsecret"] {
        let outside = s.send(&format!("GET {path}"), None, "", "").await;
        assert_ne!(outside.status, 200, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_and_sockets_are_bounded() {
    let s = setup("bounds", |_| {}).await;
    let cookie = s.log_in().await;
    let mut open = vec![s.ready(&cookie).await];
    while open.len() < 64 {
        open.push(s.open(&cookie).await.unwrap());
    }
    assert_eq!(refused(s.open(&cookie).await), 503);
    // One that is closed makes room.
    drop(open.pop());
    let mut room = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        room = room || s.open(&cookie).await.is_ok();
    }
    assert!(room);

    // Connections that ask for nothing: the last ones are turned away, all others end.
    let mut idle = Vec::new();
    for _ in 0..300 {
        idle.push(TcpStream::connect(("127.0.0.1", s.port)).await.unwrap());
    }
    let last = idle.last_mut().unwrap();
    let mut byte = [0];
    let read = tokio::time::timeout(Duration::from_secs(2), last.read(&mut byte)).await;
    assert!(matches!(read, Ok(Ok(0) | Err(_))), "{read:?}");
    let read = tokio::time::timeout(Duration::from_secs(15), idle[0].read(&mut byte)).await;
    assert!(matches!(read, Ok(Ok(0) | Err(_))), "{read:?}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(s.state(&cookie).await, "logged_in");
}

/// The decision only: tests never listen on the network.
#[test]
fn listening_on_the_network_needs_everything() {
    let base = folder("listen");
    let mut opts = options("listen", &base);
    let check = |opts: &Options, addr: &str| check_listen(addr.parse().unwrap(), opts);
    for local in ["127.0.0.1:7890", "[::1]:7890"] {
        assert!(check(&opts, local).is_ok());
    }
    let network = ["0.0.0.0:7890", "[::]:7890", "192.168.1.2:7890"];
    let refused = |opts: &Options, reason: &str| {
        for addr in network {
            let e = check(opts, addr).unwrap_err().to_string();
            assert!(e.contains(reason), "{e}");
        }
    };
    write_password(&base.join("web-password"), PASSWORD);
    refused(&opts, "--allow-remote");
    opts.allow_remote = true;
    refused(&opts, "--public-url and --trusted-proxy");
    opts.site.public = vec!["https://ogm.example.com".parse().unwrap()];
    refused(&opts, "--public-url and --trusted-proxy");
    opts.site.proxies = vec!["192.168.1.3".parse().unwrap()];
    refused(&opts, "ogm-web proxy-secret");
    // Beside a proxy, too.
    let e = check(&opts, "127.0.0.1:7890").unwrap_err().to_string();
    assert!(e.contains("ogm-web proxy-secret"), "{e}");
    opts.site.secret = Some(ProxySecret::create(&base.join("web-proxy-secret")).unwrap());
    for addr in network {
        assert!(check(&opts, addr).is_ok());
    }
    fs::write(base.join("web-password"), "").unwrap();
    refused(&opts, "not an Argon2id hash");
    fs::remove_file(base.join("web-password")).unwrap();
    refused(&opts, "no password is set");
    opts.allow_remote = false;
    refused(&opts, "--allow-remote");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn set_password_command() {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let base = folder("command");
    let set = |input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ogm-web"))
            .arg("set-password")
            .env("OGM_CONFIG_DIR", &base)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        (output.status.success(), text)
    };
    let file = PasswordFile::new(base.join("web-password"));
    assert!(!set("short\n").0);
    assert!(!set("").0);
    assert_eq!(file.read().unwrap(), None);
    let (ok, text) = set(&format!("{PASSWORD}\r\n"));
    assert!(ok && !text.contains(PASSWORD), "{text}");
    let hash = file.read().unwrap().unwrap();
    let hash = PasswordHash::new(&hash).unwrap();
    use argon2::password_hash::PasswordVerifier as _;
    let right = Argon2::default().verify_password(PASSWORD.as_bytes(), &hash);
    assert!(right.is_ok(), "without the line end");
    let _ = fs::remove_dir_all(base);
}

#[test]
fn proxy_secret_command() {
    let base = folder("secret");
    let run = |more: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_ogm-web"))
            .arg("proxy-secret")
            .args(more)
            .env("OGM_CONFIG_DIR", &base)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let first = run(&[]);
    assert_eq!(first.trim().len(), 64);
    assert_eq!(run(&[]), first);
    let other = run(&["--new"]);
    assert_ne!(other, first);
    let file = base.join("web-proxy-secret");
    assert_eq!(fs::read_to_string(&file).unwrap(), other);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let _ = fs::remove_dir_all(base);
}
