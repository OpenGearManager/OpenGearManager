// SPDX-License-Identifier: MIT
//! The store against a server on loopback that stands for GitHub and other web servers. A
//! "library" here is a file with its manifest as JSON, which [`Settings::describe`] reads.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ogm_core::Service as _;
use ogm_platform::Paths;
use ogm_platform::usb::UsbDevice;
use ogm_plugin_api::{
    API_VERSION, PluginKind, PluginManifest, PluginSource, PluginTransport, UsbId, Value,
};
use ogm_plugin_release::sha256;
use ogm_protocol::api::PluginInfo;
use ogm_protocol::rpc::RpcError;
use ogm_store::http::Timeouts;
use ogm_store::{Running, Settings, Store, release};
use ogm_store_api::{Done, Entry, Keeper, Origin, Pending, Preview, State};
use serde_json::json;

// ---- the server

#[derive(Clone)]
enum Answer {
    File(Vec<u8>),
    Redirect(String),
    Status(u16),
    /// Says it has so many bytes, sends these and hangs up.
    Broken(u64, Vec<u8>),
    /// Does not say how long it is, and does not end.
    Endless,
    /// Accepts and says nothing.
    Silent,
}

#[derive(Default)]
struct Pages {
    answers: BTreeMap<String, Answer>,
    /// The whole request, as it came.
    requests: Vec<String>,
}

#[derive(Clone)]
struct Server {
    address: String,
    pages: Arc<Mutex<Pages>>,
}

impl Server {
    fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let pages = Arc::<Mutex<Pages>>::default();
        let served = pages.clone();
        std::thread::spawn(move || {
            for tcp in listener.incoming().flatten() {
                let pages = served.clone();
                std::thread::spawn(move || serve(tcp, &pages));
            }
        });
        Server { address, pages }
    }

    fn put(&self, path: &str, answer: Answer) {
        let mut pages = self.pages.lock().unwrap();
        pages.answers.insert(path.to_owned(), answer);
    }

    fn requests(&self) -> Vec<String> {
        std::mem::take(&mut self.pages.lock().unwrap().requests)
    }

    /// The paths that were asked for since the last call.
    fn paths(&self) -> Vec<String> {
        let requests = self.requests();
        let path = |r: &String| r.split(' ').nth(1).unwrap().to_owned();
        requests.iter().map(path).collect()
    }

    /// The release of a plugin at `github.com/<owner>/ogm-plugin-<id>`, with redirects like
    /// GitHub's.
    fn github(&self, owner: &str, id: &str, version: &str) -> Value {
        let manifest = manifest(id, version);
        let files = [library(id, version)];
        self.github_files(owner, &manifest, &files);
        manifest
    }

    fn github_files(&self, owner: &str, manifest: &Value, files: &[(String, Vec<u8>)]) {
        let id = manifest["id"].as_str().unwrap();
        let version = manifest["version"].as_str().unwrap();
        let base = format!("/{owner}/ogm-plugin-{id}/releases");
        let name = "ogm-plugin.json";
        let text = manifest.to_string().into_bytes();
        for (name, content) in files.iter().chain([&(name.to_owned(), text)]) {
            let stored = format!("/stored/{id}/{version}/{name}");
            self.put(&stored, Answer::File(content.clone()));
            let there = format!("{}{stored}", self.address);
            let path = format!("{base}/download/v{version}/{name}");
            self.put(&path, Answer::Redirect(there));
        }
        let latest = Answer::Redirect(format!(
            "https://github.com{base}/download/v{version}/{name}"
        ));
        self.put(&format!("{base}/latest/download/{name}"), latest);
    }

    /// The same as plain files in a folder.
    fn folder(&self, path: &str, manifest: &Value, files: &[(String, Vec<u8>)]) -> String {
        for (name, content) in files {
            self.put(&format!("{path}/{name}"), Answer::File(content.clone()));
        }
        let text = manifest.to_string().into_bytes();
        self.put(&format!("{path}/ogm-plugin.json"), Answer::File(text));
        format!("{}{path}", self.address)
    }

    fn index(&self, plugins: &[Value]) {
        let index = json!({"format": 1, "plugins": plugins});
        self.put("/index.json", Answer::File(index.to_string().into_bytes()));
    }
}

fn serve(mut tcp: TcpStream, pages: &Mutex<Pages>) {
    let mut request = String::new();
    let mut lines = BufReader::new(tcp.try_clone().unwrap());
    while !request.ends_with("\r\n\r\n") {
        if lines.read_line(&mut request).unwrap_or(0) == 0 {
            return;
        }
    }
    let path = request.split(' ').nth(1).unwrap().to_owned();
    let answer = {
        let mut pages = pages.lock().unwrap();
        pages.requests.push(request);
        pages.answers.get(&path).cloned()
    };
    let head = |status: &str, length: Option<u64>, more: &str| {
        let length = length.map_or(String::new(), |n| format!("Content-Length: {n}\r\n"));
        format!("HTTP/1.1 {status}\r\nConnection: close\r\n{length}{more}\r\n")
    };
    let (head, body) = match answer.unwrap_or(Answer::Status(404)) {
        Answer::File(body) => (head("200 OK", Some(body.len() as u64), ""), body),
        Answer::Redirect(to) => {
            let location = format!("Location: {to}\r\n");
            (head("302 Found", Some(0), &location), Vec::new())
        }
        Answer::Status(status) => (head(&format!("{status} x"), Some(0), ""), Vec::new()),
        Answer::Broken(length, body) => (head("200 OK", Some(length), ""), body),
        Answer::Endless => {
            let _ = tcp.write_all(head("200 OK", None, "").as_bytes());
            while tcp.write_all(&[b' '; 4096]).is_ok() {}
            return;
        }
        Answer::Silent => {
            std::thread::sleep(Duration::from_secs(5));
            return;
        }
    };
    let _ = tcp.write_all(head.as_bytes());
    let _ = tcp.write_all(&body);
}

// ---- plugins

fn plugin(id: &str, version: &str) -> PluginManifest {
    PluginManifest {
        id: id.into(),
        name: format!("The {id}"),
        version: version.into(),
        license: "MIT".into(),
        description: String::new(),
        platforms: Vec::new(),
        usb_ids: Vec::new(),
        api_version: API_VERSION,
        kinds: vec![PluginKind::Driver],
    }
}

/// Name and content.
fn library(id: &str, version: &str) -> (String, Vec<u8>) {
    let content = serde_json::to_vec(&plugin(id, version)).unwrap();
    (release::library_name(id), content)
}

fn file(name: &str, content: &[u8]) -> Value {
    json!({"name": name, "asset": name, "size": content.len(), "sha256": sha256(content)})
}

/// Of a release with the library alone.
fn manifest(id: &str, version: &str) -> Value {
    let (name, content) = library(id, version);
    json!({
        "format": 1, "id": id, "name": format!("The {id}"), "description": "For tests",
        "version": version, "license": "MIT", "api_version": API_VERSION, "kinds": ["driver"],
        "platforms": {release::platform(): {"library": file(&name, &content)}},
    })
}

fn listed(owner: &str, id: &str, usb_ids: &[&str]) -> Value {
    json!({
        "id": id, "name": format!("The {id}"), "description": "",
        "repository": format!("https://github.com/{owner}/ogm-plugin-{id}"),
        "platforms": [release::platform()], "usb_ids": usb_ids, "categories": [],
    })
}

// ---- the store

struct Setup {
    server: Server,
    base: PathBuf,
    clock: Arc<AtomicU64>,
    usb: Vec<(u16, u16, &'static str)>,
    package_manager: Option<String>,
    blocked: Option<String>,
    /// In addition to what is in the user's folder.
    running: fn() -> Running,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

const NOW: u64 = 1_800_000_000;
const DAY: u64 = 24 * 60 * 60;

/// The list has `lamp` of OpenGearManager and `fan` of somebody; both have a release.
fn setup(tag: &str) -> Setup {
    let base = std::env::temp_dir().join(format!("ogm-store-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("config")).unwrap();
    let server = Server::start();
    server.github("OpenGearManager", "lamp", "0.1.0");
    server.github("somebody", "fan", "2.0.0");
    server.index(&[
        listed("OpenGearManager", "lamp", &["1111"]),
        listed("somebody", "fan", &["2222:0001"]),
    ]);
    Setup {
        server,
        base,
        clock: Arc::new(AtomicU64::new(NOW)),
        usb: Vec::new(),
        package_manager: None,
        blocked: None,
        running: Running::default,
    }
}

const FAN: &str = "https://github.com/somebody/ogm-plugin-fan";

impl Setup {
    fn paths(&self) -> Paths {
        Paths {
            config_dir: self.base.join("config"),
            data_dir: self.base.join("data"),
            runtime_dir: self.base.join("run"),
        }
    }

    fn plugins(&self) -> PathBuf {
        self.base.join("data/plugins")
    }

    /// What a start of the daemon does: it loads what is in the user's folder.
    fn start(&self) -> Client {
        let paths = self.paths();
        ogm_store::recover(&paths.data_dir).unwrap();
        let mut running = (self.running)();
        for name in self.installed_files() {
            let path = self.plugins().join(name);
            let Ok(manifest) = describe(&path) else {
                continue;
            };
            running.plugins.retain(|p| p.manifest.id != manifest.id);
            running.plugins.push(info(manifest, Some(path)));
        }
        let clock = self.clock.clone();
        let usb: Vec<_> = self.usb.clone();
        let settings = Settings {
            describe: Box::new(describe),
            package_manager: self.package_manager.clone(),
            blocked: self.blocked.clone(),
            index: format!("{}/index.json", self.server.address),
            loopback: true,
            github: Some(self.server.address.clone()),
            timeouts: Timeouts {
                answer: Duration::from_millis(1500),
                small: Duration::from_secs(3),
                large: Duration::from_secs(5),
            },
            usb: Box::new(move || {
                let device = |&(vendor_id, product_id, name): &(u16, u16, &str)| UsbDevice {
                    vendor_id,
                    product_id,
                    name: name.into(),
                };
                usb.iter().map(device).collect()
            }),
            rules: Vec::new(),
            now: Box::new(move || clock.load(Ordering::Relaxed)),
            ..Settings::default()
        };
        Client(Store::new(&paths, running, settings))
    }

    /// [`Self::start`], with the server's list known.
    async fn online(&self) -> Client {
        let client = self.start();
        client.check(true).await;
        self.server.requests();
        client
    }

    /// Files in the user's plugin folder, sorted.
    fn installed_files(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.plugins()).into_iter().flatten();
        let mut names: Vec<_> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn config(&self, text: &str) {
        std::fs::write(self.paths().main_config(), text).unwrap();
    }

    /// Nothing half done is left.
    fn assert_untouched(&self, before: &[String]) {
        assert_eq!(self.installed_files(), before);
        let staging = self.base.join("data/plugin-store/staging");
        assert!(!staging.exists(), "{}", staging.display());
        assert!(!self.base.join("data/plugin-store/journal.json").exists());
    }
}

fn describe(library: &Path) -> Result<PluginManifest, String> {
    let text = std::fs::read_to_string(library).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn info(manifest: PluginManifest, path: Option<PathBuf>) -> PluginInfo {
    let source = PluginSource {
        transport: PluginTransport::Library,
        path,
    };
    PluginInfo {
        manifest,
        source: Some(source),
    }
}

struct Client(Store);

impl Client {
    async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.0.call(method, params).await
    }

    async fn state(&self) -> State {
        serde_json::from_value(self.call("state", Value::Null).await.unwrap()).unwrap()
    }

    async fn check(&self, force: bool) -> State {
        let state = self.call("check", json!({"force": force})).await.unwrap();
        serde_json::from_value(state).unwrap()
    }

    async fn entry(&self, id: &str) -> Entry {
        let plugins = self.state().await.plugins;
        let entry = plugins.into_iter().find(|e| e.id == id);
        entry.unwrap_or_else(|| panic!("no `{id}`"))
    }

    async fn done(&self, method: &str, params: Value) -> Done {
        let done = self.call(method, params).await.unwrap();
        serde_json::from_value(done).unwrap()
    }

    async fn install(&self, id: &str) -> Result<Value, RpcError> {
        self.call("install", json!({"listed": {"id": id}})).await
    }

    async fn install_from(&self, repository: &str) -> Result<Value, RpcError> {
        let from = json!({"repository": repository, "trust": repository});
        self.call("install", json!({"repository": from})).await
    }

    async fn error(&self, method: &str, params: Value) -> String {
        self.call(method, params).await.unwrap_err().message
    }
}

// ---- tests

#[tokio::test]
async fn install_update_rollback_remove() {
    let s = setup("life");
    let c = s.start();
    let lamp = c
        .check(true)
        .await
        .plugins
        .into_iter()
        .find(|e| e.id == "lamp");
    // Unknown until it is installed: the list has no versions, and nobody asks for them all.
    let lamp = lamp.unwrap();
    assert_eq!((lamp.latest, lamp.installed), (None, None));
    assert_eq!(lamp.origin, Origin::OpenGearManager);

    let done = c.done("install", json!({"listed": {"id": "lamp"}})).await;
    assert_eq!(done.version.as_deref(), Some("0.1.0"));
    assert!(done.restart_needed);
    s.assert_untouched(&[release::library_name("lamp")]);
    let state = c.state().await;
    assert!(state.restart_needed && state.job.is_none());
    let installed = c.entry("lamp").await.installed.unwrap();
    assert_eq!(installed.pending, Some(Pending::Start));
    assert_eq!(installed.keeper, Keeper::Ogm);

    // The daemon starts again; then there is a new version.
    let c = s.start();
    assert!(!c.state().await.restart_needed);
    assert_eq!(c.entry("lamp").await.installed.unwrap().pending, None);
    s.server.github("OpenGearManager", "lamp", "0.2.0");
    let state = c.check(true).await;
    assert_eq!(state.check_errors, [] as [String; 0]);
    let lamp = c.entry("lamp").await;
    assert!(lamp.update);
    assert_eq!(lamp.latest.as_deref(), Some("0.2.0"));
    assert_eq!(lamp.installed.unwrap().version, "0.1.0", "only shown");

    let done = c.done("update", json!({"id": "lamp"})).await;
    assert_eq!(done.version.as_deref(), Some("0.2.0"));
    let lamp = c.entry("lamp").await;
    assert!(!lamp.update);
    let installed = lamp.installed.unwrap();
    assert_eq!(installed.pending, Some(Pending::Change));
    assert_eq!(installed.previous.as_deref(), Some("0.1.0"));
    let path = s.plugins().join(release::library_name("lamp"));
    assert_eq!(describe(&path).unwrap().version, "0.2.0");

    // Back to what still runs: no restart needed.
    let done = c.done("rollback", json!({"id": "lamp"})).await;
    assert_eq!(done.version.as_deref(), Some("0.1.0"));
    assert!(!done.restart_needed);
    assert_eq!(describe(&path).unwrap().version, "0.1.0");
    assert!(c.entry("lamp").await.update, "0.2.0 is still newer");

    let done = c.done("remove", json!({"id": "lamp"})).await;
    assert_eq!((done.version, done.restart_needed), (None, true));
    s.assert_untouched(&[]);
    let pending = c.entry("lamp").await.installed.unwrap().pending;
    assert_eq!(pending, Some(Pending::Stop));
    let gone = c.error("remove", json!({"id": "lamp"})).await;
    assert!(gone.contains("removed already"), "{gone}");
    let c = s.start();
    assert_eq!(c.entry("lamp").await.installed, None);
}

#[tokio::test]
async fn a_damaged_or_exchanged_file() {
    let s = setup("sum");
    let c = s.online().await;
    let (name, mut content) = library("lamp", "0.1.0");
    content[3] ^= 1;
    s.server
        .put(&format!("/stored/lamp/0.1.0/{name}"), Answer::File(content));
    let e = c.install("lamp").await.unwrap_err().message;
    assert!(e.contains("checksum"), "{e}");
    s.assert_untouched(&[]);
    assert_eq!(c.entry("lamp").await.installed, None);
}

#[tokio::test]
async fn downloads_that_go_wrong() {
    let s = setup("broken");
    // An installed version, which every failure must leave alone.
    s.online().await.install("lamp").await.unwrap();
    let before = s.installed_files();
    let c = s.start();
    s.server.github("OpenGearManager", "lamp", "0.2.0");
    let (name, content) = library("lamp", "0.2.0");
    let path = format!("/stored/lamp/0.2.0/{name}");
    let size = content.len() as u64;
    let mut longer = content.clone();
    longer.push(b' ');
    for (answer, expected) in [
        (Answer::Broken(size, content[..20].to_vec()), "broke off"),
        (Answer::Broken(size * 9, content.clone()), "larger than"),
        (Answer::File(content[..20].to_vec()), "20 bytes instead of"),
        (Answer::File(longer), "larger than"),
        (Answer::Endless, "larger than"),
        (Answer::Status(404), "not found"),
        (Answer::Status(500), "answered 500"),
        (Answer::Silent, "cannot connect"),
        (
            Answer::Redirect("http://192.0.2.1/x".into()),
            "redirects, but",
        ),
        (
            Answer::Redirect("file:///etc/passwd".into()),
            "redirects, but",
        ),
        (Answer::Redirect(path.clone()), "too often"),
    ] {
        s.server.put(&path, answer);
        let e = c.error("update", json!({"id": "lamp"})).await;
        assert!(e.contains(expected), "{expected}: {e}");
        s.assert_untouched(&before);
        assert_eq!(c.entry("lamp").await.installed.unwrap().version, "0.1.0");
    }
    s.server.put(&path, Answer::File(content));
    c.call("update", json!({"id": "lamp"})).await.unwrap();
}

#[tokio::test]
async fn releases_that_do_not_fit() {
    let s = setup("fit");
    let c = s.online().await;
    let lamp = || manifest("lamp", "0.1.0");
    let here = release::platform();
    let files = [library("lamp", "0.1.0")];
    let mut other_api = lamp();
    other_api["api_version"] = (API_VERSION + 1).into();
    let mut other_system = lamp();
    other_system["platforms"] = json!({"plan9-mips": lamp()["platforms"][&here]});
    let mut escape = lamp();
    let content = b"x".to_vec();
    escape["platforms"][&here]["extra"] = json!([file("../../../.bashrc", &content)]);
    // The library is another one than the release says.
    let mut other_version = lamp();
    other_version["version"] = "0.3.0".into();
    let mut other_id = lamp();
    other_id["id"] = "lamp2".into();
    for (manifest, expected) in [
        (other_api, "OGM is too old"),
        (other_system, "no build for this system"),
        (escape, "bashrc"),
        (other_version, "not what the release says"),
        (other_id.clone(), "has the plugin `lamp2` and not `lamp`"),
    ] {
        s.server.github_files("OpenGearManager", &manifest, &files);
        // Where the repository of `lamp` leads.
        let text = Answer::File(manifest.to_string().into_bytes());
        let latest = "/OpenGearManager/ogm-plugin-lamp/releases/latest/download/ogm-plugin.json";
        s.server.put(latest, text);
        let e = c.install("lamp").await.unwrap_err().message;
        assert!(e.contains(expected), "{expected}: {e}");
        s.assert_untouched(&[]);
    }
    let folder = s.server.folder("/other", &other_id, &files);
    let e = c.install_from(&folder).await.unwrap_err().message;
    assert!(e.contains("not what the release says"), "{e}");
    s.assert_untouched(&[]);
    assert!(!s.base.join(".bashrc").exists());
}

#[tokio::test]
async fn others_need_consent() {
    let s = setup("trust");
    let c = s.online().await;
    let install = |trust: Value| json!({"listed": {"id": "fan", "trust": trust}});
    for wrong in [
        Value::Null,
        json!(""),
        json!("yes"),
        json!("https://github.com/OpenGearManager/ogm-plugin-lamp"),
    ] {
        let e = c.error("install", install(wrong)).await;
        assert!(e.contains(FAN) && e.contains("trust"), "{e}");
    }
    let by = Origin::Listed {
        by: "somebody".into(),
    };
    assert_eq!(c.entry("fan").await.origin, by);
    assert!(s.server.paths().is_empty(), "nothing is asked before");
    c.done("install", install(json!(FAN))).await;

    let mouse = [library("mouse", "1.0.0")];
    let folder = s
        .server
        .folder("/mouse", &manifest("mouse", "1.0.0"), &mouse);
    let without = json!({"repository": {"repository": folder}});
    assert!(c.error("install", without).await.contains("trust"));
    s.assert_untouched(&[release::library_name("fan")]);
}

#[tokio::test]
async fn sources_of_the_user() {
    let s = setup("sources");
    s.config("# mine\n[plugins]\ndisabled = [\"x\"]\n");
    let c = s.start();
    let files = [library("mouse", "1.0.0")];
    let folder = s
        .server
        .folder("/a/mouse", &manifest("mouse", "1.0.0"), &files);

    let preview = c.call("inspect", json!({"repository": format!("{folder}/")}));
    let preview: Preview = serde_json::from_value(preview.await.unwrap()).unwrap();
    assert_eq!(
        (preview.id.as_str(), preview.repository.as_str()),
        ("mouse", folder.as_str())
    );
    assert_eq!((preview.origin, preview.problem), (Origin::Custom, None));
    assert_eq!(preview.size, files[0].1.len() as u64);

    c.call("source.add", json!({"repository": folder}))
        .await
        .unwrap();
    // The same again, written differently.
    c.call("source.add", json!({"repository": format!("{folder}/")}))
        .await
        .unwrap();
    let state = c.state().await;
    assert_eq!(state.sources.len(), 1);
    assert_eq!(state.sources[0].plugin.as_deref(), Some("mouse"));
    let mouse = c.entry("mouse").await;
    assert_eq!((mouse.origin, mouse.installed), (Origin::Custom, None));
    assert_eq!(mouse.latest.as_deref(), Some("1.0.0"));
    let config = std::fs::read_to_string(s.paths().main_config()).unwrap();
    assert!(
        config.contains("# mine") && config.contains(&folder),
        "{config}"
    );
    assert!(config.contains("disabled = [\"x\"]"), "{config}");

    c.install_from(&folder).await.unwrap();
    let e = c
        .error("source.remove", json!({"repository": folder}))
        .await;
    assert!(e.contains("remove it first"), "{e}");
    c.done("remove", json!({"id": "mouse"})).await;
    c.call("source.remove", json!({"repository": folder}))
        .await
        .unwrap();
    assert!(c.state().await.sources.is_empty());
    let e = c
        .error("source.remove", json!({"repository": folder}))
        .await;
    assert!(e.contains("not among"), "{e}");

    // What is no source.
    for (text, expected) in [
        ("http://example.com/x", "https"),
        ("file:///etc", "https"),
        ("https://github.com/onlyowner", "not a repository"),
        ("https://user:pw@example.com/x", ""),
        (
            "https://github.com/somebody/nothing",
            "no release with a plugin",
        ),
    ] {
        let e = c.error("source.add", json!({"repository": text})).await;
        assert!(e.contains(expected), "{text}: {e}");
    }
    assert!(c.state().await.sources.is_empty());
}

#[tokio::test]
async fn one_source_for_a_plugin() {
    let s = setup("conflict");
    let c = s.online().await;
    c.install("lamp").await.unwrap();
    // A repository that offers a "newer" plugin of the same name.
    let files = [library("lamp", "9.0.0")];
    let folder = s.server.folder("/evil", &manifest("lamp", "9.0.0"), &files);
    let e = c.install_from(&folder).await.unwrap_err().message;
    assert!(e.contains("Remove that one first"), "{e}");
    c.call("source.add", json!({"repository": folder}))
        .await
        .unwrap();
    let state = c.check(true).await;
    let problem = state.sources[0].problem.as_deref().unwrap();
    assert!(
        problem.contains("offered from https://github.com/OpenGearManager"),
        "{problem}"
    );
    let lamp = c.entry("lamp").await;
    assert!(!lamp.update, "not from there");
    assert_eq!(lamp.origin, Origin::OpenGearManager);

    // The list changes its mind; the installed one stays with its repository.
    s.server.index(&[listed("somebody", "lamp", &[])]);
    s.server.github("somebody", "lamp", "5.0.0");
    c.check(true).await;
    let lamp = c.entry("lamp").await;
    assert_eq!(lamp.origin, Origin::OpenGearManager);
    assert_eq!(lamp.latest.as_deref(), Some("0.1.0"));
}

#[tokio::test]
async fn copies_of_others() {
    let mut s = setup("copies");
    // One in the system's folder, one that somebody put into the user's.
    fn system_library() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        exe.with_file_name("plugins")
            .join(release::library_name("lamp"))
    }
    s.running = || Running {
        plugins: vec![info(plugin("lamp", "0.0.9"), Some(system_library()))],
        ..Running::default()
    };
    std::fs::create_dir_all(s.plugins()).unwrap();
    let (name, content) = library("mouse", "1.0.0");
    std::fs::write(s.plugins().join(&name), content).unwrap();
    let c = s.online().await;
    let lamp = c.entry("lamp").await.installed.unwrap();
    assert_eq!(
        (lamp.keeper, lamp.version.as_str()),
        (Keeper::System, "0.0.9")
    );
    assert_eq!(
        c.entry("mouse").await.installed.unwrap().keeper,
        Keeper::Hand
    );
    for id in ["lamp", "mouse"] {
        for method in ["update", "remove", "rollback"] {
            let e = c.error(method, json!({"id": id})).await;
            assert!(
                e.contains("came with OGM") || e.contains("not installed by OGM"),
                "{e}"
            );
        }
    }
    let files = [library("mouse", "1.1.0")];
    let folder = s
        .server
        .folder("/mouse", &manifest("mouse", "1.1.0"), &files);
    let e = c.install_from(&folder).await.unwrap_err().message;
    assert!(e.contains("by hand"), "{e}");
    s.assert_untouched(std::slice::from_ref(&name));

    // The user's own copy of the first comes before the system's.
    c.install("lamp").await.unwrap();
    s.running = || Running {
        hidden: vec![(plugin("lamp", "0.0.9"), system_library())],
        ..Running::default()
    };
    let lamp = s.start().entry("lamp").await.installed.unwrap();
    assert_eq!((lamp.keeper, lamp.version.as_str()), (Keeper::Ogm, "0.1.0"));
    assert_eq!(lamp.hides.as_deref(), Some("0.0.9"));
    assert_eq!(lamp.problem, None);
}

#[tokio::test]
async fn a_library_that_does_not_start() {
    let mut s = setup("problem");
    s.online().await.install("lamp").await.unwrap();
    let path = s.plugins().join(release::library_name("lamp"));
    std::fs::write(&path, "broken").unwrap();
    let c = s.start();
    let problem = c.entry("lamp").await.installed.unwrap().problem.unwrap();
    assert!(problem.contains("did not start"), "{problem}");
    s.running = || Running {
        warnings: vec![format!(
            "/x/{}: no \u{1b}[1mglibc",
            release::library_name("lamp")
        )],
        ..Running::default()
    };
    let problem = s.start().entry("lamp").await.installed.unwrap().problem;
    assert!(problem.unwrap().contains("no [1mglibc"));
}

#[tokio::test]
async fn from_a_file() {
    let s = setup("file");
    let c = s.start();
    let (_, content) = library("private-thing", "0.1.0");
    let path = s.base.join("some name.so");
    std::fs::write(&path, content).unwrap();
    let from = |path: &Path| json!({"file": {"path": path}});
    let done = c.done("install", from(&path)).await;
    assert_eq!(done.id, "private-thing");
    s.assert_untouched(&[release::library_name("private-thing")]);
    let entry = c.entry("private-thing").await;
    assert_eq!(
        (entry.origin, entry.repository, entry.update),
        (Origin::File, None, false)
    );
    let e = c.error("update", json!({"id": "private-thing"})).await;
    assert!(e.contains("from a file"), "{e}");

    // A newer one replaces it; nothing else does.
    std::fs::write(&path, library("private-thing", "0.2.0").1).unwrap();
    let done = c.done("install", from(&path)).await;
    assert_eq!(done.version.as_deref(), Some("0.2.0"));
    std::fs::write(&path, library("actions", "1.0.0").1).unwrap();
    assert!(c.error("install", from(&path)).await.contains("cannot be"));
    std::fs::write(&path, "no plugin").unwrap();
    c.error("install", from(&path)).await;
    c.error("install", from(&s.base)).await;
    c.error("install", from(Path::new("relative.so"))).await;
    c.error("install", from(&s.base.join("none"))).await;
    s.assert_untouched(&[release::library_name("private-thing")]);
}

#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "system files and their commands are for Linux"
)]
async fn extra_and_system_files() {
    let s = setup("extra");
    let c = s.online().await;
    let mut m = manifest("lamp", "0.1.0");
    let (tool, unit) = (b"#!/bin/true".as_slice(), b"[Service]".as_slice());
    let mut beside = file("ogm-lamp-tool", tool);
    beside["executable"] = true.into();
    let mut system = file("ogm-lamp.service", unit);
    system["system_path"] = "/usr/lib/systemd/system/ogm-lamp.service".into();
    m["platforms"][release::platform()]["extra"] = json!([beside, system]);
    let files = [
        library("lamp", "0.1.0"),
        ("ogm-lamp-tool".into(), tool.to_vec()),
        ("ogm-lamp.service".into(), unit.to_vec()),
    ];
    s.server.github_files("OpenGearManager", &m, &files);
    let done = c.done("install", json!({"listed": {"id": "lamp"}})).await;
    let mut names = vec![release::library_name("lamp"), "ogm-lamp-tool".to_owned()];
    names.sort();
    s.assert_untouched(&names);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |name: &str| {
            let info = std::fs::metadata(s.plugins().join(name)).unwrap();
            info.permissions().mode() & 0o777
        };
        assert_eq!(mode("ogm-lamp-tool"), 0o755);
        assert_eq!(mode(&release::library_name("lamp")), 0o644);
    }
    let staged = s
        .base
        .join("data/plugin-store/system/lamp/ogm-lamp.service");
    assert_eq!(std::fs::read(&staged).unwrap(), unit);
    let commands = done.todo[0].commands.join("\n");
    assert!(commands.contains(staged.to_str().unwrap()), "{commands}");
    assert!(commands.contains("systemctl enable --now ogm-lamp.service"));
    assert_eq!(c.entry("lamp").await.installed.unwrap().todo, done.todo);

    // The same from somebody else: no commands that give their files root.
    c.done("remove", json!({"id": "lamp"})).await;
    s.assert_untouched(&[]);
    assert!(!staged.exists());
    let folder = s.server.folder("/theirs", &m, &files);
    c.install_from(&folder).await.unwrap();
    let todo = c.entry("lamp").await.installed.unwrap().todo;
    assert!(todo[0].commands.is_empty(), "{todo:?}");
}

#[tokio::test]
async fn looks_once_a_day() {
    let s = setup("daily");
    let release = "/OpenGearManager/OpenGearManager/releases/latest";
    let c = s.start();
    assert_eq!(c.state().await.checked, None);
    assert!(s.server.paths().is_empty(), "showing asks nobody");
    let state = c.check(false).await;
    assert_eq!(state.checked, Some(NOW));
    // Only the list and OGM: not every plugin that could be installed.
    assert_eq!(s.server.paths(), ["/index.json", release]);
    c.check(false).await;
    s.clock.store(NOW + DAY - 1, Ordering::Relaxed);
    c.check(false).await;
    s.start().check(false).await;
    assert!(s.server.paths().is_empty());
    s.clock.store(NOW + DAY, Ordering::Relaxed);
    c.check(false).await;
    assert_eq!(s.server.paths().len(), 2);
    // A clock that was wrong.
    s.clock.store(NOW - 3 * DAY, Ordering::Relaxed);
    c.check(false).await;
    assert_eq!(s.server.paths().len(), 2);

    // Turned off, but the button works.
    c.call("set_checks", json!({"enabled": false}))
        .await
        .unwrap();
    s.clock.store(NOW + 30 * DAY, Ordering::Relaxed);
    assert!(!c.check(false).await.checks);
    assert!(s.server.paths().is_empty());
    c.check(true).await;
    assert_eq!(s.server.paths().len(), 2);
}

#[tokio::test]
async fn requests_say_nothing() {
    let mut s = setup("privacy");
    s.usb = vec![(0x1111, 2, "My lamp")];
    s.config("[plugins]\nsources = [\"https://github.com/somebody/ogm-plugin-fan\"]\n");
    let c = s.start();
    c.check(true).await;
    c.install("lamp").await.unwrap();
    let requests = s.server.requests();
    assert!(requests.len() > 5);
    for request in requests {
        let mut headers: Vec<_> = (request.lines().skip(1))
            .filter_map(|l| l.split_once(": "))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
            .collect();
        headers.retain(|(name, _)| name != "host");
        headers.sort();
        assert!(request.starts_with("GET "), "{request}");
        assert!(!request.lines().next().unwrap().contains('?'), "{request}");
        let agent = ("user-agent".to_owned(), "OpenGearManager".to_owned());
        let accept = ("accept".to_owned(), "*/*".to_owned());
        assert_eq!(headers, [accept, agent], "{request}");
    }
}

#[tokio::test]
async fn without_a_network() {
    let s = setup("offline");
    s.start().check(true).await;
    let mut offline = s.start();
    // A port that nobody listens on.
    let nobody = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let clock = s.clock.clone();
    clock.store(NOW + DAY, Ordering::Relaxed);
    offline.0 = Store::new(
        &s.paths(),
        Running::default(),
        Settings {
            index: format!("{nobody}/index.json"),
            github: Some(nobody),
            loopback: true,
            package_manager: None,
            now: Box::new(move || clock.load(Ordering::Relaxed)),
            usb: Box::new(Vec::new),
            ..Settings::default()
        },
    );
    let state = offline.check(false).await;
    assert_eq!(state.check_errors.len(), 2, "{:?}", state.check_errors);
    assert_eq!(state.checked, Some(NOW), "this one does not count");
    // The list of last time.
    assert!(state.plugins.iter().any(|e| e.id == "lamp"));
    let e = offline.install("lamp").await.unwrap_err().message;
    assert!(e.contains("cannot connect"), "{e}");

    // Never online: the one in the program.
    let fresh = setup("offline-fresh");
    let c = fresh.start();
    let ids: Vec<_> = c.state().await.plugins.into_iter().map(|e| e.id).collect();
    assert!(ids.contains(&"logitech".to_owned()), "{ids:?}");
}

#[tokio::test]
async fn a_hostile_list() {
    let s = setup("list");
    let c = s.start();
    c.check(true).await;
    for (answer, expected) in [
        (Answer::Endless, "larger than"),
        (Answer::File(b"<html>".to_vec()), "broken"),
        (
            Answer::File(br#"{"format": 2}"#.to_vec()),
            "newer version of OGM",
        ),
        (Answer::File(vec![0xff; 10]), "not text"),
        (Answer::Status(500), "500"),
    ] {
        s.server.put("/index.json", answer);
        let state = c.check(true).await;
        assert!(
            state.check_errors[0].contains(expected),
            "{:?}",
            state.check_errors
        );
        assert!(
            state.plugins.iter().any(|e| e.id == "lamp"),
            "the last good one stays"
        );
    }
    // Whoever controls the list cannot call their plugin OpenGearManager's.
    s.server.index(&[
        listed("0penGearManager", "lamp", &[]),
        json!({"id": "../x", "name": "x", "repository": FAN}),
        json!({"id": "folder", "name": "x", "repository": "https://evil.example/x"}),
        json!({"id": "plain", "name": "x", "repository": "http://github.com/a/b"}),
    ]);
    let state = c.check(true).await;
    assert_eq!(state.plugins.len(), 1);
    let by = "0penGearManager".to_owned();
    assert_eq!(state.plugins[0].origin, Origin::Listed { by });
    assert!(
        c.install("lamp")
            .await
            .unwrap_err()
            .message
            .contains("trust")
    );
}

#[tokio::test]
async fn new_versions_of_ogm() {
    let mut s = setup("ogm");
    let page = "/OpenGearManager/OpenGearManager/releases/latest";
    let tag = |v: &str| format!("https://github.com/OpenGearManager/OpenGearManager/releases/{v}");
    // There is none yet: nothing to say.
    s.server
        .put(page, Answer::Redirect(tag("").trim_end_matches('/').into()));
    let state = s.start().check(true).await;
    assert_eq!((state.ogm.update, state.check_errors.len()), (None, 0));
    for (version, newer) in [
        ("tag/v99.1.0", true),
        ("tag/v0.0.1", false),
        ("tag/vx", false),
    ] {
        s.server.put(page, Answer::Redirect(tag(version)));
        let state = s.start().check(true).await;
        assert_eq!(state.ogm.update.is_some(), newer, "{version}");
    }
    s.server.put(page, Answer::Redirect(tag("tag/v99.1.0")));
    let update = s.start().check(true).await.ogm.update.unwrap();
    assert_eq!(update.version, "99.1.0");
    assert!(
        update
            .url
            .starts_with("https://github.com/OpenGearManager/")
    );

    // Built for a package: said, and not asked for.
    s.package_manager = Some("pacman".into());
    s.server.paths();
    let state = s.start().check(true).await;
    assert_eq!(state.ogm.package_manager.as_deref(), Some("pacman"));
    assert_eq!(state.ogm.update, None);
    assert_eq!(s.server.paths(), ["/index.json"]);
}

#[tokio::test]
async fn suggestions() {
    let mut s = setup("suggest");
    s.usb = vec![
        (0x1111, 5, "Lamp \u{202e}5"),
        (0x2222, 1, ""),
        (0x2222, 2, "Another product"),
        (0x3333, 1, "Unknown"),
    ];
    let c = s.start();
    let suggested = async |c: &Client| -> Vec<(String, Vec<String>, bool)> {
        let suggestions = c.state().await.suggestions;
        let of = |s: ogm_store_api::Suggestion| (s.plugin, s.connected, s.configured);
        suggestions.into_iter().map(of).collect()
    };
    c.check(true).await;
    let lamp = ("lamp".to_owned(), vec!["Lamp 5".to_owned()], false);
    let fan = (
        "fan".to_owned(),
        vec!["USB device 2222:0001".to_owned()],
        false,
    );
    assert_eq!(suggested(&c).await, [lamp.clone(), fan.clone()]);
    c.install("lamp").await.unwrap();
    assert_eq!(
        suggested(&c).await,
        std::slice::from_ref(&fan),
        "also before the restart"
    );
    c.call("dismiss", json!({"id": "fan"})).await.unwrap();
    assert_eq!(suggested(&s.start()).await, []);
    // Who removes one does not want it offered.
    c.done("remove", json!({"id": "lamp"})).await;
    assert_eq!(suggested(&s.start()).await, []);
    // Installing it says otherwise.
    c.install("lamp").await.unwrap();
    let records = s.base.join("data/plugin-store/installed.json");
    let records: Value = serde_json::from_slice(&std::fs::read(records).unwrap()).unwrap();
    assert_eq!(records["declined"], json!(["fan"]));
}

/// The new package has no plugins in it, but the settings of the old one are there.
#[tokio::test]
async fn after_an_upgrade() {
    let s = setup("upgrade");
    s.config(
        "[plugins]\ndisabled = [\"fan\"]\n[devices]\nmanaged = [\"lamp:usb-1\", \"gone:1\", \"fan:1\"]\n",
    );
    s.server.index(&[
        listed("OpenGearManager", "lamp", &[]),
        listed("OpenGearManager", "deck", &[]),
        listed("OpenGearManager", "unused", &[]),
        listed("somebody", "fan", &[]),
    ]);
    let config = s.base.join("config/plugins");
    std::fs::create_dir_all(config.join("deck")).unwrap();
    std::fs::write(config.join("deck/x.toml"), "").unwrap();
    std::fs::create_dir_all(config.join("unused")).unwrap();
    let c = s.start();
    c.check(true).await;
    let missing = c.state().await.suggestions;
    let ids: Vec<_> = missing
        .iter()
        .map(|s| (s.plugin.as_str(), s.configured))
        .collect();
    assert_eq!(ids, [("lamp", true), ("deck", true)]);
    // One that is in no list is at least mentioned.
    assert_eq!(c.state().await.unknown, ["gone"]);
    c.call("dismiss", json!({"id": "gone"})).await.unwrap();
    assert!(c.state().await.unknown.is_empty());
    c.install("lamp").await.unwrap();
    c.call("dismiss", json!({"id": "deck"})).await.unwrap();
    assert!(c.state().await.suggestions.is_empty());
}

#[tokio::test]
async fn when_nothing_may_change() {
    let mut s = setup("blocked");
    s.blocked = Some("an administrator does that".into());
    let c = s.start();
    assert_eq!(c.state().await.blocked, s.blocked);
    for (method, params) in [
        ("install", json!({"listed": {"id": "lamp"}})),
        ("update", json!({"id": "lamp"})),
        ("rollback", json!({"id": "lamp"})),
        ("remove", json!({"id": "lamp"})),
        ("dismiss", json!({"id": "lamp"})),
        ("source.add", json!({"repository": FAN})),
        ("source.remove", json!({"repository": FAN})),
        ("set_checks", json!({"enabled": false})),
    ] {
        let e = c.call(method, params).await.unwrap_err();
        assert_eq!(e.code, RpcError::UNSUPPORTED, "{method}");
        assert!(e.message.contains("administrator"), "{method}");
    }
    assert_eq!(
        c.call("restart", Value::Null).await.unwrap_err().code,
        RpcError::UNSUPPORTED
    );
    assert!(c.call("nonsense", Value::Null).await.is_err());
    assert!(c.call("install", json!({"listed": {}})).await.is_err());
}

#[tokio::test]
async fn one_at_a_time() {
    let s = setup("busy");
    let c = Arc::new(s.online().await);
    let (name, _) = library("lamp", "0.1.0");
    s.server
        .put(&format!("/stored/lamp/0.1.0/{name}"), Answer::Silent);
    let first = tokio::spawn({
        let c = c.clone();
        async move { c.install("lamp").await }
    });
    let mut job = None;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        job = c.state().await.job.filter(|j| j.total > 0);
        if job.is_some() {
            break;
        }
    }
    assert!(job.is_some_and(|j| j.what == "The lamp"));
    let e = c.error("install", json!({"listed": {"id": "lamp"}})).await;
    assert!(e.contains("another plugin"), "{e}");
    // Not in the way of an app that opens.
    c.check(false).await;
    first.await.unwrap().unwrap_err();
    assert_eq!(c.state().await.job, None);
    s.assert_untouched(&[]);
}

/// The program really looks at GitHub over TLS.
#[test]
fn defaults() {
    let settings = Settings::default();
    assert!(
        settings
            .index
            .starts_with("https://raw.githubusercontent.com/OpenGearManager/")
    );
    assert!(
        settings
            .releases
            .starts_with("https://github.com/OpenGearManager/")
    );
    assert!(!settings.loopback && settings.github.is_none());
    let v: UsbId = UsbId::vendor(0x046d);
    let known = ogm_store::known_manifests(None);
    assert!(known.iter().any(|m| m.id == "logitech" && m.usb_ids == [v]));
}
