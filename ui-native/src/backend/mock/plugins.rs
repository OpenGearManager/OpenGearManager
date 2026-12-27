// SPDX-License-Identifier: MIT
//! The service that installs plugins, made up: it changes what it says and loads nothing.

use ogm_plugin_api::PluginTransport;
use ogm_protocol::api::PluginInfo;
use ogm_protocol::rpc::{RpcError, params, to_value};
use ogm_store_api::{self as store, *};
use serde_json::Value;

/// What a repository offers besides those of the list.
const CUSTOM: &str = "https://github.com/somebody/ogm-plugin-lamp";

pub struct MockPlugins {
    /// For tests and pictures to change.
    pub state: State,
}

fn listed(id: &str, name: &str, description: &str) -> Entry {
    Entry {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        origin: Origin::OpenGearManager,
        repository: Some(format!(
            "https://github.com/OpenGearManager/ogm-plugin-{id}"
        )),
        ..Entry::default()
    }
}

fn installed(version: &str, keeper: Keeper) -> Installed {
    Installed {
        version: version.into(),
        keeper,
        path: None,
        pending: None,
        previous: None,
        hides: None,
        problem: None,
        todo: Vec::new(),
    }
}

impl MockPlugins {
    /// Nothing but the list, and a daemon that can restart.
    pub fn new(loaded: &[PluginInfo]) -> Self {
        let mut plugins = vec![
            listed(
                "logitech",
                "Logitech (HID++)",
                "Mice, keyboards and headsets that speak HID++ 2.0",
            ),
            listed(
                "mixer",
                "Audio mixer",
                "Channels with their own volume, equalizer and output devices (PipeWire)",
            ),
            listed("nvidia", "NVIDIA GPU", "Monitoring, tuning and fan control"),
            listed(
                "steelseries",
                "SteelSeries Arctis",
                "Arctis headsets: sidetone, microphone, equalizer, battery, ChatMix",
            ),
            listed(
                "streamdeck",
                "Elgato Stream Deck",
                "Keys, dials and screens",
            ),
        ];
        for p in loaded {
            let m = &p.manifest;
            let library = (p.source.as_ref())
                .is_some_and(|s| s.transport == PluginTransport::Library && m.id != "actions");
            let keeper = if library { Keeper::Ogm } else { Keeper::System };
            let mut now = installed(&m.version, keeper);
            now.path = library.then(|| {
                let name = format!("libogm_plugin_{}.so", m.id);
                format!("/home/user/.local/share/ogm/plugins/{name}")
            });
            match plugins.iter_mut().find(|e| e.id == m.id) {
                Some(entry) => entry.installed = Some(now),
                None => plugins.push(Entry {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    description: m.description.clone(),
                    origin: Origin::OpenGearManager,
                    installed: Some(now),
                    ..Entry::default()
                }),
            }
        }
        Self {
            state: State {
                plugins,
                ogm: Ogm {
                    version: env!("CARGO_PKG_VERSION").into(),
                    ..Ogm::default()
                },
                checks: true,
                checked: Some(1_800_000_000),
                can_restart: true,
                ..State::default()
            },
        }
    }

    /// As after an update to the first version without plugins in the package.
    pub fn upgraded(&mut self) {
        for id in ["logitech", "nvidia", "streamdeck"] {
            self.entry(id).installed = None;
            self.state.suggestions.push(Suggestion {
                plugin: id.into(),
                connected: Vec::new(),
                configured: true,
            });
        }
    }

    pub fn entry(&mut self, id: &str) -> &mut Entry {
        let mut plugins = self.state.plugins.iter_mut();
        plugins.find(|e| e.id == id).expect("a plugin")
    }

    fn known(&mut self, id: &str) -> Result<&mut Entry, RpcError> {
        let mut plugins = self.state.plugins.iter_mut();
        let entry = plugins.find(|e| e.id == id);
        entry.ok_or_else(|| {
            let text = format!("`{id}` is not installed");
            RpcError::new(RpcError::NOT_FOUND, text)
        })
    }

    /// `trust` as the daemon wants it.
    fn put(&mut self, id: &str, trust: Option<String>) -> Result<Value, RpcError> {
        self.state.suggestions.retain(|s| s.plugin != id);
        let entry = self.known(id)?;
        if entry.origin.needs_consent() && trust != entry.repository {
            let text = "say first that you trust the repository";
            return Err(RpcError::new(RpcError::VALIDATION, text));
        }
        let version = entry.latest.clone().unwrap_or_else(|| "0.1.0".into());
        let mut now = installed(&version, Keeper::Ogm);
        now.previous = (entry.installed.as_ref()).map(|i| i.version.clone());
        now.pending = Some(if now.previous.is_some() {
            Pending::Change
        } else {
            Pending::Start
        });
        entry.update = false;
        entry.installed = Some(now);
        self.done(id)
    }

    fn done(&mut self, id: &str) -> Result<Value, RpcError> {
        let entry = self.known(id)?;
        let done = Done {
            id: id.into(),
            name: entry.name.clone(),
            version: entry.installed.as_ref().map(|i| i.version.clone()),
            restart_needed: true,
            todo: Vec::new(),
        };
        self.state.restart_needed = true;
        to_value(done)
    }

    fn preview(repository: &str) -> Result<Preview, RpcError> {
        if repository.trim_end_matches('/') != CUSTOM {
            let text = format!("{repository} has no release with a plugin for OGM");
            return Err(RpcError::new(RpcError::NOT_FOUND, text));
        }
        Ok(Preview {
            repository: CUSTOM.into(),
            origin: Origin::Custom,
            id: "lamp".into(),
            name: "Desk lamp".into(),
            description: "Lamps of somebody's making".into(),
            version: "1.2.0".into(),
            license: "MIT".into(),
            size: 4_300_000,
            problem: None,
        })
    }

    fn add(&mut self, preview: Preview) {
        if self.state.sources.iter().any(|s| s.repository == CUSTOM) {
            return;
        }
        self.state.sources.push(Source {
            repository: preview.repository.clone(),
            plugin: Some(preview.id.clone()),
            problem: None,
        });
        self.state.plugins.push(Entry {
            id: preview.id,
            name: preview.name,
            description: preview.description,
            origin: preview.origin,
            repository: Some(preview.repository),
            latest: Some(preview.version),
            ..Entry::default()
        });
    }

    pub fn call(&mut self, method: &str, p: Value) -> Result<Value, RpcError> {
        match method {
            store::STATE | store::CHECK => to_value(&self.state),
            store::INSPECT => {
                let store::Repository { repository } = params(p)?;
                to_value(Self::preview(&repository)?)
            }
            store::INSTALL => match params(p)? {
                Install::Listed { id, trust } => self.put(&id, trust),
                Install::Repository { repository, trust } => {
                    let preview = Self::preview(&repository)?;
                    self.add(preview);
                    self.put("lamp", trust)
                }
                Install::File { path } => {
                    let text = format!("{path}: this is not a plugin library");
                    Err(RpcError::new(RpcError::PLUGIN, text))
                }
            },
            store::UPDATE => {
                let Plugin { id } = params(p)?;
                let trust = self.known(&id)?.repository.clone();
                self.put(&id, trust)
            }
            store::ROLLBACK => {
                let Plugin { id } = params(p)?;
                let entry = self.known(&id)?;
                let now = entry.installed.as_mut();
                if let Some(now) = now
                    && let Some(previous) = now.previous.take()
                {
                    let version = std::mem::replace(&mut now.version, previous);
                    now.previous = Some(version);
                    now.pending = None;
                    entry.update = true;
                }
                self.done(&id)
            }
            store::REMOVE => {
                let Plugin { id } = params(p)?;
                self.known(&id)?.installed = None;
                self.done(&id)
            }
            store::DISMISS => {
                let Plugin { id } = params(p)?;
                self.state.suggestions.retain(|s| s.plugin != id);
                self.state.unknown.retain(|u| *u != id);
                Ok(Value::Null)
            }
            store::ADD_SOURCE => {
                let store::Repository { repository } = params(p)?;
                self.add(Self::preview(&repository)?);
                Ok(Value::Null)
            }
            store::REMOVE_SOURCE => {
                let store::Repository { repository } = params(p)?;
                self.state.sources.retain(|s| s.repository != repository);
                let from = |e: &Entry| e.repository.as_ref() == Some(&repository);
                (self.state.plugins).retain(|e| !(from(e) && e.installed.is_none()));
                Ok(Value::Null)
            }
            store::SET_CHECKS => {
                let Checks { enabled } = params(p)?;
                self.state.checks = enabled;
                Ok(Value::Null)
            }
            store::RESTART => {
                self.state.restart_needed = false;
                for entry in &mut self.state.plugins {
                    if let Some(installed) = &mut entry.installed {
                        installed.pending = None;
                    }
                }
                Ok(Value::Null)
            }
            other => Err(RpcError::method_not_found(other)),
        }
    }
}
