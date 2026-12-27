// SPDX-License-Identifier: MIT
//! The device list: what the daemon found, the state of each device, and whether OGM
//! manages it.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Hsla, Role, SharedString, Task, TestSupportExt as _, Window,
    div, px,
};
use ogm_plugin_api::Management;
use ogm_plugin_api::schema::DeviceClass;
use ogm_protocol::api::DeviceSummary;
use ogm_protocol::rpc::RpcError;

use crate::pages::device::plain_text;
use crate::pages::manage::told;
use crate::pages::plugins::offers;
use crate::route::Route;
use crate::state::AppState;
use crate::store::Store;
use crate::ui::{Notice, Page, cut, frame, heading, muted, notify, notify_error, pressable};

/// What a device is doing, from its summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    /// Found, but left alone.
    Unmanaged,
    Paused,
    Connected,
    /// Managed, but not open (yet).
    NotOpen,
    Failed(String),
}

pub fn state_of(d: &DeviceSummary) -> DeviceState {
    match (d.management, &d.error) {
        (Management::Unmanaged, _) => DeviceState::Unmanaged,
        (Management::Paused, _) => DeviceState::Paused,
        (Management::Managed, Some(e)) => DeviceState::Failed(e.clone()),
        (Management::Managed, None) if d.open => DeviceState::Connected,
        (Management::Managed, None) => DeviceState::NotOpen,
    }
}

impl DeviceState {
    pub fn label(&self) -> &'static str {
        match self {
            DeviceState::Unmanaged => "Not managed",
            DeviceState::Paused => "Paused",
            DeviceState::Connected => "Connected",
            DeviceState::NotOpen => "Not open",
            DeviceState::Failed(_) => "Error",
        }
    }
}

pub fn state_color(state: &DeviceState, cx: &App) -> Hsla {
    let theme = cx.theme();
    match state {
        DeviceState::Unmanaged => theme.transparent,
        DeviceState::NotOpen => theme.muted_foreground,
        DeviceState::Paused => theme.warning,
        DeviceState::Connected => theme.success,
        DeviceState::Failed(_) => theme.danger,
    }
}

pub fn class_icon(class: DeviceClass) -> IconName {
    match class {
        DeviceClass::Mouse => IconName::Mouse,
        DeviceClass::Keyboard => IconName::Keyboard,
        DeviceClass::Headset => IconName::Headphones,
        DeviceClass::MacroPad => IconName::Grid3x3,
        DeviceClass::Gpu => IconName::Gpu,
        DeviceClass::EyeTracker => IconName::ScanEye,
        DeviceClass::Other => IconName::SquareDashed,
    }
}

pub struct DevicesPage {
    state: AppState,
    store: Entity<Store>,
    /// A running rescan or management change; dropping it would hide its result.
    busy: Option<Task<()>>,
}

impl DevicesPage {
    pub fn new(state: &AppState, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state.store, |_, _, cx| cx.notify()).detach();
        cx.observe(&state.plugins, |_, _, cx| cx.notify()).detach();
        Self {
            state: state.clone(),
            store: state.store.clone(),
            busy: None,
        }
    }

    /// Wait for `task` with the page's buttons disabled, then say how it went.
    fn run<T: 'static>(
        &mut self,
        task: Task<Result<T, RpcError>>,
        done: impl FnOnce(T) -> Option<Notice> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.busy = None;
                cx.notify();
                match result.map(done) {
                    Ok(Some(note)) => notify(note, cx),
                    Ok(None) => {}
                    Err(e) => notify_error(&e, cx),
                }
            });
        }));
        cx.notify();
    }

    fn rescan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.store.update(cx, |store, cx| store.rescan(cx));
        self.run(task, |()| None, window, cx);
    }

    fn set_management(
        &mut self,
        device: &DeviceSummary,
        management: Management,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = self
            .store
            .update(cx, |store, cx| store.set_management(device, management, cx));
        self.run(task, |d| Some(told(&d)), window, cx);
    }

    fn row(&self, d: &DeviceSummary, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = state_of(d);
        let tag = match &state {
            DeviceState::Connected => Tag::success(),
            DeviceState::Paused => Tag::warning(),
            DeviceState::Failed(_) => Tag::danger(),
            DeviceState::Unmanaged | DeviceState::NotOpen => Tag::secondary(),
        };
        let (action, management) = match d.management {
            Management::Unmanaged => ("Manage", Management::Managed),
            Management::Paused => ("Resume", Management::Managed),
            Management::Managed => ("Pause", Management::Paused),
        };
        let accent = cx.theme().accent.opacity(0.5);
        let device = d.clone();
        let open = Route::device(d.info.id.clone());
        let id = SharedString::from(d.info.id.to_string());
        h_flex()
            .id(id.clone())
            .test_support()
            .role(Role::ListItem)
            .aria_label(format!("{}, {}", d.info.name, state.label()))
            .w_full()
            .flex_wrap()
            .gap_x_3()
            .gap_y_1()
            .px_2()
            .py_2()
            .child(pressable(
                h_flex()
                    .id(SharedString::from(format!("open-{id}")))
                    .test_support()
                    .aria_label(d.info.name.clone())
                    .cursor_pointer()
                    .flex_1()
                    // Else the state and the button go below.
                    .min_w(px(200.))
                    .gap_3()
                    .px_2()
                    .py_1()
                    .border_1()
                    .border_color(cx.theme().transparent)
                    .rounded(cx.theme().radius)
                    .hover(|style| style.bg(accent))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.state.navigate(open.clone(), cx)),
                    )
                    .child(
                        Icon::new(class_icon(d.info.class))
                            .size_5()
                            .flex_shrink_0()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(cut(d.info.name.clone()).font_medium())
                            .child(
                                cut(format!("{} · {}", d.info.vendor, d.info.id))
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .when_some(d.error.clone(), |this, e| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().danger)
                                        .child(plain_text(&e)),
                                )
                            }),
                    ),
                cx,
            ))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_3()
                    .px_2()
                    .child(tag.outline().child(state.label()))
                    .child(
                        Button::new(SharedString::from(format!("manage-{id}")))
                            .outline()
                            .small()
                            .label(action)
                            .disabled(self.busy.is_some())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_management(&device, management, window, cx);
                            })),
                    ),
            )
    }

    fn section(
        &self,
        title: &'static str,
        devices: Vec<DeviceSummary>,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if devices.is_empty() {
            return None;
        }
        let border = cx.theme().border;
        let rows = devices.iter().enumerate().map(|(i, d)| {
            div()
                .when(i > 0, |this| this.border_t_1().border_color(border))
                .child(self.row(d, cx))
        });
        let rows: Vec<_> = rows.collect();
        Some(
            v_flex()
                .gap_2()
                .child(heading(title))
                .child(frame(cx).children(rows)),
        )
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        // The shell says why, if the daemon is gone.
        if !store.is_loaded() {
            return muted("The devices appear here as soon as the daemon answers.", cx)
                .into_any_element();
        }
        let (unmanaged, managed): (Vec<_>, Vec<_>) = store
            .listed_devices()
            .cloned()
            .partition(|d| d.management == Management::Unmanaged);
        if managed.is_empty() && unmanaged.is_empty() {
            return Empty::new()
                .header(
                    EmptyHeader::new()
                        .title(EmptyTitle::new().child("No devices found"))
                        .description(
                            EmptyDescription::new()
                                .child("Plug a device in, or get the plugin for it."),
                        ),
                )
                .child(
                    Button::new("get-plugins")
                        .outline()
                        .label("Get plugins")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.navigate(Route::Plugins, cx);
                        })),
                )
                .into_any_element();
        }
        v_flex()
            .gap_6()
            .children(self.section("Managed", managed, cx))
            .children(self.section("Found, not managed", unmanaged, cx))
            .into_any_element()
    }
}

impl Render for DevicesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.store.read(cx).connection().is_ready();
        let rescan = Button::new("rescan")
            .outline()
            .icon(IconName::RefreshCw)
            .label("Rescan")
            .loading(self.busy.is_some())
            .disabled(!ready)
            .on_click(cx.listener(|this, _, window, cx| this.rescan(window, cx)));
        Page::new("devices-page", "Devices")
            .action(rescan)
            .children(offers(&self.state, cx))
            .child(self.list(cx))
    }
}
