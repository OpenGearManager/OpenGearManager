// SPDX-License-Identifier: MIT
//! All OS-specific integration of OpenGearManager lives here (see docs/PLAN.md §3.12):
//! paths, client IPC, service management, privileges, udev rules.
//!
//! Every function compiles on every OS. Where an OS is not implemented, functions return
//! [`std::io::ErrorKind::Unsupported`] instead of failing to build.

pub mod env;
pub mod ipc;
pub mod migrate;
pub mod paths;
pub mod privilege;
pub mod service;
pub mod udev;
pub mod usb;

pub use ipc::{Conn, Endpoint, Listener, PeerInfo, connect, console_session, listen};
pub use migrate::{Uses, migrate};
pub use paths::{Paths, Scope};
