// SPDX-License-Identifier: MIT
//! Daemon serving the client API over the real local socket / named pipe.

use std::time::Duration;

use ogm_daemon::{DaemonOptions, run};
use ogm_platform::{Endpoint, Paths, Scope};
use ogm_plugin_api::{DeviceId, Event, Values};
use ogm_plugins::PluginFolder;
use ogm_protocol::actions::{ActionsDocument, Instance, Link, PartKind, PortRef};
use ogm_protocol::api::{Api, ApiClient};
use ogm_protocol::rpc::RpcError;
use serde_json::json;

/// A plugin folder under `base` with a copy of the dummy plugin library.
fn dummy_plugin_folder(base: &std::path::Path, tag: &str) -> PluginFolder {
    let dir = base.join("plugins");
    ogm_plugins::testing::dummy_library_copy(&dir, tag);
    PluginFolder::new(dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_serves_clients() {
    let tag = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let base = std::env::temp_dir().join(format!("ogm-daemon-test-{tag}"));
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    // The dummy plugin as a library, in a folder of this test.
    let plugins = vec![dummy_plugin_folder(&base, "serve")];
    std::fs::write(paths.main_config(), "[plugins]\ndummy_devices = 2\n[devices]\nmanaged = [\"dummy:virtual:DUMMY0000\", \"dummy:virtual:DUMMY0001\"]\n").unwrap();
    let endpoint = if cfg!(windows) {
        Endpoint::Pipe(format!("ogm-test-{tag}"))
    } else {
        Endpoint::Path(paths.runtime_dir.join("ogm.sock"))
    };

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let daemon = tokio::spawn(run(
        DaemonOptions {
            agents: None,
            scope: Scope::User,
            paths: paths.clone(),
            endpoint: endpoint.clone(),
            plugin_folders: Some(plugins.clone()),
            store: Default::default(),
        },
        async {
            let _ = stop_rx.await;
        },
    ));

    // Wait for the listener.
    let mut conn = None;
    for _ in 0..50 {
        if let Ok(c) = ogm_platform::connect(&endpoint).await {
            conn = Some(c);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (r, w) = conn.expect("daemon did not start");
    let client = ApiClient::connect(r, w);

    let status = client.status().await.unwrap();
    assert_eq!(status.mode, "daemon");
    let listed = client.plugins().await.unwrap();
    assert_eq!(listed[0].manifest.id, "dummy");
    assert_eq!(
        listed[0].source.as_ref().map(|s| s.transport),
        Some(ogm_plugin_api::PluginTransport::Library)
    );
    let devices = client.devices().await.unwrap();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|d| d.open));

    let mut events = client.subscribe().await.unwrap();
    let id = DeviceId::from_raw("dummy:virtual:DUMMY0001");
    let mut v = Values::new();
    v.insert("pointer.dpi".into(), json!(800));
    client.set(&id, &v, true).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
        Ok(Some(Event::SettingsChanged { device, values, .. })) => {
            assert_eq!(device, id);
            assert_eq!(values["pointer.dpi"], json!(800));
        }
        other => panic!("expected settings event, got {other:?}"),
    }
    let file = paths.devices_dir().join("dummy_virtual_DUMMY0001.toml");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("dpi = 800")
    );

    // Hot reload of an edited file.
    std::fs::write(&file, "[pointer]\ndpi = 2400\n").unwrap();
    let mut reloaded = false;
    for _ in 0..50 {
        let got = client.get(&id, &["pointer.dpi".into()]).await.unwrap();
        if got["pointer.dpi"] == json!(2400) {
            reloaded = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(reloaded, "hot reload did not apply");

    let mut bad = Values::new();
    bad.insert("pointer.dpi".into(), json!(801));
    let err = client.set(&id, &bad, true).await.unwrap_err();
    assert_eq!(err.code, RpcError::VALIDATION);

    assert_eq!(
        client.action(&id, "echo", json!("hi")).await.unwrap(),
        json!("hi")
    );

    // A second daemon on the same endpoint is refused.
    let second = run(
        DaemonOptions {
            agents: None,
            scope: Scope::User,
            paths: paths.clone(),
            endpoint: endpoint.clone(),
            plugin_folders: Some(plugins.clone()),
            store: Default::default(),
        },
        std::future::pending(),
    )
    .await;
    assert!(second.is_err());

    // Stopping, with the client still connected: bounded, the connection ends, and the
    // plugin library's instance is destroyed (the library allows one per process, so a new
    // one can be created).
    let started = std::time::Instant::now();
    stop_tx.send(()).unwrap();
    daemon.await.unwrap().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let err = client.status().await.unwrap_err();
    assert_eq!(err.code, RpcError::CONNECTION_CLOSED);
    let file = plugins[0]
        .path
        .join(ogm_plugins::testing::library_file_name(
            "ogm_plugin_dummy_serve",
        ));
    let again = ogm_plugins::Library::open(&file).unwrap();
    again
        .create(Default::default())
        .await
        .expect("the instance was destroyed");
    std::fs::remove_dir_all(&base).ok();
}

/// A core whose plugin hangs in closing a device, still held by someone (a client): the
/// shutdown returns in time anyway, says what did not finish, and the library is stopped.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_is_bounded_when_a_plugin_hangs() {
    let base = std::env::temp_dir().join(format!("ogm-daemon-hang-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        "[plugins.config.dummy]\ndevices = 1\nclose_delay_ms = 600000\n\
         [devices]\nmanaged = [\"dummy:virtual:DUMMY0000\"]\n",
    )
    .unwrap();
    let plugins = vec![dummy_plugin_folder(&base, "hang")];
    let (core, warnings) = ogm_daemon::build_core_with_plugins(&paths, "direct", Some(plugins))
        .await
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let client: std::sync::Arc<dyn Api> = core.clone();
    assert!(client.devices().await.unwrap()[0].open);

    let started = std::time::Instant::now();
    let warnings = core.shutdown(Duration::from_secs(2)).await;
    let took = started.elapsed();
    assert!(took < Duration::from_millis(2500), "{took:?}");
    assert!(
        warnings.iter().any(|w| w.contains("did not close")),
        "{warnings:?}"
    );
    // The library was destroyed all the same (its own `destroy` is bounded too).
    let file = base
        .join("plugins")
        .join(ogm_plugins::testing::library_file_name(
            "ogm_plugin_dummy_hang",
        ));
    let again = ogm_plugins::Library::open(&file).unwrap();
    again
        .create(Default::default())
        .await
        .expect("the instance was destroyed");
    // The core opens nothing again and answers with errors.
    let id = DeviceId::from_raw("dummy:virtual:DUMMY0000");
    assert!(client.get(&id, &[]).await.is_err());
    drop((client, core));
    std::fs::remove_dir_all(&base).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn unprivileged_callers_are_restricted() {
    use ogm_protocol::agent::AgentRegistry;
    use ogm_protocol::api::{ApiServer, Caller};
    use ogm_protocol::rpc::Peer;
    use std::sync::Arc;

    let base = std::env::temp_dir().join(format!("ogm-auth-test-{}", std::process::id()));
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        "[plugins]\ndummy_devices = 1\n[devices]\nmanaged = [\"dummy:virtual:DUMMY0000\"]\n",
    )
    .unwrap();
    let folders = vec![dummy_plugin_folder(&base, "auth")];
    let (core, _) = ogm_daemon::build_core_with_plugins(&paths, "test", Some(folders))
        .await
        .unwrap();

    let (a, b) = tokio::io::duplex(64 * 1024);
    let (ar, aw) = tokio::io::split(a);
    let (br, bw) = tokio::io::split(b);
    let caller = Caller {
        privileged: false,
        session: Some(2),
    };
    Peer::start(
        ar,
        aw,
        ApiServer::for_caller(core, caller, Some(Arc::new(AgentRegistry::default()))),
    );
    let client = ApiClient::connect(br, bw);
    let id = DeviceId::from_raw("dummy:virtual:DUMMY0000");

    // Ordinary settings and reads are fine.
    let mut v = Values::new();
    v.insert("pointer.dpi".into(), json!(1600));
    client.set(&id, &v, false).await.unwrap();
    // Privileged settings and agent registration are not.
    let mut v = Values::new();
    v.insert("advanced.firmware_mode".into(), json!("safe"));
    let err = client.set(&id, &v, false).await.unwrap_err();
    assert_eq!(err.code, RpcError::PERMISSION_DENIED);
    let err = client
        .peer()
        .call("agent.register", serde_json::Value::Null)
        .await
        .unwrap_err();
    assert_eq!(err.code, RpcError::PERMISSION_DENIED);
    // Nor is changing which devices OGM manages.
    let err = client
        .set_management(&id, ogm_plugin_api::Management::Paused)
        .await
        .unwrap_err();
    assert_eq!(err.code, RpcError::PERMISSION_DENIED);
    let _ = std::fs::remove_dir_all(&base);
}

/// Records what the daemon asks its desktop agent to do.
struct RecordingAgent(std::sync::Mutex<Vec<serde_json::Value>>);

#[async_trait::async_trait]
impl ogm_protocol::api::AgentPerformer for RecordingAgent {
    async fn perform(&self, action: serde_json::Value) -> Result<serde_json::Value, RpcError> {
        self.0.lock().unwrap().push(action);
        Ok(serde_json::Value::Null)
    }

    async fn query(&self, query: serde_json::Value) -> Result<serde_json::Value, RpcError> {
        assert_eq!(query, json!({"type": "apps"}));
        Ok(json!([{"id": "edit", "name": "Editor"}]))
    }
}

/// As on the Windows service: the daemon cannot reach the desktop, so the desktop actions of
/// the actions library (an action provider) go to the agent that registered.
#[tokio::test(flavor = "multi_thread")]
async fn provider_desktop_actions_go_to_the_agent() {
    use std::sync::Arc;

    let base = std::env::temp_dir().join(format!("ogm-agent-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let paths = Paths {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        runtime_dir: base.join("run"),
    };
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.main_config(),
        "[plugins]\ndummy_devices = 1\n[devices]\nmanaged = [\"dummy:virtual:DUMMY0000\"]\n",
    )
    .unwrap();
    let folder = dummy_plugin_folder(&base, "agent");
    ogm_plugins::testing::plugin_library_copy("ogm-plugin-actions", &folder.path, "agent");
    let endpoint = if cfg!(windows) {
        Endpoint::Pipe(format!("ogm-agent-test-{}", std::process::id()))
    } else {
        Endpoint::Path(paths.runtime_dir.join("ogm.sock"))
    };
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let daemon = tokio::spawn(run(
        DaemonOptions {
            agents: Some(Arc::new(ogm_protocol::agent::AgentRegistry::new(None))),
            scope: Scope::User,
            paths: paths.clone(),
            endpoint: endpoint.clone(),
            plugin_folders: Some(vec![folder]),
            store: Default::default(),
        },
        async {
            let _ = stop_rx.await;
        },
    ));
    let mut conn = None;
    for _ in 0..50 {
        if let Ok(c) = ogm_platform::connect(&endpoint).await {
            conn = Some(c);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (r, w) = conn.expect("daemon did not start");
    let client = ApiClient::connect(r, w);
    let agent = Arc::new(RecordingAgent(Default::default()));
    client.register_agent(agent.clone()).await.unwrap();

    // The provider asks the agent for the installed programs. It started before the agent
    // came, so it asks again after a while.
    let mut offered = false;
    for _ in 0..200 {
        let types = json!(client.actions_types().await.unwrap());
        offered = types.to_string().contains("\"Editor\"");
        if offered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(offered, "the agent's programs are not offered");

    // A key of the dummy types text.
    let id = DeviceId::from_raw("dummy:virtual:DUMMY0000");
    let mut text = Instance::new("hello", "actions/text");
    text.settings = json!({"text": "hello"});
    let doc = ActionsDocument {
        instances: vec![text],
        links: vec![Link::new(
            "hello",
            PortRef::new("run"),
            id.clone(),
            "k1",
            PartKind::Press,
        )],
        ..Default::default()
    };
    client.actions_set(&doc).await.unwrap();
    client
        .action(&id, "sim.press", json!({"control": "k1"}))
        .await
        .unwrap();
    for _ in 0..100 {
        if !agent.0.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        *agent.0.lock().unwrap(),
        vec![json!({"type": "text", "value": "hello"})]
    );

    stop_tx.send(()).unwrap();
    daemon.await.unwrap().unwrap();
    std::fs::remove_dir_all(&base).ok();
}
