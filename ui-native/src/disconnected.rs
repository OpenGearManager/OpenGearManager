// SPDX-License-Identifier: MIT
//! What stands over every page while there is no daemon: why, and a button that starts its
//! service where the app can do that (docs/GUI.md §11.2).

use std::time::Duration;

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, Role, SharedString, Task, TestSupportExt as _, Window, div,
};

use crate::backend::Connection;
use crate::store::Store;
use crate::ui::muted;

/// A daemon that opens many devices needs a while before it answers.
const PATIENCE: Duration = Duration::from_secs(15);

const NO_ANSWER: &str = "The service runs, but the app cannot reach it. \
                         `journalctl --user -u ogm.service` may say why.";

enum Start {
    NotTried,
    Running,
    /// It runs; the app connects by itself.
    Started,
    Failed(SharedString),
}

pub struct Disconnected {
    store: Entity<Store>,
    start: Start,
    starting: Task<()>,
}

impl Disconnected {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, store, cx| {
            // The next time is another one.
            if store.read(cx).connection().is_ready() && !matches!(this.start, Start::NotTried) {
                this.start = Start::NotTried;
                this.starting = Task::ready(());
            }
            cx.notify();
        })
        .detach();
        Self {
            store,
            start: Start::NotTried,
            starting: Task::ready(()),
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.start = Start::Running;
        let started = self.store.read(cx).client().start_service();
        self.starting = cx.spawn(async move |this, cx| {
            let result = started.await;
            let good = result.is_ok();
            let _ = this.update(cx, |this, cx| {
                this.start = match result {
                    Ok(()) => Start::Started,
                    Err(e) => Start::Failed(e.into()),
                };
                cx.notify();
            });
            if good {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update(cx, |this, cx| {
                    this.start = Start::Failed(NO_ANSWER.into());
                    cx.notify();
                });
            }
        });
        cx.notify();
    }

    fn offer(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.start, Start::Running);
        let button = Button::new("start-service")
            .primary()
            .small()
            .label("Start the service")
            .loading(running)
            .disabled(running || matches!(self.start, Start::Started))
            .on_click(cx.listener(|this, _, _, cx| this.start(cx)));
        let danger = cx.theme().danger;
        let (text, failed): (SharedString, _) = match &self.start {
            Start::NotTried => ("The service `ogmd` works with your devices.".into(), false),
            Start::Running => ("Starting the service…".into(), false),
            Start::Started => ("The service runs. Connecting…".into(), false),
            Start::Failed(e) => (e.clone(), true),
        };
        let text = div()
            .id("start-result")
            .test_support()
            .role(if failed { Role::Alert } else { Role::Status })
            .aria_label(text.clone())
            .flex_1()
            .min_w_0()
            .text_sm()
            .child(if failed {
                div().text_color(danger).child(text)
            } else {
                muted(text, cx)
            });
        h_flex()
            .gap_3()
            .child(button)
            .child(text)
            .into_any_element()
    }
}

impl Render for Disconnected {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let Connection::Disconnected(reason) = store.connection() else {
            return div().into_any_element();
        };
        let reason = format!("{reason} Trying again every few seconds.");
        let can_start = store.client().can_start_service();
        let alert = Alert::error("disconnected", reason).title("Not connected to the daemon");
        v_flex()
            .id("not-connected")
            .test_support()
            .px_6()
            .pt_4()
            .gap_3()
            .child(alert)
            .when(can_start, |this| this.child(self.offer(cx)))
            .into_any_element()
    }
}
