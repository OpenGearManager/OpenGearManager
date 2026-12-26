// SPDX-License-Identifier: MIT
//! Calls of the audio mixer (docs/MIXER.md of ogm-plugin-mixer §6). Its errors are one text that begins with
//! the kind of error: `stale: …`, `invalid: channels[0].name: …`, `off: …`.

use ogm_mixer_model::PLUGIN_ID;
use ogm_mixer_model::backend::{Hrir, Levels};
use ogm_mixer_model::model::{Assign, Document, Op, Snapshot, Status};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::client::{Call, Client};

#[derive(Clone)]
pub struct MixerClient(pub(super) Client);

/// The document's number after a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub revision: u64,
}

impl MixerClient {
    pub fn get(&self) -> Call<Snapshot> {
        self.0.extension(PLUGIN_ID, "get", ())
    }

    /// Replaces the document. Fails as `stale` if `revision` is given and not current.
    pub fn set(&self, document: &Document, revision: Option<u64>) -> Call<Revision> {
        let mut params = json!({ "document": document });
        if let Some(revision) = revision {
            params["revision"] = revision.into();
        }
        self.0.extension(PLUGIN_ID, "set", params)
    }

    /// Live changes: all of them or none.
    pub fn patch(&self, ops: &[Op]) -> Call<Revision> {
        self.0.extension(PLUGIN_ID, "patch", json!({ "ops": ops }))
    }

    pub fn status(&self) -> Call<Status> {
        self.0.extension(PLUGIN_ID, "status", ())
    }

    /// Sends a program to a channel, now or (`remember`) always.
    pub fn assign(&self, assign: &Assign) -> Call<Revision> {
        self.0.extension(PLUGIN_ID, "assign", assign)
    }

    /// The highest peaks since the last call. Asking keeps the metering on.
    pub fn levels(&self) -> Call<Levels> {
        self.0.extension(PLUGIN_ID, "levels", ())
    }

    pub fn hrirs(&self) -> Call<Vec<Hrir>> {
        self.0.extension(PLUGIN_ID, "hrirs", ())
    }
}
