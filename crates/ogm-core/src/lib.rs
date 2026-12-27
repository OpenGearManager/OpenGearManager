// SPDX-License-Identifier: MIT
//! Core of OpenGearManager: opens devices, applies stored settings, persists
//! changes to config files, hot-reloads them, runs the actions router (`actions.toml`,
//! action providers), and implements the client [`Api`].
//!
//! Used by the daemon and by the CLI's `--direct` mode.
//!
//! [`Api`]: ogm_protocol::api::Api

pub mod config;
mod core;
pub mod extension;
pub mod service;

pub use crate::core::{Core, CoreOptions, CoreParts, host_error_to_rpc, router_error_to_rpc};
pub use config::{ConfigStore, DaemonConfig, MainConfig, PluginsConfig, UpdatesConfig};
pub use extension::{Extension, GroupsChanged};
pub use ogm_actions::Router;
pub use service::Service;
