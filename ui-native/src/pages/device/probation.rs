// SPDX-License-Identifier: MIT
//! "Keep these settings?": a change that could make the computer unusable is taken back by
//! the device unless the user confirms it in time. The dialog belongs to the window, so it
//! stays when the page is left.

use std::time::Duration;

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, SharedString, Task, TestSupportExt as _, Window, div};
use ogm_plugin_api::{ConfirmRequest, DeviceId};
use serde_json::Value;

use super::errors::plain;
use crate::backend::Client;
use crate::ui::{Notice, notify};

/// More often than the seconds shown, to not skip one.
const TICK: Duration = Duration::from_millis(250);

struct Countdown {
    message: SharedString,
    seconds: u32,
    left: u32,
    dialog: Option<DialogId>,
    _tick: Task<()>,
}

/// Asks, and tells the device what the user chose. Closing the dialog takes the change back.
pub fn ask(
    device: DeviceId,
    request: ConfirmRequest,
    client: Client,
    window: &mut Window,
    cx: &mut App,
) {
    let countdown = cx.new(|cx| Countdown::new(&request, window, cx));
    let view = countdown.clone();
    let id = window.open_alert_dialog(cx, move |dialog, _, _| {
        let choose = |keep: bool| {
            let action = if keep {
                request.confirm_action.clone()
            } else {
                request.revert_action.clone()
            };
            let (client, device) = (client.clone(), device.clone());
            move |_: &_, window: &mut Window, cx: &mut App| {
                let call = client.action(device.clone(), &action, Value::Null);
                // Not a task of a view: the dialog is gone when the answer comes.
                window
                    .spawn(cx, async move |cx| {
                        let result = call.await;
                        _ = cx.update(|_, cx| {
                            let note = match result {
                                Ok(_) if keep => Notice::success("Kept."),
                                Ok(_) => Notice::success("Reverted."),
                                Err(e) => Notice::error(plain(&e)),
                            };
                            notify(note, cx);
                        });
                    })
                    .detach();
                true
            }
        };
        dialog
            .title("Keep these settings?")
            .description(view.clone())
            .confirm()
            .ok_text("Keep")
            .ok_variant(ButtonVariant::Primary)
            .cancel_text("Revert")
            .on_ok(choose(true))
            .on_cancel(choose(false))
    });
    countdown.update(cx, |this, _| this.dialog = Some(id));
}

impl Countdown {
    fn new(request: &ConfirmRequest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let seconds = request.seconds;
        Self {
            message: request.message.clone().into(),
            seconds,
            left: seconds,
            dialog: None,
            _tick: cx.spawn_in(window, async move |this, cx| {
                let executor = cx.background_executor().clone();
                let start = executor.now();
                loop {
                    executor.timer(TICK).await;
                    let passed = (executor.now() - start).as_secs();
                    let left = seconds.saturating_sub(u32::try_from(passed).unwrap_or(u32::MAX));
                    let went_on = this.update_in(cx, |this, window, cx| {
                        if left != this.left {
                            this.left = left;
                            cx.notify();
                        }
                        if left == 0 {
                            this.time_is_up(window, cx);
                        }
                    });
                    if went_on.is_err() || left == 0 {
                        break;
                    }
                }
            }),
        }
    }

    /// The device takes the change back by itself, and says so with an event.
    fn time_is_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.take() {
            window.close_dialog_by_id(dialog, cx);
        }
        let text = "Not confirmed: the previous values were restored.";
        notify(Notice::info(text), cx);
    }
}

impl Render for Countdown {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let left: SharedString = format!("Reverting in {} s.", self.left).into();
        let part = self.left as f32 / self.seconds.max(1) as f32;
        v_flex()
            .id("countdown")
            .test_support()
            .aria_label(left.clone())
            .gap_2()
            .child(div().child(self.message.clone()))
            .child(div().child(left.clone()))
            .child(
                Progress::new("countdown-bar")
                    .value(part * 100.)
                    .accessibility_label(left),
            )
    }
}
