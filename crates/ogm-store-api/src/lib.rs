// SPDX-License-Identifier: MIT
//! Installing plugins, as clients see it. The daemon answers these as `extension.call` with
//! `extension` [`SERVICE`] (`ogm_core::Service`), so only privileged callers may, plugins may
//! not, and `ogm-web` logs them.
//!
//! | Method | Params | Result |
//! |---|---|---|
//! | [`STATE`] | – | [`State`]: everything there is to show. Asks no server |
//! | [`CHECK`] | [`Check`] | [`State`], after looking for new versions if that is due or forced |
//! | [`INSPECT`] | [`Repository`] | [`Preview`] of what installing from there would do |
//! | [`INSTALL`] | [`Install`] | [`Done`] |
//! | [`UPDATE`], [`ROLLBACK`], [`REMOVE`] | [`Plugin`] | [`Done`] |
//! | [`DISMISS`] | [`Plugin`] | `null`; do not offer it for connected or configured devices again |
//! | [`ADD_SOURCE`], [`REMOVE_SOURCE`] | [`Repository`] | `null` |
//! | [`SET_CHECKS`] | [`Checks`] | `null` |
//! | [`RESTART`] | – | `null`; then the daemon starts again, which connections do not survive |

use serde::{Deserialize, Serialize};

/// The name for `extension.call`. No plugin can have it: their ids have no dots.
pub const SERVICE: &str = "ogm.plugins";

pub const STATE: &str = "state";
pub const CHECK: &str = "check";
pub const INSPECT: &str = "inspect";
pub const INSTALL: &str = "install";
pub const UPDATE: &str = "update";
pub const ROLLBACK: &str = "rollback";
pub const REMOVE: &str = "remove";
pub const DISMISS: &str = "dismiss";
pub const ADD_SOURCE: &str = "source.add";
pub const REMOVE_SOURCE: &str = "source.remove";
pub const SET_CHECKS: &str = "set_checks";
pub const RESTART: &str = "restart";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Check {
    /// Now, whatever the settings say. Otherwise at most once a day, and not if checks are off.
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// `https://github.com/<owner>/<repository>`, or the address of a folder that has the files
    /// of a release.
    pub repository: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Install {
    /// One of OpenGearManager's list. `trust` as below if [`Origin::needs_consent`].
    Listed {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trust: Option<String>,
    },
    /// From a repository of the user's choice.
    Repository {
        repository: String,
        /// The user was told what a plugin may do and trusts this repository: its address
        /// again, as [`Preview::repository`] has it. The daemon refuses without.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trust: Option<String>,
    },
    /// A library on the daemon's machine.
    File { path: String },
}

/// Where a plugin comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// A repository of the OpenGearManager organization.
    OpenGearManager,
    /// In OpenGearManager's list, but made by somebody else: the owner of the repository.
    Listed { by: String },
    /// A repository the user gave.
    Custom,
    /// A file the user gave, or a library that somebody put into a plugin folder.
    #[default]
    File,
}

impl Origin {
    /// Whether the user has to say that they trust it before it is installed.
    pub fn needs_consent(&self) -> bool {
        *self != Origin::OpenGearManager
    }
}

/// Who put an installed plugin where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Keeper {
    /// OGM installed it for this user and can update and remove it.
    Ogm,
    /// It came with OGM: the system package has it, or it is part of the program.
    System,
    /// Somebody copied it into a plugin folder.
    Hand,
}

/// What the running daemon does not know yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pending {
    /// Installed, and loaded with the next start.
    Start,
    /// Another version runs until then.
    Change,
    /// Removed, and runs until then.
    Stop,
}

/// Something the user has to do, with the commands for it. OGM never does it by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    /// What is missing, and what works without.
    pub text: String,
    /// For a terminal, in this order. May be empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub version: String,
    pub keeper: Keeper,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
    /// The version that a rollback brings back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// A copy with this version in the system's plugin folder, which is not used because the
    /// user's own copy comes first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hides: Option<String>,
    /// Why it does not run although it is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todo: Vec<Todo>,
}

/// A plugin that is installed, or could be.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    /// Why it cannot be installed on this system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The newest version, if it was looked up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    /// `latest` is newer than what is installed, and OGM can install it.
    #[serde(default)]
    pub update: bool,
    /// In `plugins.disabled` of `ogm.toml`.
    #[serde(default)]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<Installed>,
}

/// Why a plugin is offered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// The [`Entry::id`].
    pub plugin: String,
    /// Devices by name: connected, and no plugin here handles them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connected: Vec<String>,
    /// The user has set something up that needs it (a device, or the plugin's own settings), so
    /// it was here before. Often after an update from a package that had plugins in it.
    #[serde(default)]
    pub configured: bool,
}

/// OGM itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ogm {
    pub version: String,
    /// A newer version, and where to read about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Release>,
    /// The package manager that brings new versions of OGM; it is not looked for any then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub url: String,
}

/// What is being installed now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    /// The plugin, or the repository as long as that is not known.
    pub what: String,
    /// Bytes; `total` 0: not downloading.
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Sorted by name.
    pub plugins: Vec<Entry>,
    /// Repositories the user added, with why their plugin is not in `plugins`, if it is not.
    pub sources: Vec<Source>,
    pub suggestions: Vec<Suggestion>,
    /// Ids of plugins that something is set up for as in [`Suggestion::configured`], but that
    /// are not here and in no list: only the user knows where they are from.
    pub unknown: Vec<String>,
    pub ogm: Ogm,
    /// Look for new versions once a day while the app is used.
    pub checks: bool,
    /// When was last looked, in seconds since 1970.
    pub checked: Option<u64>,
    /// What went wrong then.
    pub check_errors: Vec<String>,
    /// Why nothing can be installed here at all.
    pub blocked: Option<String>,
    /// The daemon has to start again to use what is installed.
    pub restart_needed: bool,
    /// [`RESTART`] works.
    pub can_restart: bool,
    pub job: Option<Job>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// What a repository offers, before it is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// The address in its usual form; [`Install::Repository::trust`] wants this.
    pub repository: String,
    pub origin: Origin,
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub license: String,
    /// Bytes to download.
    pub size: u64,
    /// Why it cannot be installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Something was installed, updated, rolled back or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub id: String,
    pub name: String,
    /// The version there is now; `None`: removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub restart_needed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todo: Vec<Todo>,
}
