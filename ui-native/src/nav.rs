// SPDX-License-Identifier: MIT
//! The navigation on the left. A view of its own: the shell shows it cached, so that a page
//! that changes many times a second (the mixer's meters) does not draw it anew.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::sidebar::{
    Sidebar, SidebarCollapsible, SidebarFooter, SidebarGroup, SidebarHeader, SidebarItem,
    SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::{
    ActiveTheme as _, Collapsible, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, ElementId, SharedString, Window, div, px};
use ogm_mixer_model::DEVICE_ID as MIXER_DEVICE;
use ogm_plugin_api::{DeviceId, Management};
use ogm_protocol::api::DeviceSummary;

use crate::APP_NAME;
use crate::backend::Connection;
use crate::pages::devices::{class_icon, state_color, state_of};
use crate::route::Route;
use crate::state::AppState;
use crate::ui::{count, dot, muted};

/// Beside the page, and folded to its icons.
pub const WIDTH: f32 = 240.;
pub const FOLDED: f32 = 48.;

pub struct Nav {
    state: AppState,
    pub collapsed: bool,
}

impl Nav {
    pub fn new(state: &AppState, cx: &mut Context<Self>) -> Self {
        cx.observe(&state.store, |_, _, cx| cx.notify()).detach();
        cx.observe(&state.actions, |_, _, cx| cx.notify()).detach();
        cx.observe(&state.drafts, |_, _, cx| cx.notify()).detach();
        cx.observe(&state.plugins, |_, _, cx| cx.notify()).detach();
        Self {
            state: state.clone(),
            collapsed: false,
        }
    }

    fn item(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: IconName,
        route: Route,
        cx: &mut Context<Self>,
    ) -> SidebarMenuItem {
        SidebarMenuItem::new(label)
            .id(id.into())
            .icon(icon)
            // The focus ring is drawn on the border, and cut off outside of it.
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .active(self.state.store.read(cx).route().same_page(&route))
            .on_click(cx.listener(move |this, _, _, cx| this.state.navigate(route.clone(), cx)))
    }

    fn device_item(&self, d: &DeviceSummary, cx: &mut Context<Self>) -> SidebarMenuItem {
        let state = state_of(d);
        let dirty = self.state.drafts.read(cx).has(&d.info.id);
        self.item(
            nav_id(&d.info.id),
            d.info.name.clone(),
            class_icon(d.info.class),
            Route::device(d.info.id.clone()),
            cx,
        )
        .suffix(move |_, cx| {
            h_flex()
                .gap_2()
                .when(dirty, |this| this.child(muted("edited", cx).text_xs()))
                .child(dot(state_color(&state, cx)))
        })
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let store = self.state.store.read(cx);
        let mixer = store.has_mixer();
        let mixer_on = (store.device(&DeviceId::from_raw(MIXER_DEVICE)))
            .is_some_and(|d| d.management == Management::Managed);
        let listed: Vec<_> = store.listed_devices().cloned().collect();
        let (unmanaged, managed): (Vec<_>, Vec<_>) = listed
            .iter()
            .partition(|d| d.management == Management::Unmanaged);

        let mut devices = vec![self.item(
            "nav-devices",
            "All devices",
            IconName::Cable,
            Route::Devices,
            cx,
        )];
        devices.extend(managed.into_iter().map(|d| self.device_item(d, cx)));
        let unmanaged: Vec<_> = (unmanaged.into_iter())
            .map(|d| self.device_item(d, cx))
            .collect();

        let dirty = self.state.actions.read(cx).is_dirty();
        let actions = self.item(
            "nav-actions",
            "Actions",
            IconName::LayoutGrid,
            Route::actions(),
            cx,
        );
        let mut controls = vec![actions.when(dirty, |item| {
            item.suffix(|_, cx| muted("edited", cx).text_xs())
        })];
        if mixer {
            let item = self.item(
                "nav-mixer",
                "Mixer",
                IconName::SlidersVertical,
                Route::mixer(),
                cx,
            );
            controls.push(item.when(!mixer_on, |item| {
                item.suffix(|_, cx| muted("off", cx).text_xs())
            }));
        }
        let plugins = self.item(
            "nav-plugins",
            "Plugins",
            IconName::Puzzle,
            Route::Plugins,
            cx,
        );
        let updates = self.state.plugins.read(cx).updates();
        let system = [
            plugins.when(updates > 0, |item| {
                item.suffix(move |_, cx| muted(count(updates, "update"), cx).text_xs())
            }),
            self.item(
                "nav-status",
                "Status",
                IconName::Activity,
                Route::Status,
                cx,
            ),
        ];
        Sidebar::new("sidebar")
            .collapsible(SidebarCollapsible::Icon)
            .collapsed(self.collapsed)
            .w(px(WIDTH))
            .header(SidebarHeader::new().child(self.connection(cx)))
            .child(Section::new("Devices", devices).first())
            .when(!unmanaged.is_empty(), |this| {
                this.child(Section::new("Not managed", unmanaged))
            })
            .child(Section::new("Controls", controls))
            .child(Section::new("System", system))
            .when(!self.collapsed, |this| {
                this.footer(SidebarFooter::new().child(self.version(cx)))
            })
    }

    /// This version, and whether there is a newer one, which the Status page tells about.
    fn version(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
        let state = self.state.plugins.read(cx).state();
        let Some(update) = state.and_then(|s| s.ogm.update.as_ref()) else {
            return muted(version, cx).text_xs().into_any_element();
        };
        Button::new("new-version")
            .ghost()
            .xsmall()
            .label(format!("Version {} is available", update.version))
            .on_click(cx.listener(|this, _, _, cx| this.state.navigate(Route::Status, cx)))
            .into_any_element()
    }

    /// The program's name and what it is connected to.
    fn connection(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (color, label) = match self.state.store.read(cx).connection() {
            Connection::Connecting => (theme.warning, "Connecting…"),
            Connection::Daemon(_) => (theme.success, "Connected to daemon"),
            Connection::Demo => (theme.success, "Demo data"),
            Connection::Disconnected(_) => (theme.danger, "Disconnected"),
        };
        h_flex()
            .gap_2()
            .min_w_0()
            .child(dot(color))
            .when(!self.collapsed, |this| {
                this.child(
                    v_flex()
                        .min_w_0()
                        .child(div().font_semibold().truncate().child(APP_NAME))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(label),
                        ),
                )
            })
    }
}

impl Render for Nav {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sidebar(cx)
    }
}

/// The id of a device's entry in the sidebar.
pub fn nav_id(device: &DeviceId) -> SharedString {
    format!("nav-{device}").into()
}

/// A group of the sidebar, with room above its title.
#[derive(Clone)]
struct Section {
    group: SidebarGroup<SidebarMenu>,
    first: bool,
}

impl Section {
    fn new(title: &'static str, items: impl IntoIterator<Item = SidebarMenuItem>) -> Self {
        Self {
            group: SidebarGroup::new(title).child(SidebarMenu::new().children(items)),
            first: false,
        }
    }

    fn first(mut self) -> Self {
        self.first = true;
        self
    }
}

impl Collapsible for Section {
    fn collapsed(mut self, collapsed: bool) -> Self {
        self.group = self.group.collapsed(collapsed);
        self
    }

    fn is_collapsed(&self) -> bool {
        self.group.is_collapsed()
    }
}

impl SidebarItem for Section {
    fn render(
        self,
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        div()
            .when(!self.first, |this| this.pt_4())
            .child(self.group.render(id, window, cx))
    }
}
