// SPDX-License-Identifier: MIT
//! The actions router (docs/ACTIONS.md §2.6): joins the ports of action providers' instances
//! to the controls of open devices, as the [`ActionsDocument`] links them.
//!
//! The router is fed the open devices with their controls ([`Router::device_opened`],
//! [`Router::device_closed`]) and their `control` events ([`Router::input`]); it reaches
//! devices, the config file and clients through a [`RouterHost`]. It does not depend on the
//! core, so it is tested with fake devices and providers.
//!
//! **Active links.** A link is active when its instance's type is loaded and has the port
//! (and slot), the port takes the part, the link has no page or its device shows that page,
//! the device is open and its control has the part, and the port takes the part's caps
//! (`min_size` of screen ports; `rgb`-only light ports take only rgb lights).
//!
//! **Owners.** A screen or light part has one owner: among the active links to it, a link
//! with a page (the page shown) wins over one without; otherwise the first in the document.
//! Other links to it are not attached. A part that loses its owner (page switch, link
//! removed, instance gone) is cleared (`control.draw` without image, `control.light`
//! without value); a part that gets an owner shows the last image / light that owner's
//! attachment drew while it was active, if any, and is cleared otherwise.
//!
//! **Attachments.** Each active link is an attachment of its instance with an id (`a1`,
//! `a2`, ...) that stays the same for the same link while it is in the document. An
//! instance with at least one attachment is attached: its provider gets `attached` (full
//! state) whenever the attachments, settings or slot counts change, and `detached` when it
//! has none left, is removed, or its type goes away. An instance without active links is
//! not attached at all.
//!
//! **Input** (§2.2a): see [`Router::input`]; the core feeds it through
//! [`Router::input_sender`], whose queue keeps events in order and stamped with the time
//! they arrived (the `input` module).
//!
//! **Providers that stop** (§4.11): a provider whose [`ActionProvider::stopped`] resolves is
//! down: its queued calls are dropped, it gets nothing more, its types are listed empty
//! (as for a provider that did not start), so its instances are not attached and the
//! screens and lights they owned are cleared / released. [`Router::provider_restarted`]
//! starts it again and attaches everything anew.

mod input;
mod resolve;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ogm_capabilities::controls::{DRAW, DrawArgs, LIGHT, LightArgs};
use ogm_plugin_api::schema::ValidationError;
use ogm_plugin_api::{DeviceId, Value};
use ogm_protocol::actions::{
    ActionHost, ActionProvider, ActionSink, ActionType, ActionsDocument, Attached, AttachmentCaps,
    AutolinkProposal, AutolinkRequest, Button, Control, Detached, Draw, Light, LightValue,
    PartKind, ProviderCall, ProviderQueue, ProviderTypes, Pulse, SettingsUpdate,
};
use ogm_protocol::api::Api;
use ogm_protocol::desktop::Desktop;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::Instant;

/// The `control` event (`ogm.controls@1`) and its name.
pub use ogm_capabilities::controls::{ControlEvent, EVENT as CONTROL_EVENT};

use crate::input::{Msg, PressState};
use crate::resolve::{ControlKey, Ids, InputLink, Resolution, Target};

/// How long a provider may take to start and list its types.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// Largest image (`data:` URI text) the router passes on and keeps for replay. Drivers take
/// at most 8 MiB of image data (`ogm_plugin_sdk::screen::DecodeOptions::max_input`), which
/// is about 11 MiB as base64; anything larger is dropped here instead of being held per
/// attachment.
pub const MAX_IMAGE: usize = 12 * 1024 * 1024;

/// What the router needs from the program it runs in.
#[async_trait]
pub trait RouterHost: Send + Sync + 'static {
    /// Run a device action (`control.draw`, `control.light`) on an open device. Calls for
    /// one device come one at a time, in order.
    async fn invoke(&self, device: &DeviceId, action: &str, args: Value) -> Result<(), String>;

    /// Save the document (`actions.toml`). Called with the router's lock held: it must not
    /// call back into the router.
    fn save(&self, document: &ActionsDocument) -> Result<(), String>;

    /// The document, a current page or the types changed: tell clients. Called without
    /// the lock.
    fn changed(&self);
}

/// Why a router call failed.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The document is not valid (`{path, reason}` each).
    Validation(Vec<ValidationError>),
    /// An unknown device, page, action type or provider.
    NotFound(String),
    /// A request that cannot be done (e.g. auto-link found no slot).
    Invalid(String),
    /// The document could not be saved; nothing changed.
    Save(String),
    /// The router has stopped.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Validation(errors) => {
                f.write_str("invalid actions document:")?;
                for e in errors {
                    write!(f, " {e};")?;
                }
                Ok(())
            }
            Error::NotFound(s) | Error::Invalid(s) => f.write_str(s),
            Error::Save(s) => write!(f, "saving the actions failed: {s}"),
            Error::Stopped => f.write_str("the actions router has stopped"),
        }
    }
}

impl std::error::Error for Error {}

/// The actions router. Cheap to clone; needs a tokio runtime for everything but
/// construction and reading.
#[derive(Clone)]
pub struct Router {
    inner: Arc<Inner>,
}

struct Inner {
    host: Arc<dyn RouterHost>,
    state: Mutex<State>,
    me: Weak<Inner>,
    /// The input queue (see the `input` module). Events are stamped and timers queued
    /// under this lock, so the queue is in time order.
    queue: Mutex<mpsc::UnboundedSender<Msg>>,
    /// Its receiving end until [`Router::start`] runs it.
    queue_rx: Mutex<Option<mpsc::UnboundedReceiver<Msg>>>,
}

/// Feeds `control` events into the router's input queue, stamped with the time they are
/// sent. Never waits and never drops an event: the queue is unbounded, which is bounded in
/// practice by the input rate, since the router handles each event without waiting (a lock
/// and a few queued notifications) and merges runs of dial steps. Cheap to clone.
#[derive(Clone)]
pub struct InputSender {
    router: Weak<Inner>,
}

impl InputSender {
    /// A `control` event of `device`, received now. Send events as they arrive (from the
    /// plugin host's event hook, not after other work), so their stamps are right.
    pub fn send(&self, device: DeviceId, event: ControlEvent) {
        if let Some(inner) = self.router.upgrade() {
            inner.enqueue(|at| Msg::Input { device, event, at });
        }
    }
}

/// One provider.
struct Provider {
    provider: Arc<dyn ActionProvider>,
    name: String,
    queue: ProviderQueue,
    /// Calls queued and not yet returned, to wait for them when stopping.
    pending: Arc<Pending>,
    /// It stopped by itself (or is being started again): it gets no calls.
    down: bool,
}

#[derive(Default)]
struct Pending {
    calls: AtomicUsize,
    idle: Notify,
}

impl Pending {
    fn done(&self) {
        if self.calls.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.idle.notify_waiters();
        }
    }

    async fn wait(&self) {
        loop {
            let idle = self.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if self.calls.load(Ordering::SeqCst) == 0 {
                return;
            }
            idle.await;
        }
    }
}

/// The provider as its queue calls it: counts the calls that are done.
struct Tracked {
    inner: Arc<dyn ActionProvider>,
    pending: Arc<Pending>,
}

#[async_trait]
impl ActionProvider for Tracked {
    fn id(&self) -> &str {
        self.inner.id()
    }

    async fn types(&self) -> Vec<ActionType> {
        self.inner.types().await
    }

    async fn attached(&self, attached: Attached) {
        self.inner.attached(attached).await;
        self.pending.done();
    }

    async fn detached(&self, instance: &str) {
        self.inner.detached(instance).await;
        self.pending.done();
    }

    async fn pulse(&self, pulse: Pulse) {
        self.inner.pulse(pulse).await;
        self.pending.done();
    }

    async fn button(&self, button: Button) {
        self.inner.button(button).await;
        self.pending.done();
    }
}

impl Provider {
    fn new(provider: Arc<dyn ActionProvider>, name: String) -> Self {
        let pending = Arc::new(Pending::default());
        let queue = ProviderQueue::new(Arc::new(Tracked {
            inner: provider.clone(),
            pending: pending.clone(),
        }));
        Provider {
            provider,
            name,
            queue,
            pending,
            down: false,
        }
    }

    fn send(&self, call: ProviderCall) {
        if self.down {
            return;
        }
        self.pending.calls.fetch_add(1, Ordering::SeqCst);
        self.queue.send(call);
    }

    /// Drop what is queued and start over with an empty queue.
    fn renew(&mut self) {
        self.queue.close();
        let fresh = Provider::new(self.provider.clone(), String::new());
        self.queue = fresh.queue;
        self.pending = fresh.pending;
    }
}

/// What the router knows about one instance of the document.
struct InstanceState {
    provider: usize,
    /// The instance's action id when this state was made: another action is another
    /// instance (images are not kept).
    action: String,
    /// The last `attached` sent; `None`: not attached.
    sent: Option<Attached>,
    /// Active attachments by id.
    active: HashMap<String, ogm_protocol::actions::Attachment>,
    /// The last image drawn on each screen attachment while it was active (replayed when
    /// it is shown again).
    images: HashMap<String, String>,
    /// The last value set on each light attachment while it was active.
    lights: HashMap<String, LightValue>,
}

/// A device action for an open device, in order.
enum Output {
    Invoke { action: &'static str, args: Value },
    Flush(oneshot::Sender<()>),
}

struct State {
    doc: ActionsDocument,
    providers: Vec<Provider>,
    /// Per provider (same order): its id, name and types.
    types: Vec<ProviderTypes>,
    /// Open devices and their controls.
    devices: HashMap<DeviceId, Vec<Control>>,
    ids: Ids,
    instances: HashMap<String, InstanceState>,
    owners: HashMap<Target, (String, String)>,
    inputs: HashMap<ControlKey, Vec<InputLink>>,
    gestures: HashMap<ControlKey, PressState>,
    /// Numbers presses and gesture timers.
    tokens: u64,
    outputs: HashMap<DeviceId, mpsc::UnboundedSender<Output>>,
    host: Arc<dyn RouterHost>,
    started: bool,
    stopped: bool,
    /// What providers get in their [`ActionHost`], from [`Router::start`] (to start one
    /// again).
    env: Option<(Weak<dyn Api>, Arc<dyn Desktop>)>,
    /// Per provider index, the task waiting for [`ActionProvider::stopped`].
    watchers: HashMap<usize, tokio::task::AbortHandle>,
}

impl Router {
    /// A router for `document` with these providers (each with the plugin's name). Duplicate
    /// provider ids are dropped. Nothing is attached until [`Router::start`].
    pub fn new(
        host: Arc<dyn RouterHost>,
        document: ActionsDocument,
        providers: Vec<(Arc<dyn ActionProvider>, String)>,
    ) -> Self {
        let mut list: Vec<Provider> = Vec::new();
        for (provider, name) in providers {
            if list.iter().any(|p| p.provider.id() == provider.id()) {
                tracing::warn!(
                    provider = provider.id(),
                    "second action provider with this id; ignored"
                );
                continue;
            }
            list.push(Provider::new(provider, name));
        }
        let types = list
            .iter()
            .map(|p| ProviderTypes {
                provider: p.provider.id().to_owned(),
                name: p.name.clone(),
                types: Vec::new(),
            })
            .collect();
        let (tx, rx) = mpsc::unbounded_channel();
        let inner = Arc::new_cyclic(|me| Inner {
            host: host.clone(),
            me: me.clone(),
            queue: Mutex::new(tx),
            queue_rx: Mutex::new(Some(rx)),
            state: Mutex::new(State {
                doc: document,
                providers: list,
                types,
                devices: HashMap::new(),
                ids: Ids::default(),
                instances: HashMap::new(),
                owners: HashMap::new(),
                inputs: HashMap::new(),
                gestures: HashMap::new(),
                tokens: 0,
                outputs: HashMap::new(),
                host,
                started: false,
                stopped: false,
                env: None,
                watchers: HashMap::new(),
            }),
        });
        Router { inner }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock()
    }

    /// Start the providers (`start`, then `types`), all at once, each within 10 s, and
    /// attach what is linked. `api` and `desktop` are what providers get in their
    /// [`ActionHost`]. Returns warnings (a provider that did not answer, invalid types,
    /// problems of the document with the loaded types).
    pub async fn start(&self, api: Weak<dyn Api>, desktop: Arc<dyn Desktop>) -> Vec<String> {
        let rx = self
            .inner
            .queue_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(rx) = rx {
            tokio::spawn(input::run_queue(self.inner.me.clone(), rx));
        }
        let providers: Vec<Arc<dyn ActionProvider>> = {
            let mut st = self.lock();
            st.env = Some((api.clone(), desktop.clone()));
            st.providers.iter().map(|p| p.provider.clone()).collect()
        };
        let mut tasks = tokio::task::JoinSet::new();
        for (index, provider) in providers.into_iter().enumerate() {
            let sink: Arc<dyn ActionSink> = Arc::new(Sink {
                router: self.inner.me.clone(),
                provider: index,
            });
            let host = ActionHost::new(sink, api.clone(), desktop.clone());
            tasks.spawn(async move {
                let id = provider.id().to_owned();
                let started = tokio::time::timeout(START_TIMEOUT, async {
                    provider.start(host).await;
                    provider.types().await
                })
                .await;
                (index, id, started.ok())
            });
        }
        let mut warnings = Vec::new();
        let mut answers = Vec::new();
        while let Some(r) = tasks.join_next().await {
            match r {
                Ok((index, _, Some(types))) => answers.push((index, types)),
                Ok((_, id, None)) => {
                    warnings.push(format!("action provider `{id}` did not start in time"))
                }
                Err(e) => warnings.push(format!("an action provider failed to start: {e}")),
            }
        }
        let changed = {
            let mut st = self.lock();
            if st.stopped {
                return warnings;
            }
            for (index, types) in answers {
                let id = st.types[index].provider.clone();
                st.types[index].types = checked_types(&id, types, &mut warnings);
            }
            st.started = true;
            for e in st.doc.check(&st.types) {
                warnings.push(format!("actions.toml: {e}"));
            }
            st.refresh();
            true
        };
        if changed {
            let count = self.lock().providers.len();
            for index in 0..count {
                self.watch(index);
            }
            self.inner.host.changed();
        }
        for w in &warnings {
            tracing::warn!("{w}");
        }
        warnings
    }

    /// Stop: detach every attached instance, clear the screens and lights the router set,
    /// wait for the calls queued to providers and devices, then stop the providers. Input
    /// and provider output are ignored from now on. Bound it with a timeout.
    pub async fn stop(&self) {
        let (providers, flushed) = {
            let mut st = self.lock();
            if st.stopped {
                return;
            }
            st.stopped = true;
            for (_, w) in st.watchers.drain() {
                w.abort();
            }
            // Held controls get their up before `detached`.
            st.release(|_| true);
            let owners: Vec<Target> = st.owners.keys().cloned().collect();
            for target in owners {
                st.clear(&target);
            }
            st.owners.clear();
            let attached: Vec<(usize, String)> = st
                .instances
                .iter_mut()
                .filter_map(|(id, i)| i.sent.take().map(|_| (i.provider, id.clone())))
                .collect();
            for (provider, instance) in attached {
                st.providers[provider].send(ProviderCall::Detached(Detached { instance }));
            }
            let flushed: Vec<oneshot::Receiver<()>> = st
                .outputs
                .values()
                .filter_map(|tx| {
                    let (done, rx) = oneshot::channel();
                    tx.send(Output::Flush(done)).ok().map(|_| rx)
                })
                .collect();
            st.outputs.clear();
            // A provider that is down gets nothing, `stop` included.
            let providers: Vec<(Arc<dyn ActionProvider>, Arc<Pending>)> = st
                .providers
                .iter()
                .filter(|p| !p.down)
                .map(|p| (p.provider.clone(), p.pending.clone()))
                .collect();
            (providers, flushed)
        };
        for rx in flushed {
            let _ = rx.await;
        }
        let mut tasks = tokio::task::JoinSet::new();
        for (provider, pending) in providers {
            tasks.spawn(async move {
                pending.wait().await;
                provider.stop().await;
            });
        }
        while tasks.join_next().await.is_some() {}
    }

    /// The provider with this id (for `extension.call`).
    pub fn provider(&self, id: &str) -> Option<Arc<dyn ActionProvider>> {
        self.lock()
            .providers
            .iter()
            .find(|p| p.provider.id() == id)
            .map(|p| p.provider.clone())
    }

    /// The action types of every provider (empty before [`Router::start`]).
    pub fn types(&self) -> Vec<ProviderTypes> {
        self.lock().types.clone()
    }

    pub fn document(&self) -> ActionsDocument {
        self.lock().doc.clone()
    }

    /// What each attached instance was last told (`attached`), by instance id.
    pub fn attached(&self) -> BTreeMap<String, Attached> {
        self.lock()
            .instances
            .iter()
            .filter_map(|(id, i)| Some((id.clone(), i.sent.clone()?)))
            .collect()
    }

    /// Replace the document: validated against the loaded types, saved, then applied.
    pub fn set(&self, document: ActionsDocument) -> Result<(), Error> {
        self.replace(document, true)
    }

    /// Replace the document without saving it (it was read from the file): validated and
    /// applied.
    pub fn load(&self, document: ActionsDocument) -> Result<(), Error> {
        self.replace(document, false)
    }

    fn replace(&self, document: ActionsDocument, save: bool) -> Result<(), Error> {
        {
            let mut st = self.lock();
            if st.stopped {
                return Err(Error::Stopped);
            }
            let errors = st.validate(&document);
            if !errors.is_empty() {
                return Err(Error::Validation(errors));
            }
            if save {
                st.host.save(&document).map_err(Error::Save)?;
            }
            st.doc = document;
            st.refresh();
        }
        self.inner.host.changed();
        Ok(())
    }

    /// The links for dropping `request.action` on `control` (a control of `request.device`):
    /// [`ogm_protocol::actions::propose`] on the current document. Changes nothing.
    pub fn autolink(
        &self,
        request: &AutolinkRequest,
        control: &Control,
    ) -> Result<AutolinkProposal, Error> {
        let st = self.lock();
        let ty = ogm_protocol::actions::find_type(&st.types, &request.action).ok_or_else(|| {
            Error::NotFound(format!("no action type `{}` is loaded", request.action))
        })?;
        ogm_protocol::actions::propose(&st.doc, ty, request, control).map_err(Error::Invalid)
    }

    /// Show a page of `device`: a page name, `next` / `previous` (wrapping around), or a
    /// number from 1. Saved. Returns the page now shown.
    pub fn set_page(&self, device: &DeviceId, page: &str) -> Result<String, Error> {
        let shown = {
            let mut st = self.lock();
            if st.stopped {
                return Err(Error::Stopped);
            }
            let pages = st
                .doc
                .pages
                .get(device)
                .filter(|p| !p.pages.is_empty())
                .ok_or_else(|| Error::NotFound(format!("device `{device}` has no pages")))?;
            let current = pages
                .current()
                .and_then(|c| pages.pages.iter().position(|p| p == c))
                .unwrap_or(0);
            let n = pages.pages.len();
            let index = if let Some(i) = pages.pages.iter().position(|p| p == page) {
                i
            } else {
                match page {
                    "next" => (current + 1) % n,
                    "previous" | "prev" => (current + n - 1) % n,
                    _ => match page.parse::<usize>() {
                        Ok(i) if (1..=n).contains(&i) => i - 1,
                        _ => {
                            return Err(Error::NotFound(format!(
                                "device `{device}` has no page `{page}`"
                            )));
                        }
                    },
                }
            };
            let name = pages.pages[index].clone();
            if pages.current() == Some(name.as_str()) {
                return Ok(name);
            }
            let mut doc = st.doc.clone();
            if let Some(p) = doc.pages.get_mut(device) {
                p.current = Some(name.clone());
            }
            if let Err(e) = st.host.save(&doc) {
                tracing::warn!("saving the current page: {e}");
            }
            st.doc = doc;
            st.refresh();
            name
        };
        self.inner.host.changed();
        Ok(shown)
    }

    /// A device is open with these controls (again, if its descriptor changed).
    pub fn device_opened(&self, device: DeviceId, controls: Vec<Control>) {
        let mut st = self.lock();
        if st.stopped {
            return;
        }
        st.devices.insert(device, controls);
        st.refresh();
    }

    /// A device closed (or went away): its links are no longer active.
    pub fn device_closed(&self, device: &DeviceId) {
        let mut st = self.lock();
        if st.devices.remove(device).is_none() {
            return;
        }
        st.outputs.remove(device);
        st.refresh();
    }

    /// The `control` event of an open device (`ogm.controls@1`), routed to the active input
    /// links of the control (docs/ACTIONS.md §2.2a). Each link has a delivery: its own, else
    /// the port's ([`ogm_protocol::actions::Port::delivery_for`]).
    ///
    /// - `press` parts: links with `button` delivery get down and up as they happen. Pulse
    ///   links get their gesture: `press` on down; `release` on up; `hold` once the press
    ///   lasted the link's hold time (fired at that moment, while still down); `double` on
    ///   the second down within the double time after the first up. When the control has an
    ///   active pulse link with `hold` or `double`, `press` is deferred: it fires on up if no
    ///   hold fired, or, with a `double` link, when the double time after the up ran out
    ///   without a second press (whose own press is then the double, not a press).
    /// - `turn` parts: `dial:left` / `dial:right` links get a pulse with the steps as count,
    ///   or with `button` delivery a down and an up per step.
    /// - `touch` parts: links of the gesture get a pulse, or a down and an up.
    ///
    /// Hold and double are decided on the times the events were received, never on when
    /// they are handled (the `input` module). When a control's links change, its device
    /// closes or its provider stops, the control is released: button links that are down
    /// get an up, pending holds and deferred presses are dropped. Timing uses tokio's
    /// clock.
    ///
    /// This handles the event now, received now; the core uses [`Router::input_sender`].
    pub fn input(&self, device: &DeviceId, event: ControlEvent) {
        self.input_at(device, event, Instant::now());
    }

    /// [`Router::input`] for an event received at `at`, handled now (before anything still
    /// in the input queue).
    pub fn input_at(&self, device: &DeviceId, event: ControlEvent, at: Instant) {
        let mut st = self.lock();
        if st.stopped || !st.started {
            return;
        }
        st.input(&self.inner.me, device, event, at);
    }

    /// The input queue: events sent there are stamped when sent and handled in order, after
    /// [`Router::start`] (events before it are dropped).
    pub fn input_sender(&self) -> InputSender {
        InputSender {
            router: self.inner.me.clone(),
        }
    }

    /// Release held controls: of `device`, or of every device. Button links that are down
    /// get an up; pending holds and deferred presses are dropped without firing. For a
    /// caller that may have lost events (a `Lagged` broadcast receiver).
    pub fn release_input(&self, device: Option<&DeviceId>) {
        let mut st = self.lock();
        if st.stopped {
            return;
        }
        st.release(|key| device.is_none_or(|d| key.0 == *d));
    }

    /// Whether the provider `id` is down (stopped by itself, see the crate docs).
    pub fn is_provider_down(&self, id: &str) -> bool {
        self.lock()
            .providers
            .iter()
            .any(|p| p.provider.id() == id && p.down)
    }

    /// The provider `id` stopped by itself (its connection closed): mark it down. Done by
    /// the router itself when [`ActionProvider::stopped`] resolves. Returns `false` if it
    /// was down already or there is no such provider.
    pub fn provider_stopped(&self, id: &str) -> bool {
        let index = self
            .lock()
            .providers
            .iter()
            .position(|p| p.provider.id() == id);
        index.is_some_and(|i| self.mark_down(i))
    }

    fn mark_down(&self, index: usize) -> bool {
        let id = {
            let mut st = self.lock();
            if st.stopped || st.providers[index].down {
                return false;
            }
            let p = &mut st.providers[index];
            p.down = true;
            p.queue.close();
            let id = p.provider.id().to_owned();
            // Listed as a provider that did not start: its instances are not attached
            // (they stay in the document), what they showed is cleared, held controls are
            // released.
            st.types[index].types.clear();
            st.refresh();
            id
        };
        tracing::warn!(provider = %id, "action provider stopped; its instances are detached until it is back");
        self.inner.host.changed();
        true
    }

    /// The provider `id` is serving again (a plugin that was started anew), or should be
    /// re-synchronized: it is marked down (queued calls dropped, instances detached on the
    /// router's side) if it is not, then gets `start`, `types` (within 10 s), and a full
    /// `attached` for every instance with active links, as after [`Router::start`]. Nothing
    /// from before is replayed: screens show nothing until the provider draws. If it does
    /// not answer in time it stays down. Returns warnings like [`Router::start`].
    ///
    /// Nothing calls this today: no plugin is started again while the program runs
    /// (docs/ACTIONS.md §4.11).
    pub async fn provider_restarted(&self, id: &str) -> Result<Vec<String>, Error> {
        let (index, provider, (api, desktop)) = {
            let st = self.lock();
            if st.stopped {
                return Err(Error::Stopped);
            }
            let index = st
                .providers
                .iter()
                .position(|p| p.provider.id() == id)
                .ok_or_else(|| Error::NotFound(format!("no action provider `{id}`")))?;
            let env = st
                .env
                .clone()
                .ok_or_else(|| Error::Invalid("the actions router has not started".into()))?;
            (index, st.providers[index].provider.clone(), env)
        };
        self.mark_down(index);
        self.lock().providers[index].renew();
        let sink: Arc<dyn ActionSink> = Arc::new(Sink {
            router: self.inner.me.clone(),
            provider: index,
        });
        let host = ActionHost::new(sink, api, desktop);
        let started = tokio::time::timeout(START_TIMEOUT, async {
            provider.start(host).await;
            provider.types().await
        })
        .await;
        let mut warnings = Vec::new();
        match started {
            Ok(types) => {
                {
                    let mut st = self.lock();
                    if st.stopped {
                        return Err(Error::Stopped);
                    }
                    st.types[index].types = checked_types(id, types, &mut warnings);
                    st.providers[index].down = false;
                    for e in st.doc.check(&st.types) {
                        warnings.push(format!("actions.toml: {e}"));
                    }
                    st.refresh();
                }
                self.watch(index);
                self.inner.host.changed();
            }
            Err(_) => warnings.push(format!("action provider `{id}` did not start in time")),
        }
        for w in &warnings {
            tracing::warn!("{w}");
        }
        Ok(warnings)
    }

    /// Wait for provider `index` to stop by itself, then mark it down.
    fn watch(&self, index: usize) {
        let mut st = self.lock();
        if st.stopped {
            return;
        }
        let provider = st.providers[index].provider.clone();
        let me = self.inner.me.clone();
        let task = tokio::spawn(async move {
            provider.stopped().await;
            if let Some(inner) = me.upgrade() {
                Router { inner }.mark_down(index);
            }
        });
        if let Some(old) = st.watchers.insert(index, task.abort_handle()) {
            old.abort();
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queue a message made with the time now, in time order.
    fn enqueue(&self, msg: impl FnOnce(Instant) -> Msg) {
        let tx = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let _ = tx.send(msg(Instant::now()));
    }
}

/// Types that pass [`ActionType::check`]; others are dropped with a warning.
fn checked_types(
    provider: &str,
    types: Vec<ActionType>,
    warnings: &mut Vec<String>,
) -> Vec<ActionType> {
    let mut ok: Vec<ActionType> = Vec::new();
    for t in types {
        let errors = t.check();
        if !errors.is_empty() {
            warnings.push(format!(
                "action provider `{provider}`: type `{}` ignored: {}",
                t.id,
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        } else if ok.iter().any(|o| o.id == t.id) {
            warnings.push(format!(
                "action provider `{provider}`: type `{}` listed twice",
                t.id
            ));
        } else {
            ok.push(t);
        }
    }
    ok
}

impl State {
    /// [`ActionsDocument::check`], and: a new instance (or one whose action changed) of a
    /// loaded provider must name one of its types. Instances of providers that are not
    /// loaded, and kept instances whose type went away, are left alone.
    fn validate(&self, doc: &ActionsDocument) -> Vec<ValidationError> {
        let mut errors = doc.check(&self.types);
        for (i, inst) in doc.instances.iter().enumerate() {
            let unchanged = self
                .doc
                .instance(&inst.id)
                .is_some_and(|old| old.action == inst.action);
            if unchanged {
                continue;
            }
            if let Some((provider, ty)) = ogm_protocol::actions::split_action_id(&inst.action)
                && let Some(p) = self.types.iter().find(|p| p.provider == provider)
                && !p.types.iter().any(|t| t.id == ty)
            {
                errors.push(ValidationError::new(
                    format!("instances[{i}]"),
                    format!("provider `{provider}` has no action type `{ty}`"),
                ));
            }
        }
        errors
    }

    fn token(&mut self) -> u64 {
        self.tokens += 1;
        self.tokens
    }

    /// Queue a device action for an open device.
    fn output(&mut self, device: &DeviceId, action: &'static str, args: Value) {
        if !self.devices.contains_key(device) {
            return;
        }
        let tx = self.outputs.entry(device.clone()).or_insert_with(|| {
            let (tx, mut rx) = mpsc::unbounded_channel::<Output>();
            let (host, device) = (self.host.clone(), device.clone());
            tokio::spawn(async move {
                while let Some(out) = rx.recv().await {
                    match out {
                        Output::Invoke { action, args } => {
                            if let Err(e) = host.invoke(&device, action, args).await {
                                tracing::debug!(device = %device, "`{action}` failed: {e}");
                            }
                        }
                        Output::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            });
            tx
        });
        let _ = tx.send(Output::Invoke { action, args });
    }

    fn draw(&mut self, target: &Target, image: Option<String>) {
        let args = DrawArgs {
            control: target.1.clone(),
            image,
        };
        let args = serde_json::to_value(args).unwrap_or_default();
        self.output(&target.0, DRAW, args);
    }

    fn set_light(
        &mut self,
        target: &Target,
        caps: Option<ogm_protocol::actions::LightCaps>,
        value: Option<LightValue>,
    ) {
        let value = match (caps, value) {
            (Some(caps), Some(v)) => Some(caps.adapt(v)),
            (_, v) => v,
        };
        let args = serde_json::to_value(LightArgs::new(&target.1, value)).unwrap_or_default();
        self.output(&target.0, LIGHT, args);
    }

    /// Clear a screen or release a light.
    fn clear(&mut self, target: &Target) {
        match target.2 {
            PartKind::Screen => self.draw(target, None),
            PartKind::Light => self.set_light(target, None, None),
            _ => {}
        }
    }

    fn light_caps(&self, target: &Target) -> Option<ogm_protocol::actions::LightCaps> {
        self.devices
            .get(&target.0)?
            .iter()
            .find(|c| c.id == target.1)?
            .light_caps()
            .copied()
    }

    /// Show what the new owner of `target` drew last, or clear it.
    fn show_owner(&mut self, target: &Target, owner: &(String, String)) {
        let inst = self.instances.get(&owner.0);
        match target.2 {
            PartKind::Screen => {
                let image = inst.and_then(|i| i.images.get(&owner.1)).cloned();
                self.draw(target, image);
            }
            PartKind::Light => {
                let value = inst.and_then(|i| i.lights.get(&owner.1)).copied();
                let caps = self.light_caps(target);
                self.set_light(target, caps, value);
            }
            _ => {}
        }
    }

    /// Resolve again and tell providers and devices what changed.
    fn refresh(&mut self) {
        if self.stopped {
            return;
        }
        self.ids.retain(&self.doc);
        let res = if self.started {
            resolve::resolve(&self.doc, &self.types, &self.devices, &mut self.ids)
        } else {
            Resolution::default()
        };
        let known = self.ids.known();

        // Controls whose links changed are released first, while their old links are still
        // attached: button links that are down get their up before any `detached`.
        let keys: BTreeSet<ControlKey> = self
            .inputs
            .keys()
            .chain(res.inputs.keys())
            .cloned()
            .collect();
        let changed: HashSet<ControlKey> = keys
            .into_iter()
            .filter(|k| self.inputs.get(k) != res.inputs.get(k))
            .collect();
        if !changed.is_empty() {
            self.release(|k| changed.contains(k));
        }

        // Instances that went away or became another action: detached, forgotten.
        let mut gone: Vec<String> = Vec::new();
        for (id, state) in &self.instances {
            let same = self.doc.instance(id).is_some_and(|i| {
                i.action == state.action
                    && resolve::lookup(&self.types, &i.action)
                        .is_some_and(|(p, _)| p == state.provider)
            });
            if !same {
                gone.push(id.clone());
            }
        }
        for id in gone {
            if let Some(state) = self.instances.remove(&id)
                && state.sent.is_some()
            {
                self.providers[state.provider]
                    .send(ProviderCall::Detached(Detached { instance: id }));
            }
        }
        for (id, state) in self.instances.iter_mut() {
            state
                .images
                .retain(|a, _| known.contains(&(id.clone(), a.clone())));
            state
                .lights
                .retain(|a, _| known.contains(&(id.clone(), a.clone())));
        }

        // Screens and lights whose owner changed.
        let targets: BTreeSet<Target> = self
            .owners
            .keys()
            .chain(res.owners.keys())
            .cloned()
            .collect();
        for target in targets {
            let (old, new) = (self.owners.get(&target), res.owners.get(&target));
            if old == new || !self.devices.contains_key(&target.0) {
                continue;
            }
            match new.cloned() {
                Some(owner) => self.show_owner(&target, &owner),
                None => self.clear(&target),
            }
        }

        // Attached / detached.
        let instances = self.doc.instances.clone();
        for inst in &instances {
            let Some((provider, ty)) = resolve::lookup(&self.types, &inst.action) else {
                continue;
            };
            let attachments = res.attachments.get(&inst.id).cloned().unwrap_or_default();
            let state = self
                .instances
                .entry(inst.id.clone())
                .or_insert_with(|| InstanceState {
                    provider,
                    action: inst.action.clone(),
                    sent: None,
                    active: HashMap::new(),
                    images: HashMap::new(),
                    lights: HashMap::new(),
                });
            state.active = attachments
                .iter()
                .map(|a| (a.id.clone(), a.clone()))
                .collect();
            let next = (!attachments.is_empty()).then(|| Attached {
                instance: inst.id.clone(),
                action: ty.id.clone(),
                settings: inst.settings.clone(),
                slots: ty
                    .slot_groups
                    .iter()
                    .filter_map(|g| Some((g.id.clone(), inst.slot_count(ty, &g.id)?)))
                    .collect(),
                attachments,
            });
            if next == state.sent {
                continue;
            }
            let call = match &next {
                Some(a) => ProviderCall::Attached(a.clone()),
                None => ProviderCall::Detached(Detached {
                    instance: inst.id.clone(),
                }),
            };
            state.sent = next;
            self.providers[provider].send(call);
        }

        self.owners = res.owners;
        self.inputs = res.inputs;
    }

    /// The instance `instance` of provider `provider`, attached, and its active attachment
    /// `attachment` (for the provider's output).
    fn attachment(
        &self,
        provider: usize,
        instance: &str,
        attachment: &str,
    ) -> Option<ogm_protocol::actions::Attachment> {
        let state = self.instances.get(instance)?;
        if state.provider != provider || state.sent.is_none() {
            return None;
        }
        state.active.get(attachment).cloned()
    }

    fn on_draw(&mut self, provider: usize, draw: Draw) {
        if draw.image().is_some_and(|i| i.len() > MAX_IMAGE) {
            tracing::warn!(instance = %draw.instance, attachment = %draw.attachment, "image larger than {MAX_IMAGE} bytes; dropped");
            return;
        }
        let image = draw.image().map(str::to_owned);
        let Some(att) = self.attachment(provider, &draw.instance, &draw.attachment) else {
            tracing::debug!(instance = %draw.instance, attachment = %draw.attachment, "draw for an attachment that is not active; dropped");
            return;
        };
        if !matches!(att.caps, AttachmentCaps::Screen(_)) {
            tracing::debug!(instance = %draw.instance, attachment = %draw.attachment, "draw on an attachment that is no screen; dropped");
            return;
        }
        if let Some(state) = self.instances.get_mut(&draw.instance) {
            match &image {
                Some(i) => state.images.insert(draw.attachment.clone(), i.clone()),
                None => state.images.remove(&draw.attachment),
            };
        }
        self.draw(&(att.device, att.control, PartKind::Screen), image);
    }

    fn on_light(&mut self, provider: usize, light: Light) {
        let value = match light.value() {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(instance = %light.instance, "light: {e}");
                return;
            }
        };
        let Some(att) = self.attachment(provider, &light.instance, &light.attachment) else {
            tracing::debug!(instance = %light.instance, attachment = %light.attachment, "light for an attachment that is not active; dropped");
            return;
        };
        let AttachmentCaps::Light(caps) = att.caps else {
            tracing::debug!(instance = %light.instance, attachment = %light.attachment, "light on an attachment that is no light; dropped");
            return;
        };
        if let Some(state) = self.instances.get_mut(&light.instance) {
            match value {
                Some(v) => state.lights.insert(light.attachment.clone(), v),
                None => state.lights.remove(&light.attachment),
            };
        }
        self.set_light(
            &(att.device, att.control, PartKind::Light),
            Some(caps),
            value,
        );
    }

    /// A provider changed an instance's settings: saved, without telling it back.
    fn on_settings(&mut self, provider: usize, update: SettingsUpdate) -> bool {
        let provider_id = self.types[provider].provider.clone();
        let Some(inst) = self
            .doc
            .instances
            .iter_mut()
            .find(|i| i.id == update.instance)
        else {
            tracing::debug!(instance = %update.instance, "settings for an unknown instance; dropped");
            return false;
        };
        if ogm_protocol::actions::split_action_id(&inst.action).map(|(p, _)| p)
            != Some(provider_id.as_str())
        {
            tracing::warn!(provider = %provider_id, instance = %update.instance, "settings for another provider's instance; dropped");
            return false;
        }
        if inst.settings == update.settings {
            return false;
        }
        inst.settings = update.settings.clone();
        if let Some(sent) = self
            .instances
            .get_mut(&update.instance)
            .and_then(|s| s.sent.as_mut())
        {
            sent.settings = update.settings;
        }
        if let Err(e) = self.host.save(&self.doc) {
            tracing::warn!("saving settings of `{}`: {e}", update.instance);
        }
        true
    }

    fn send_pulse(&self, link: &InputLink, gesture: &str, count: u32) {
        self.providers[link.provider].send(ProviderCall::Pulse(Pulse {
            instance: link.instance.clone(),
            port: link.port.clone(),
            attachment: link.attachment.clone(),
            gesture: gesture.to_owned(),
            count,
        }));
    }

    fn send_button(&self, link: &InputLink, down: bool) {
        self.providers[link.provider].send(ProviderCall::Button(Button {
            instance: link.instance.clone(),
            port: link.port.clone(),
            attachment: link.attachment.clone(),
            down,
        }));
    }
}

/// A provider's output, into the router.
struct Sink {
    router: Weak<Inner>,
    provider: usize,
}

impl Sink {
    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> Option<R> {
        let inner = self.router.upgrade()?;
        let mut st = inner.lock();
        if st.stopped {
            return None;
        }
        Some(f(&mut st))
    }
}

impl ActionSink for Sink {
    fn draw(&self, draw: Draw) {
        self.with(|st| st.on_draw(self.provider, draw));
    }

    fn light(&self, light: Light) {
        self.with(|st| st.on_light(self.provider, light));
    }

    fn settings(&self, update: SettingsUpdate) {
        if self.with(|st| st.on_settings(self.provider, update)) == Some(true)
            && let Some(inner) = self.router.upgrade()
        {
            inner.host.changed();
        }
    }

    fn types_changed(&self) {
        let (router, index) = (self.router.clone(), self.provider);
        let Some(Some(provider)) = self.with(|st| {
            let p = &st.providers[index];
            (!p.down).then(|| p.provider.clone())
        }) else {
            return;
        };
        tokio::spawn(async move {
            let types = provider.types().await;
            let Some(inner) = router.upgrade() else {
                return;
            };
            {
                let mut st = inner.lock();
                if st.stopped || st.providers[index].down {
                    return;
                }
                let mut warnings = Vec::new();
                st.types[index].types = checked_types(provider.id(), types, &mut warnings);
                for w in warnings {
                    tracing::warn!("{w}");
                }
                st.refresh();
            }
            inner.host.changed();
        });
    }
}
