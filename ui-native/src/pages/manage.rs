// SPDX-License-Identifier: MIT
//! A device OGM leaves alone (not managed) or has released for now (paused), and the buttons
//! to change that, also for the page of a device in use.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, SharedString, TestSupportExt as _, Window, div};
use ogm_plugin_api::{DeviceId, Management};
use ogm_protocol::api::DeviceSummary;

use crate::pages::device::plain_text;
use crate::state::AppState;
use crate::ui::{Notice, Page, muted, notify, notify_error};

pub struct ManagePage {
    id: DeviceId,
    state: AppState,
    busy: bool,
}

impl ManagePage {
    pub fn new(id: DeviceId, state: &AppState, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state.store, |_, _, cx| cx.notify()).detach();
        cx.observe(&state.drafts, |_, _, cx| cx.notify()).detach();
        Self {
            id,
            state: state.clone(),
            busy: false,
        }
    }

    fn manage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.state.store.read(cx).device(&self.id).cloned() else {
            return;
        };
        self.busy = true;
        cx.notify();
        let page = cx.weak_entity();
        let to = Management::Managed;
        set_management(&self.state, &device, to, window, cx, move |_, cx| {
            _ = page.update(cx, |this, cx| {
                this.busy = false;
                cx.notify();
            });
        });
    }
}

/// What the user is told once the management of a device has changed.
pub fn told(d: &DeviceSummary) -> Notice {
    let name = &d.info.name;
    match (d.management, &d.error) {
        (Management::Managed, Some(e)) => Notice::error(format!(
            "{name} is managed, but did not open. {}",
            plain_text(e)
        )),
        (Management::Managed, None) => Notice::success(format!("{name} is managed.")),
        (Management::Paused, _) => Notice::success(format!(
            "{name} is paused: released, with its settings kept."
        )),
        (Management::Unmanaged, _) => Notice::success(format!("{name} is no longer managed.")),
    }
}

/// Changes the management and says how it went. `finished` is told
/// whether it worked.
fn set_management(
    state: &AppState,
    device: &DeviceSummary,
    management: Management,
    window: &mut Window,
    cx: &mut App,
    finished: impl FnOnce(bool, &mut App) + 'static,
) {
    let task = (state.store).update(cx, |store, cx| store.set_management(device, management, cx));
    // Not a task of the page: another one takes its place when this works.
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            _ = cx.update(|_, cx| {
                finished(result.is_ok(), cx);
                match result {
                    Ok(device) => notify(told(&device), cx),
                    Err(e) => notify_error(&e, cx),
                }
            });
        })
        .detach();
}

/// Releases a device in use. Changes that were not applied stay.
pub fn pause(
    state: &AppState,
    device: &DeviceSummary,
    window: &mut Window,
    cx: &mut App,
    finished: impl FnOnce(bool, &mut App) + 'static,
) {
    let to = Management::Paused;
    set_management(state, device, to, window, cx, finished);
}

/// Stops managing a device if the user confirms.
pub fn ask_stop(state: &AppState, device: &DeviceSummary, window: &mut Window, cx: &mut App) {
    let (state, device) = (state.clone(), device.clone());
    let title: SharedString = format!("Stop managing {}?", device.info.name).into();
    let mut text = "The device is released and not opened any more. Its saved settings are kept: \
                    they are back when you manage it again."
        .to_owned();
    match state.drafts.read(cx).count(&device.info.id) {
        0 => {}
        1 => text += " The change you did not apply is lost.",
        n => text += &format!(" The {n} changes you did not apply are lost."),
    }
    let text = SharedString::from(text);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (state, device) = (state.clone(), device.clone());
        dialog
            .title(title.clone())
            .description(text.clone())
            .confirm()
            .ok_text("Stop managing")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let (drafts, id) = (state.drafts.clone(), device.info.id.clone());
                let to = Management::Unmanaged;
                set_management(&state, &device, to, window, cx, move |ok, cx| {
                    // Otherwise the changes are still of use.
                    if ok {
                        drafts.update(cx, |drafts, cx| drafts.discard(&id, cx));
                    }
                });
                true
            })
    });
}

impl Render for ManagePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let device = self.state.store.read(cx).device(&self.id).cloned();
        let name = (device.as_ref()).map_or_else(|| self.id.to_string(), |d| d.info.name.clone());
        let about = match device.as_ref().map(|d| d.info.vendor.as_str()) {
            Some(vendor) if !vendor.is_empty() => format!("{vendor} · {}", self.id),
            _ => self.id.to_string(),
        };
        let paused = (device.as_ref()).is_some_and(|d| d.management == Management::Paused);
        let changes = self.state.drafts.read(cx).count(&self.id);
        let (title, texts, button) = if paused {
            (
                "Paused",
                vec![
                    "The device is released, so that other programs can use it. Its settings are \
                     kept and applied again when you resume."
                        .to_owned(),
                ],
                "Resume",
            )
        } else {
            (
                "Not managed",
                vec![
                    "OpenGearManager found this device but leaves it alone: it does not \
                     open it or change any setting."
                        .to_owned(),
                    "Managing it opens the device, applies the settings saved for it, if there \
                     are any, and handles its keys. Close the vendor's own software first (G HUB, \
                     SteelSeries GG, Elgato Stream Deck, …): two programs that control one device \
                     get in each other's way."
                        .to_owned(),
                ],
                "Manage this device",
            )
        };
        let waiting = match changes {
            0 => None,
            1 => Some("1 change is not applied. It waits until you resume.".to_owned()),
            n => Some(format!(
                "{n} changes are not applied. They wait until you resume."
            )),
        };
        let theme = cx.theme();
        let card = v_flex()
            .id("manage-card")
            .test_support()
            .aria_label(title)
            .p_4()
            .gap_3()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .child(div().font_semibold().child(title))
            .children(texts.into_iter().map(|text| muted(text, cx)))
            .children(
                waiting
                    .filter(|_| paused)
                    .map(|text| div().text_sm().child(text)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("manage")
                            .primary()
                            .label(button)
                            .loading(self.busy)
                            .disabled(self.busy || device.is_none())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.manage(window, cx);
                            })),
                    )
                    .children(device.filter(|_| paused).map(|device| {
                        Button::new("stop-managing")
                            .ghost()
                            .label("Stop managing…")
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                ask_stop(&this.state, &device, window, cx);
                            }))
                    })),
            );
        Page::new("manage-page", name)
            .description(about)
            .child(card)
    }
}
