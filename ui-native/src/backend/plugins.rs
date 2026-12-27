// SPDX-License-Identifier: MIT
//! Calls of the daemon's service that installs plugins (`ogm_store_api`). All privileged.

use ogm_store_api::{
    ADD_SOURCE, CHECK, Check, Checks, DISMISS, Done, INSPECT, INSTALL, Install, Plugin, Preview,
    REMOVE, REMOVE_SOURCE, RESTART, ROLLBACK, Repository, SERVICE, SET_CHECKS, STATE, State,
    UPDATE,
};

use super::client::{Call, Client};

#[derive(Clone)]
pub struct PluginsClient(pub(super) Client);

impl PluginsClient {
    /// Everything there is to show. Asks no server.
    pub fn state(&self) -> Call<State> {
        self.0.extension(SERVICE, STATE, ())
    }

    /// The same after looking for new versions; without `force` only if that is due.
    pub fn check(&self, force: bool) -> Call<State> {
        self.0.extension(SERVICE, CHECK, Check { force })
    }

    pub fn inspect(&self, repository: String) -> Call<Preview> {
        (self.0).extension(SERVICE, INSPECT, Repository { repository })
    }

    pub fn install(&self, what: Install) -> Call<Done> {
        self.0.extension(SERVICE, INSTALL, what)
    }

    pub fn update(&self, id: String) -> Call<Done> {
        self.0.extension(SERVICE, UPDATE, Plugin { id })
    }

    pub fn rollback(&self, id: String) -> Call<Done> {
        self.0.extension(SERVICE, ROLLBACK, Plugin { id })
    }

    pub fn remove(&self, id: String) -> Call<Done> {
        self.0.extension(SERVICE, REMOVE, Plugin { id })
    }

    /// Do not offer it any more.
    pub fn dismiss(&self, id: String) -> Call<()> {
        self.0.extension(SERVICE, DISMISS, Plugin { id })
    }

    pub fn add_source(&self, repository: String) -> Call<()> {
        (self.0).extension(SERVICE, ADD_SOURCE, Repository { repository })
    }

    pub fn remove_source(&self, repository: String) -> Call<()> {
        (self.0).extension(SERVICE, REMOVE_SOURCE, Repository { repository })
    }

    pub fn set_checks(&self, enabled: bool) -> Call<()> {
        self.0.extension(SERVICE, SET_CHECKS, Checks { enabled })
    }

    /// The daemon starts again; the connection ends and comes back.
    pub fn restart(&self) -> Call<()> {
        self.0.extension(SERVICE, RESTART, ())
    }
}
