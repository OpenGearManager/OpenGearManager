// SPDX-License-Identifier: MIT
//! The actions document as a draft (docs/ACTIONS.md §2.7), as an entity that outlives the
//! Actions page. Every edit changes the draft; [`ActionsStore::apply`] sends the whole
//! document. The document's logic is in `ogm_protocol::actions`, the edits are in [`edit`].
//!
//! Also keeps the action types and the descriptors of the devices, which every view of the
//! actions needs.

pub mod edit;
pub mod names;
mod problems;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, Context, Entity, Task};
use ogm_plugin_api::{DeviceDescriptor, DeviceId, Event, Management};
use ogm_protocol::actions::{
    ActionType, ActionsDocument, AutolinkProposal, AutolinkRequest, Control, ProviderTypes,
    find_type, propose,
};

pub use problems::ApplyError;

use crate::store::{DaemonEvent, Store};
use names::Names;

/// What the devices can do, of those in use.
pub type Descriptors = BTreeMap<DeviceId, Rc<DeviceDescriptor>>;

pub struct ActionsStore {
    store: Entity<Store>,
    types: Rc<Vec<ProviderTypes>>,
    /// As the daemon has it, as far as the draft is based on it.
    saved: ActionsDocument,
    draft: ActionsDocument,
    /// The daemon's document, if it was changed elsewhere while there was a draft.
    theirs: Option<ActionsDocument>,
    dirty: bool,
    ready: bool,
    load_error: Option<String>,
    errors: Vec<ApplyError>,
    descriptors: Descriptors,
    describing: BTreeMap<DeviceId, Task<()>>,
    connected: bool,
    load: Task<()>,
    applying: Option<Task<()>>,
}

impl ActionsStore {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, _, cx| this.follow_store(cx))
            .detach();
        cx.subscribe(&store, |this, _, DaemonEvent(event), cx| match event {
            Event::ActionsChanged => this.load(cx),
            Event::DescriptorChanged { device } if this.describing.contains_key(device) => {
                this.describe(device.clone(), cx);
            }
            _ => {}
        })
        .detach();
        let mut this = Self {
            store,
            types: Rc::default(),
            saved: ActionsDocument::default(),
            draft: ActionsDocument::default(),
            theirs: None,
            dirty: false,
            ready: false,
            load_error: None,
            errors: Vec::new(),
            descriptors: Descriptors::new(),
            describing: BTreeMap::new(),
            connected: false,
            load: Task::ready(()),
            applying: None,
        };
        this.follow_store(cx);
        this
    }

    /// Loaded at least once.
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    /// Why the last load failed.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn types(&self) -> &Rc<Vec<ProviderTypes>> {
        &self.types
    }

    pub fn type_of(&self, action: &str) -> Option<&ActionType> {
        find_type(&self.types, action)
    }

    /// The type of an instance of the draft.
    pub fn type_of_instance(&self, id: &str) -> Option<&ActionType> {
        self.type_of(&self.draft.instance(id)?.action)
    }

    pub fn draft(&self) -> &ActionsDocument {
        &self.draft
    }

    /// As it is on the daemon.
    pub fn saved(&self) -> &ActionsDocument {
        &self.saved
    }

    /// There are changes that were not applied. The sidebar shows a dot for them.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn is_applying(&self) -> bool {
        self.applying.is_some()
    }

    /// The document was changed elsewhere while there is a draft.
    pub fn changed_elsewhere(&self) -> bool {
        self.theirs.is_some()
    }

    /// What the last apply was refused for.
    pub fn errors(&self) -> &[ApplyError] {
        &self.errors
    }

    pub fn descriptors(&self) -> &Descriptors {
        &self.descriptors
    }

    pub fn control(&self, device: &DeviceId, control: &str) -> Option<&Control> {
        self.descriptors.get(device)?.control(control)
    }

    /// Names of what is in the draft.
    pub fn names<'a>(&'a self, cx: &'a App) -> Names<'a> {
        Names {
            doc: &self.draft,
            types: &self.types,
            devices: self.store.read(cx).devices(),
            descriptors: &self.descriptors,
        }
    }

    // ---- the draft

    /// Changes the draft.
    pub fn edit<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ActionsDocument) -> R,
    ) -> R {
        let result = change(&mut self.draft);
        self.changed(cx);
        result
    }

    /// Puts an action on a control: what auto-link proposes against the draft. The proposal has
    /// no links if nothing of the action fits; the draft then stays as it was.
    pub fn place(
        &mut self,
        req: &AutolinkRequest,
        cx: &mut Context<Self>,
    ) -> Result<AutolinkProposal, String> {
        let missing = || "This action or control is not there now.".to_owned();
        let ty = self.type_of(&req.action).ok_or_else(missing)?;
        let control = self
            .control(&req.device, &req.control)
            .ok_or_else(missing)?;
        let proposal =
            propose(&self.draft, ty, req, control).map_err(|e| problems::of_placing(&e))?;
        if !proposal.links.is_empty() {
            self.edit(cx, |doc| edit::apply_proposal(doc, &proposal));
        }
        Ok(proposal)
    }

    /// Drops the draft, for the daemon's document as it is now.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        if let Some(theirs) = self.theirs.take() {
            self.saved = theirs;
        }
        self.draft = self.saved.clone();
        self.changed(cx);
    }

    /// Stays with the draft: applying it replaces what was changed elsewhere.
    pub fn keep_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(theirs) = self.theirs.take() {
            self.draft = self.follow(&self.draft, &theirs);
            self.saved = theirs;
            self.changed(cx);
        }
    }

    /// Sends the draft. What it is refused for is in [`ActionsStore::errors`].
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        if self.is_applying() {
            return;
        }
        let sent = self.draft.clone();
        let call = self.store.read(cx).client().actions_set(sent.clone());
        self.applying = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| {
                this.applying = None;
                match result {
                    Ok(_) => {
                        this.saved = sent;
                        this.theirs = None;
                        this.errors.clear();
                    }
                    Err(e) => {
                        let names = Names {
                            doc: &sent,
                            ..this.names(cx)
                        };
                        this.errors = problems::of_apply(&names, &e);
                    }
                }
                this.changed(cx);
                // As the daemon has it now, with what came while this was on its way.
                this.load(cx);
            });
        }));
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.dirty = self.draft != self.saved;
        if !self.dirty {
            self.errors.clear();
            // What they have is what is shown, once the draft is gone.
            if let Some(theirs) = self.theirs.take() {
                self.draft = theirs.clone();
                self.saved = theirs;
            }
        }
        cx.notify();
    }

    // ---- the daemon's side

    fn follow_store(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let connected = store.connection().is_ready();
        if connected != self.connected {
            self.connected = connected;
            // Everything is read again; what is shown stays until then.
            self.describing.clear();
            if connected {
                self.load(cx);
            }
        }
        let store = self.store.read(cx);
        if !connected || !store.is_loaded() {
            return;
        }
        let used = store.devices().iter();
        let used: Vec<DeviceId> = used
            .filter(|d| d.open && d.management == Management::Managed)
            .map(|d| d.info.id.clone())
            .collect();
        self.describing.retain(|id, _| used.contains(id));
        let before = self.descriptors.len();
        self.descriptors.retain(|id, _| used.contains(id));
        if self.descriptors.len() != before {
            cx.notify();
        }
        for id in used {
            if !self.describing.contains_key(&id) {
                self.describe(id, cx);
            }
        }
    }

    fn describe(&mut self, id: DeviceId, cx: &mut Context<Self>) {
        let call = self.store.read(cx).client().describe(id.clone());
        let device = id.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = call.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(descriptor) => {
                    this.descriptors.insert(device, Rc::new(descriptor));
                    cx.notify();
                }
                Err(e) => tracing::warn!("cannot describe {device}: {e}"),
            });
        });
        self.describing.insert(id, task);
    }

    /// Reads the types and the document again. A newer read replaces one that is running.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        // Our own change: it is read when the answer is there.
        if self.is_applying() {
            return;
        }
        let client = self.store.read(cx).client();
        let calls = futures::future::join(client.actions_types(), client.actions_get());
        self.load = cx.spawn(async move |this, cx| {
            let (types, doc) = calls.await;
            let _ = this.update(cx, |this, cx| {
                match (types, doc) {
                    (Ok(types), Ok(doc)) => {
                        this.types = Rc::new(types);
                        this.ready = true;
                        this.load_error = None;
                        this.received(doc, cx);
                    }
                    (Err(e), _) | (_, Err(e)) => this.load_error = Some(e.message),
                }
                cx.notify();
            });
        });
    }

    /// Takes over the daemon's document, or what of it can be under a draft.
    fn received(&mut self, theirs: ActionsDocument, cx: &mut Context<Self>) {
        if !self.dirty {
            self.saved = theirs.clone();
            self.draft = theirs;
            self.theirs = None;
        } else if self.follow(&self.saved, &theirs) == theirs {
            self.draft = self.follow(&self.draft, &theirs);
            self.saved = theirs;
            self.theirs = None;
        } else {
            self.theirs = Some(theirs);
        }
        self.changed(cx);
    }

    /// `doc` with what the daemon changes on its own taken from `theirs`: the pages shown (an
    /// action went to another), and settings that a provider's own page saves right away. A
    /// draft must not send back older ones.
    fn follow(&self, doc: &ActionsDocument, theirs: &ActionsDocument) -> ActionsDocument {
        let mut doc = doc.clone();
        for (device, pages) in &mut doc.pages {
            let current = theirs.pages.get(device).and_then(|p| p.current.clone());
            pages.current = current.filter(|c| pages.pages.contains(c));
        }
        for instance in &mut doc.instances {
            let own_page = self
                .type_of(&instance.action)
                .is_some_and(|t| t.settings_component.is_some());
            if let Some(i) = theirs.instance(&instance.id)
                && own_page
                && i.action == instance.action
            {
                instance.settings = i.settings.clone();
            }
        }
        doc
    }
}
