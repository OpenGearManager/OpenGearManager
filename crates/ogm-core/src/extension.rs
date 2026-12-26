// SPDX-License-Identifier: MIT
//! Extensions: integration plugins that add settings to devices they work with. The trait
//! lives in `ogm-protocol` so plugins get it from `ogm-plugin-sdk` without the core.

pub use ogm_protocol::extension::{Extension, GroupsChanged};
