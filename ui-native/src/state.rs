// SPDX-License-Identifier: MIT
//! What a page is given: handles to the state that outlives it.

use gpui_kit::prelude::*;
use gpui_kit::{App, Entity};

use crate::actions::ActionsStore;
use crate::backend::Client;
use crate::mixer_store::MixerStore;
use crate::pages::device::Drafts;
use crate::plugin_store::PluginStore;
use crate::route::Route;
use crate::store::Store;

/// Cheap to clone. Every page takes it: `Page::new(&state, window, cx)`.
#[derive(Clone)]
pub struct AppState {
    /// Connection, devices, plugins, route.
    pub store: Entity<Store>,
    /// The draft of the actions, which stays while the user looks at other pages.
    pub actions: Entity<ActionsStore>,
    /// Changes to devices that were not applied yet.
    pub drafts: Entity<Drafts>,
    /// The mixer's document and the changes on their way.
    pub mixer: Entity<MixerStore>,
    /// What plugins there are to install, and what runs of it.
    pub plugins: Entity<PluginStore>,
}

impl AppState {
    pub fn new(client: Client, route: Route, cx: &mut App) -> Self {
        let store = cx.new(|cx| Store::new(client, route, cx));
        Self {
            actions: cx.new(|cx| ActionsStore::new(store.clone(), cx)),
            drafts: cx.new(|_| Drafts::default()),
            mixer: cx.new(|cx| MixerStore::new(store.clone(), cx)),
            plugins: cx.new(|cx| PluginStore::new(store.clone(), cx)),
            store,
        }
    }

    pub fn client(&self, cx: &App) -> Client {
        self.store.read(cx).client().clone()
    }

    /// Goes to another page or tab.
    pub fn navigate(&self, route: Route, cx: &mut App) {
        self.store.update(cx, |store, cx| store.navigate(route, cx));
    }
}
