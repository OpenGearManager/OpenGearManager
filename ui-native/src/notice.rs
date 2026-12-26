// SPDX-License-Identifier: MIT
//! Short messages about what just happened: "Kept.", or why something did not work.
//!
//! They are shown in the bar at the top of the window, which keeps room for them. So they
//! cover nothing, take no click that was meant for a button, and move nothing when they come
//! and go. Call [`notify`]; do not use GPUI Kit's notifications, which lie over the page.
//!
//! What belongs to a field is said at the field, and what stays true (no daemon, a device
//! that does not open) by the page.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, Global, Hsla, SharedString, Task, TestSupportExt as _, Window, div,
};

use crate::ui::muted;

/// Time to read one. Errors stay until they are closed or something else is said.
const SHOWN: Duration = Duration::from_secs(6);
/// With a button, there is more to decide.
const SHOWN_WITH_ACTION: Duration = Duration::from_secs(12);
/// What comes within this time belongs together: three settings that were refused at once.
const TOGETHER: Duration = Duration::from_millis(500);
/// A longer text may not fit; its tooltip has all of it.
const LONG: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    Success,
    Error,
}

impl Kind {
    fn look(self, cx: &App) -> (IconName, Hsla) {
        let theme = cx.theme();
        match self {
            Self::Info => (IconName::Info, theme.info),
            Self::Success => (IconName::CircleCheck, theme.success),
            Self::Error => (IconName::CircleX, theme.danger),
        }
    }
}

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct Notice {
    pub kind: Kind,
    pub text: SharedString,
    action: Option<(SharedString, Run)>,
}

impl Notice {
    fn new(kind: Kind, text: impl Into<SharedString>) -> Self {
        Self {
            kind,
            text: text.into(),
            action: None,
        }
    }

    pub fn info(text: impl Into<SharedString>) -> Self {
        Self::new(Kind::Info, text)
    }

    pub fn success(text: impl Into<SharedString>) -> Self {
        Self::new(Kind::Success, text)
    }

    pub fn error(text: impl Into<SharedString>) -> Self {
        Self::new(Kind::Error, text)
    }

    /// A button beside the text. Pressing it closes the message.
    pub fn action(
        mut self,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.action = Some((label.into(), Rc::new(run)));
        self
    }
}

/// Says it. What was said before goes away, but not what was said at the same time.
pub fn notify(notice: Notice, cx: &mut App) {
    notices(cx).update(cx, |list, cx| list.push(notice, cx));
}

/// The messages of the app, which are a view: the shell gives it its place.
pub fn notices(cx: &mut App) -> Entity<Notices> {
    if let Some(slot) = cx.try_global::<Slot>() {
        return slot.0.clone();
    }
    let list = cx.new(|_| Notices::default());
    cx.set_global(Slot(list.clone()));
    list
}

struct Slot(Entity<Notices>);

impl Global for Slot {}

#[derive(Default)]
pub struct Notices {
    /// The last is shown.
    list: Vec<Notice>,
    /// Another message joins these.
    open: bool,
    closing: Option<Task<()>>,
}

impl Notices {
    /// The messages there are now, the one shown first.
    pub fn all(&self) -> impl Iterator<Item = &Notice> {
        self.list.iter().rev()
    }

    fn push(&mut self, notice: Notice, cx: &mut Context<Self>) {
        if !self.open {
            self.list.clear();
        }
        // The same twice says no more than once.
        self.list
            .retain(|n| (n.kind, &n.text) != (notice.kind, &notice.text));
        self.list.push(notice);
        self.open = true;
        let time = if self.list.iter().any(|n| n.action.is_some()) {
            SHOWN_WITH_ACTION
        } else {
            SHOWN
        };
        self.closing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOGETHER).await;
            _ = this.update(cx, |this, _| this.open = false);
            cx.background_executor().timer(time).await;
            _ = this.update(cx, |this, cx| {
                this.list.retain(|n| n.kind == Kind::Error);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.list.clear();
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.list.pop();
        cx.notify();
    }
}

impl Render for Notices {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(notice) = self.list.last().cloned() else {
            return div().into_any_element();
        };
        let more = self.list.len() - 1;
        let (icon, color) = notice.kind.look(cx);
        let text = LiveRegion::new("message-text", notice.text.clone())
            .text_sm()
            .line_clamp(2);
        let text = match notice.kind {
            Kind::Error => text.assertive(),
            _ => text,
        };
        let full = notice.text.clone();
        let action = notice.action.map(|(label, run)| {
            Button::new("message-action")
                .outline()
                .xsmall()
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close(cx);
                    run(window, cx);
                }))
        });
        h_flex()
            .id("message")
            .test_support()
            .aria_label(notice.text)
            .min_w_0()
            .max_h_full()
            .gap_2()
            .pl_2()
            .pr_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(color)
            .bg(color.opacity(0.06))
            .line_height(gpui_kit::relative(1.3))
            .when(full.chars().count() > LONG, |this| {
                this.tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
            })
            .child(Icon::new(icon).size_4().flex_shrink_0().text_color(color))
            .child(div().min_w_0().py_0p5().child(text))
            .children(action)
            .when(more > 0, |this| {
                this.child(muted(format!("+{more}"), cx).text_xs())
            })
            .child(
                Button::new("message-close")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .accessibility_label("Close the message")
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .into_any_element()
    }
}
