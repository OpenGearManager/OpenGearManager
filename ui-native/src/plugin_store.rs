// SPDX-License-Identifier: MIT
//! Which plugins there are to install, and the changes on their way. One for the app: a
//! download goes on while the user looks at other pages.

use std::time::Duration;

use gpui_kit::{Context, Entity, SharedString, Task};
use ogm_protocol::rpc::RpcError;
use ogm_store_api::{Done, Entry, Install, State};

use crate::backend::client::Call;
use crate::backend::plugins::PluginsClient;
use crate::pages::device::plain;
use crate::store::Store;
use crate::ui::{Notice, notify};

/// How often to ask how far a download is.
const PROGRESS: Duration = Duration::from_millis(400);

/// What is being done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    Looking,
    /// This plugin (id) or repository.
    Changing(String),
    Restarting,
}

/// What did not work, until something else is tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub title: SharedString,
    pub text: SharedString,
}

pub struct PluginStore {
    client: PluginsClient,
    ready: bool,
    /// `None` while not connected or not read yet.
    state: Option<State>,
    /// Why it could not be read.
    unknown: Option<RpcError>,
    failure: Option<Failure>,
    work: Option<Work>,
    working: Task<()>,
    load: Task<()>,
}

impl PluginStore {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, store, cx| {
            let ready = store.read(cx).connection().is_ready();
            if ready != this.ready {
                this.ready = ready;
                this.connection_changed(cx);
            }
        })
        .detach();
        let mut this = Self {
            client: store.read(cx).client().plugin_store(),
            ready: store.read(cx).connection().is_ready(),
            state: None,
            unknown: None,
            failure: None,
            work: None,
            working: Task::ready(()),
            load: Task::ready(()),
        };
        this.connection_changed(cx);
        this
    }

    fn connection_changed(&mut self, cx: &mut Context<Self>) {
        self.state = None;
        self.unknown = None;
        self.work = None;
        self.working = Task::ready(());
        self.load = Task::ready(());
        if self.ready {
            self.refresh(cx);
        }
        cx.notify();
    }

    pub fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }

    /// Why there is no [`Self::state`] although the daemon answers.
    pub fn unknown(&self) -> Option<&RpcError> {
        self.unknown.as_ref()
    }

    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    pub fn work(&self) -> Option<&Work> {
        self.work.as_ref()
    }

    pub fn is_changing(&self, what: &str) -> bool {
        matches!(&self.work, Some(Work::Changing(id)) if id == what)
    }

    /// Nothing can be started now.
    pub fn is_busy(&self) -> bool {
        self.work.is_some()
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.state.as_ref()?.plugins.iter().find(|e| e.id == id)
    }

    /// How many plugins have a newer version.
    pub fn updates(&self) -> usize {
        let plugins = self.state.iter().flat_map(|s| &s.plugins);
        plugins.filter(|e| e.update).count()
    }

    /// Reads what there is and lets the daemon look for new versions if a day has gone by.
    /// Called when the app opens and by the pages that show it.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.ready || self.work.is_some() {
            return;
        }
        let client = self.client.clone();
        self.load = cx.spawn(async move |this, cx| {
            let now = client.state().await;
            let known = now.is_ok();
            let _ = this.update(cx, |this, cx| this.read(now, cx));
            if known && let Ok(newer) = client.check(false).await {
                let _ = this.update(cx, |this, cx| this.read(Ok(newer), cx));
            }
        });
    }

    fn read(&mut self, result: Result<State, RpcError>, cx: &mut Context<Self>) {
        match result {
            Ok(state) => {
                self.state = Some(state);
                self.unknown = None;
            }
            Err(e) => self.unknown = Some(e),
        }
        cx.notify();
    }

    /// The user asks for new versions.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        let check = self.client.check(true);
        self.run(
            Work::Looking,
            "Nothing was found out",
            cx,
            async move |_| {
                let state = check.await?;
                let text = match (
                    state.check_errors.is_empty(),
                    state.plugins.iter().filter(|e| e.update).count(),
                ) {
                    // The page says which.
                    (false, _) => return Ok(None),
                    (true, 0) if state.ogm.update.is_some() => {
                        "There is a new version of OpenGearManager.".to_owned()
                    }
                    (true, 0) => "Nothing you installed has a newer version.".to_owned(),
                    (true, 1) => "There is a new version of 1 plugin.".to_owned(),
                    (true, n) => format!("There are new versions of {n} plugins."),
                };
                Ok(Some(text))
            },
        );
    }

    pub fn install(&mut self, key: &str, what: Install, cx: &mut Context<Self>) {
        let call = self.client.install(what);
        self.change(key, "The plugin was not installed", call, cx);
    }

    /// One after the other, and then a restart so that they run.
    pub fn install_all(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let restart = self.state.as_ref().is_some_and(|s| s.can_restart);
        let work = Work::Changing(String::new());
        let title = "Not all plugins were installed";
        self.run(work, title, cx, async move |_| {
            for id in ids {
                let what = Install::Listed { id, trust: None };
                client.install(what).await?;
            }
            if restart {
                client.restart().await?;
                return Ok(Some(
                    "The plugins are installed. The service restarts.".into(),
                ));
            }
            Ok(Some("The plugins are installed.".into()))
        });
    }

    pub fn update(&mut self, id: &str, cx: &mut Context<Self>) {
        let call = self.client.update(id.to_owned());
        self.change(id, "The plugin was not updated", call, cx);
    }

    pub fn rollback(&mut self, id: &str, cx: &mut Context<Self>) {
        let call = self.client.rollback(id.to_owned());
        self.change(id, "The older version was not brought back", call, cx);
    }

    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let call = self.client.remove(id.to_owned());
        self.change(id, "The plugin was not removed", call, cx);
    }

    /// Do not offer these any more.
    pub fn dismiss(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let calls: Vec<_> = ids.into_iter().map(|id| self.client.dismiss(id)).collect();
        let work = Work::Changing(String::new());
        self.run(work, "This was not saved", cx, async move |_| {
            for call in calls {
                call.await?;
            }
            Ok(None)
        });
    }

    pub fn add_source(&mut self, repository: String, cx: &mut Context<Self>) {
        let call = self.client.add_source(repository.clone());
        let work = Work::Changing(repository);
        self.run(work, "The repository was not added", cx, async move |_| {
            call.await?;
            Ok(Some("The repository was added.".into()))
        });
    }

    pub fn remove_source(&mut self, repository: String, cx: &mut Context<Self>) {
        let call = self.client.remove_source(repository.clone());
        let work = Work::Changing(repository);
        self.run(
            work,
            "The repository was not removed",
            cx,
            async move |_| {
                call.await?;
                Ok(None)
            },
        );
    }

    pub fn set_checks(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let call = self.client.set_checks(enabled);
        self.run(Work::Looking, "This was not saved", cx, async move |_| {
            call.await?;
            Ok(None)
        });
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let call = self.client.restart();
        let title = "The service was not restarted";
        self.run(Work::Restarting, title, cx, async move |cx| {
            call.await?;
            // The connection ends before that, and with it this.
            cx.background_executor()
                .timer(Duration::from_secs(10))
                .await;
            Ok(None)
        });
    }

    pub fn close_failure(&mut self, cx: &mut Context<Self>) {
        self.failure = None;
        cx.notify();
    }

    fn change(&mut self, key: &str, title: &'static str, call: Call<Done>, cx: &mut Context<Self>) {
        let work = Work::Changing(key.to_owned());
        self.run(work, title, cx, async move |_| Ok(Some(told(&call.await?))));
    }

    /// Does one thing at a time: watches how far it is, and reads everything again afterwards.
    /// `title` is said if it fails; the text of the result otherwise.
    fn run(
        &mut self,
        work: Work,
        title: &'static str,
        cx: &mut Context<Self>,
        f: impl AsyncFnOnce(&mut gpui_kit::AsyncApp) -> Result<Option<String>, RpcError> + 'static,
    ) {
        if self.work.is_some() {
            return;
        }
        self.work = Some(work);
        self.failure = None;
        let client = self.client.clone();
        // It takes the place of a look that is still going on.
        self.load = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS).await;
                let state = client.state().await;
                if state.is_err() || this.update(cx, |this, cx| this.read(state, cx)).is_err() {
                    return;
                }
            }
        });
        let client = self.client.clone();
        self.working = cx.spawn(async move |this, cx| {
            let result = f(cx).await;
            let _ = this.update(cx, |this, _| this.load = Task::ready(()));
            let state = client.state().await;
            let _ = this.update(cx, |this, cx| {
                this.work = None;
                if state.is_ok() {
                    this.read(state, cx);
                }
                match result {
                    Ok(Some(text)) => notify(Notice::success(text), cx),
                    Ok(None) => {}
                    Err(e) => {
                        this.failure = Some(Failure {
                            title: title.into(),
                            text: why(&e).into(),
                        });
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }
}

/// What went wrong, in plain words. The service says it well enough itself; only what comes
/// from the connection is another matter.
pub fn why(e: &RpcError) -> String {
    match e.code {
        RpcError::VALIDATION | RpcError::PLUGIN | RpcError::NOT_FOUND | RpcError::UNSUPPORTED => {
            crate::pages::plugins::sentence(&e.message)
        }
        _ => plain(e),
    }
}

fn told(done: &Done) -> String {
    match &done.version {
        Some(version) => format!("{} {version} is installed.", done.name),
        None => format!("{} is removed. Its settings are kept.", done.name),
    }
}
