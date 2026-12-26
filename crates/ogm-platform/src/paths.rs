// SPDX-License-Identifier: MIT
use std::io;
use std::path::PathBuf;

use crate::env;

/// What the directories are called.
const NAME: &str = "ogm";

/// Whether the daemon runs for one user or system-wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Per-user daemon (Linux default: systemd user service).
    User,
    /// System-wide daemon (Windows default: Windows service).
    System,
}

impl Scope {
    /// Where the daemon normally runs on this OS.
    pub const fn default_daemon() -> Scope {
        if cfg!(windows) {
            Scope::System
        } else {
            Scope::User
        }
    }
}

/// Directories used by OGM.
///
/// | | config | data | runtime (socket) |
/// |---|---|---|---|
/// | Linux user | `$XDG_CONFIG_HOME/ogm` | `$XDG_DATA_HOME/ogm` | `$XDG_RUNTIME_DIR/ogm` |
/// | Linux/BSD system | `/etc/ogm` | `/var/lib/ogm` | `/run/ogm` |
/// | Windows user | `%APPDATA%\ogm\config` | `%APPDATA%\ogm\data` | – (named pipe) |
/// | Windows system | `%ProgramData%\ogm\config` | `%ProgramData%\ogm\data` | – |
/// | macOS user | `~/Library/Application Support/ogm` | same | `…/ogm/run` |
///
/// Overridable with `OGM_CONFIG_DIR`, `OGM_DATA_DIR`, `OGM_RUNTIME_DIR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl Paths {
    pub fn new(scope: Scope) -> io::Result<Paths> {
        let mut p = Self::standard(scope, NAME)?;
        if let Some(v) = env::var_os("OGM_CONFIG_DIR") {
            p.config_dir = v.into();
        }
        if let Some(v) = env::var_os("OGM_DATA_DIR") {
            p.data_dir = v.into();
        }
        if let Some(v) = env::var_os("OGM_RUNTIME_DIR") {
            p.runtime_dir = v.into();
        }
        Ok(p)
    }

    /// The directories of a program called `name`, without the overrides.
    pub(crate) fn standard(scope: Scope, name: &str) -> io::Result<Paths> {
        match scope {
            Scope::User => user_paths(name),
            Scope::System => system_paths(name),
        }
    }

    /// Directory holding one TOML file per device.
    pub fn devices_dir(&self) -> PathBuf {
        self.config_dir.join("devices")
    }

    /// Main config file.
    pub fn main_config(&self) -> PathBuf {
        self.config_dir.join("ogm.toml")
    }
}

fn user_paths(name: &str) -> io::Result<Paths> {
    let dirs = directories::ProjectDirs::from("", "", name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))?;
    let runtime_dir = dirs
        .runtime_dir()
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs.data_local_dir().join("run"));
    Ok(Paths {
        config_dir: dirs.config_dir().to_path_buf(),
        data_dir: dirs.data_dir().to_path_buf(),
        runtime_dir,
    })
}

fn system_paths(name: &str) -> io::Result<Paths> {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join(name);
        Ok(Paths {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            runtime_dir: base.join("run"),
        })
    } else if cfg!(target_os = "macos") {
        Ok(Paths {
            config_dir: format!("/Library/Application Support/{name}").into(),
            data_dir: format!("/Library/Application Support/{name}/data").into(),
            runtime_dir: format!("/var/run/{name}").into(),
        })
    } else {
        Ok(Paths {
            config_dir: format!("/etc/{name}").into(),
            data_dir: format!("/var/lib/{name}").into(),
            runtime_dir: format!("/run/{name}").into(),
        })
    }
}
