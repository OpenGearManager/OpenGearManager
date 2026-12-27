// SPDX-License-Identifier: MIT
//! The real `ogmd` in folders of its own: installs a plugin library, starts itself again and
//! loads it. Asks no server.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use ogm_platform::Endpoint;
use ogm_plugin_api::Value;
use ogm_protocol::api::{Api, ApiClient, Status};
use ogm_store_api::{Done, Pending, SERVICE, State};
use serde_json::json;

struct Daemon {
    child: Child,
    base: PathBuf,
    endpoint: Endpoint,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn start() -> Daemon {
    let name = format!("ogm-daemon-store-{}", std::process::id());
    let base = std::env::temp_dir().join(&name);
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("config")).unwrap();
    let config = "[plugins]\ndummy_devices = 1\n[updates]\ncheck = false\n";
    std::fs::write(base.join("config/ogm.toml"), config).unwrap();
    let endpoint = if cfg!(windows) {
        format!("pipe:{name}")
    } else {
        base.join("ogm.sock").display().to_string()
    };
    let child = Command::new(env!("CARGO_BIN_EXE_ogmd"))
        .args(["--scope", "user", "--socket", &endpoint])
        .env("OGM_CONFIG_DIR", base.join("config"))
        .env("OGM_DATA_DIR", base.join("data"))
        .env("OGM_RUNTIME_DIR", base.join("run"))
        .env_remove("OGM_PLUGIN_PATH")
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    Daemon {
        child,
        base,
        endpoint: Endpoint::parse(&endpoint),
    }
}

/// Waits for a daemon that `ok` likes.
async fn connect(endpoint: &Endpoint, ok: impl Fn(&Status) -> bool) -> (ApiClient, Status) {
    for _ in 0..200 {
        if let Ok((r, w)) = ogm_platform::connect(endpoint).await {
            let client = ApiClient::connect(r, w);
            if let Ok(status) = client.status().await
                && ok(&status)
            {
                return (client, status);
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the daemon does not answer");
}

async fn state(client: &ApiClient) -> State {
    let state = client.extension_call(SERVICE, "state", Value::Null).await;
    serde_json::from_value(state.unwrap()).unwrap()
}

/// Whether the dummy runs.
async fn runs(client: &ApiClient) -> bool {
    let plugins = client.plugins().await.unwrap();
    plugins.iter().any(|p| p.manifest.id == "dummy")
}

async fn restart(client: ApiClient) {
    let answer = client.extension_call(SERVICE, "restart", Value::Null).await;
    answer.unwrap();
    // Until it hangs up.
    while client.status().await.is_ok() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn install(path: &Path) -> Value {
    json!({"file": {"path": path}})
}

#[tokio::test(flavor = "multi_thread")]
async fn installs_and_starts_again() {
    if ogm_platform::privilege::is_elevated() {
        eprintln!("skipped: a daemon with these rights installs nothing");
        return;
    }
    let daemon = start();
    let (client, first) = connect(&daemon.endpoint, |_| true).await;
    assert!(!runs(&client).await);
    assert!(state(&client).await.can_restart);

    // Another process of `ogmd` finds out that this is none.
    let broken = daemon.base.join("broken.so");
    std::fs::write(&broken, "no library").unwrap();
    let e = client.extension_call(SERVICE, "install", install(&broken));
    let e = e.await.unwrap_err().message;
    assert!(e.contains("cannot be loaded here"), "{e}");

    let library = ogm_plugins::testing::dummy_library();
    let done = client.extension_call(SERVICE, "install", install(&library));
    let done: Done = serde_json::from_value(done.await.unwrap()).unwrap();
    assert_eq!((done.id.as_str(), done.restart_needed), ("dummy", true));
    assert!(!runs(&client).await, "not before the restart");
    assert!(state(&client).await.restart_needed);

    restart(client).await;
    let (client, second) = connect(&daemon.endpoint, |_| true).await;
    if cfg!(unix) {
        assert_eq!(first.pid, second.pid, "systemd sees the same service");
    }
    assert!(runs(&client).await);
    let now = state(&client).await;
    assert!(!now.restart_needed);
    let dummy = now.plugins.iter().find(|e| e.id == "dummy").unwrap();
    let installed = dummy.installed.as_ref().unwrap();
    assert_eq!((installed.pending, &installed.problem), (None, &None));

    let removed = client.extension_call(SERVICE, "remove", json!({"id": "dummy"}));
    removed.await.unwrap();
    let after = state(&client).await;
    let dummy = after.plugins.iter().find(|e| e.id == "dummy").unwrap();
    let pending = dummy.installed.as_ref().unwrap().pending;
    assert_eq!(pending, Some(Pending::Stop));
    restart(client).await;
    let (client, last) = connect(&daemon.endpoint, |_| true).await;
    assert!(!runs(&client).await);
    if cfg!(windows) {
        // Not a child of this test any more.
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &last.pid.to_string()])
            .status();
    }
}
