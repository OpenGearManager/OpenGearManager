// SPDX-License-Identifier: MIT
//! Installing plugins, and what other pages say about it.

use ogm_store_api::{Installed, Job, Keeper, Origin, Release, Source, Suggestion, Todo};
use ogm_ui::backend::mock::MockBackend;
use ogm_ui::backend::mock::plugins::MockPlugins;

use super::Step::{self, Click, Keys, Show, Type};

const PAGE: &str = "plugins-page";
const PLUGINS: &str = "#page=plugins";
const LAMP: &str = "https://github.com/somebody/ogm-plugin-lamp";

type State = (
    &'static str,
    &'static str,
    fn() -> MockBackend,
    &'static [Step],
);

pub const STATES: &[State] = &[
    (
        "get-plugins",
        PLUGINS,
        demo,
        &[Show(PAGE, "available-steelseries")],
    ),
    (
        "get-plugins-restart",
        PLUGINS,
        demo,
        &[
            Show(PAGE, "available-steelseries"),
            Click("install-steelseries"),
            Step::Scroll(PAGE, -5000.),
        ],
    ),
    ("get-plugins-updates", PLUGINS, updates, &[]),
    (
        "get-plugins-sources",
        PLUGINS,
        sources,
        &[Show(PAGE, "look-now")],
    ),
    (
        "get-plugins-add",
        PLUGINS,
        demo,
        &[Show(PAGE, "add-repository"), Click("add-repository")],
    ),
    (
        "get-plugins-add-found",
        PLUGINS,
        demo,
        &[
            Show(PAGE, "add-repository"),
            Click("add-repository"),
            Type(LAMP),
            Keys("enter"),
        ],
    ),
    (
        "get-plugins-add-wrong",
        PLUGINS,
        demo,
        &[
            Show(PAGE, "add-repository"),
            Click("add-repository"),
            Type("https://github.com/somebody/something"),
            Keys("enter"),
        ],
    ),
    (
        "get-plugins-trust",
        PLUGINS,
        sources,
        &[Show(PAGE, "install-lamp"), Click("install-lamp")],
    ),
    (
        "get-plugins-remove",
        PLUGINS,
        demo,
        &[Click("remove-streamdeck")],
    ),
    (
        "get-plugins-failed",
        PLUGINS,
        demo,
        &[
            Step::Daemon(|mock| {
                let text = "`libogm_plugin_steelseries-linux-x86_64.so` of \
                        https://github.com/OpenGearManager/ogm-plugin-steelseries: its checksum \
                        is not the one the release gives; the file is damaged or was exchanged";
                let e = ogm_protocol::rpc::RpcError::new(ogm_protocol::rpc::RpcError::PLUGIN, text);
                mock.fail_next("ogm.plugins/install", e);
            }),
            Show(PAGE, "available-steelseries"),
            Click("install-steelseries"),
            Step::Scroll(PAGE, -5000.),
        ],
    ),
    (
        "get-plugins-progress",
        PLUGINS,
        busy,
        &[Show(PAGE, "plugin-progress")],
    ),
    (
        "get-plugins-blocked",
        PLUGINS,
        blocked,
        &[Show(PAGE, "plugins-blocked")],
    ),
    ("get-plugins-upgraded", PLUGINS, upgraded, &[]),
    ("devices-upgraded", "#page=devices", upgraded, &[]),
    ("devices-unknown", "#page=devices", unknown, &[]),
    ("devices-suggestion", "#page=devices", suggestion, &[]),
    ("devices-none", "#page=devices", nothing, &[]),
    ("status-update", "#page=status", updates, &[]),
    ("status-package", "#page=status", packaged, &[]),
];

fn with(change: impl FnOnce(&mut MockPlugins)) -> MockBackend {
    let mock = MockBackend::demo();
    mock.with_store(change);
    mock
}

fn demo() -> MockBackend {
    with(|_| {})
}

fn nvidia(s: &mut MockPlugins) -> &mut Installed {
    s.entry("nvidia").installed.as_mut().expect("in the demo")
}

fn updates() -> MockBackend {
    with(|s| {
        let logitech = s.entry("logitech");
        (logitech.latest, logitech.update) = (Some("0.2.0".into()), true);
        let deck = s
            .entry("streamdeck")
            .installed
            .as_mut()
            .expect("in the demo");
        deck.previous = Some("0.0.9".into());
        let folder = "/home/user/.local/share/ogm/plugin-store/system/nvidia";
        let to = "/usr/lib/opengearmanager/ogm-nvidia-helper";
        nvidia(s).todo.push(Todo {
            text: format!(
                "Only an administrator can install some files of this plugin: {to} (Tunes the \
                 GPU as root for the plugin). The plugin runs without them, but with less."
            ),
            commands: vec![
                format!("sudo install -Dm755 '{folder}/ogm-nvidia-helper' {to}"),
                "sudo systemctl daemon-reload".into(),
                "sudo systemctl enable --now ogm-nvidia-helper.socket".into(),
                "systemctl --user restart ogm".into(),
            ],
        });
        s.state.ogm.update = Some(Release {
            version: "0.2.0".into(),
            url: "https://github.com/OpenGearManager/OpenGearManager/releases/latest".into(),
        });
    })
}

fn sources() -> MockBackend {
    with(|s| {
        let mut lamp = s.entry("steelseries").clone();
        lamp.id = "lamp".into();
        lamp.name = "Desk lamp".into();
        lamp.description = "Lamps of somebody's making".into();
        lamp.repository = Some(LAMP.into());
        lamp.origin = Origin::Custom;
        lamp.latest = Some("1.2.0".into());
        s.state.plugins.push(lamp);
        s.entry("steelseries").unavailable = Some("there is no build for this system".into());
        s.state.sources = vec![
            Source {
                repository: LAMP.into(),
                plugin: Some("lamp".into()),
                problem: None,
            },
            Source {
                repository: "https://plugins.example.org/fan".into(),
                plugin: None,
                problem: Some("it was not looked up yet".into()),
            },
        ];
        s.state.check_errors =
            vec!["https://plugins.example.org/fan: cannot connect: no route to host".into()];
    })
}

fn busy() -> MockBackend {
    with(|s| {
        s.state.job = Some(Job {
            what: "SteelSeries Arctis".into(),
            done: 4_100_000,
            total: 11_143_616,
        });
    })
}

fn blocked() -> MockBackend {
    with(|s| {
        s.state.blocked = Some(
            "This service runs as administrator, so it only uses plugins from its own folder. An \
             administrator can put plugin libraries into the folder `plugins` beside ogmd and \
             restart the service."
                .into(),
        );
        for entry in &mut s.state.plugins {
            if let Some(installed) = &mut entry.installed {
                installed.keeper = Keeper::System;
            }
        }
    })
}

fn upgraded() -> MockBackend {
    let mock = MockBackend::new(Vec::new());
    mock.with_store(MockPlugins::upgraded);
    mock
}

fn unknown() -> MockBackend {
    with(|s| s.state.unknown = vec!["lamp".into()])
}

fn suggestion() -> MockBackend {
    with(|s| {
        s.state.suggestions.push(Suggestion {
            plugin: "steelseries".into(),
            connected: vec!["Arctis Nova Pro Wireless".into()],
            configured: false,
        });
    })
}

fn nothing() -> MockBackend {
    MockBackend::new(Vec::new())
}

fn packaged() -> MockBackend {
    with(|s| s.state.ogm.package_manager = Some("pacman".into()))
}
