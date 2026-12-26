// SPDX-License-Identifier: MIT
//! One module per page. A page is an entity made when the user goes there and dropped when
//! they leave; what must stay longer is in [`AppState`]. Which one a route shows is decided
//! here. How to write one: docs/GUI.md §12.

pub mod actions;
pub mod device;
pub mod devices;
pub mod gallery;
pub mod manage;
pub mod mixer;
pub mod plugins;
pub mod status;

use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle};
use gpui_kit::prelude::*;
use gpui_kit::{AnyView, App, Context, Window};
use ogm_plugin_api::{DeviceId, Management};

use crate::route::Route;
use crate::state::AppState;
use crate::store::Store;

/// The page a route shows now. Another one means another view: a device that is paused has
/// another page than one in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageKey {
    Devices,
    /// The settings of a managed device.
    Device(DeviceId),
    /// A device that is not managed, or paused.
    Manage(DeviceId),
    /// The route names a device that is not there.
    NoDevice(DeviceId),
    Actions,
    Mixer,
    Plugins,
    Status,
    Gallery,
    /// Its section with the widgets that draw: `#page=gallery&tab=canvas`.
    CanvasGallery,
}

impl PageKey {
    /// `None`: not known before the devices are read. A page that is open stays meanwhile,
    /// with what the user changed there.
    pub fn of(store: &Store) -> Option<Self> {
        Some(match store.route() {
            Route::Devices => Self::Devices,
            Route::Device { id, .. } => {
                if !store.is_loaded() {
                    return None;
                }
                match store.device(id).map(|d| d.management) {
                    Some(Management::Managed) => Self::Device(id.clone()),
                    Some(Management::Paused | Management::Unmanaged) => Self::Manage(id.clone()),
                    None => Self::NoDevice(id.clone()),
                }
            }
            Route::Actions { .. } => Self::Actions,
            Route::Mixer { .. } => Self::Mixer,
            Route::Plugins => Self::Plugins,
            Route::Status => Self::Status,
            Route::Gallery { section } if section.as_deref() == Some("canvas") => {
                Self::CanvasGallery
            }
            Route::Gallery { .. } => Self::Gallery,
        })
    }

    pub fn open(&self, state: &AppState, window: &mut Window, cx: &mut App) -> AnyView {
        let id = |id: &DeviceId| id.clone();
        match self {
            Self::Devices => cx
                .new(|cx| devices::DevicesPage::new(state, window, cx))
                .into(),
            Self::Device(d) => cx
                .new(|cx| device::DevicePage::new(id(d), state, window, cx))
                .into(),
            Self::Manage(d) => cx
                .new(|cx| manage::ManagePage::new(id(d), state, window, cx))
                .into(),
            Self::NoDevice(d) => cx.new(|_| NoDevice(id(d))).into(),
            Self::Actions => cx
                .new(|cx| actions::ActionsPage::new(state, window, cx))
                .into(),
            Self::Mixer => cx.new(|cx| mixer::MixerPage::new(state, window, cx)).into(),
            Self::Plugins => cx.new(|cx| plugins::PluginsPage::new(state, cx)).into(),
            Self::Status => cx
                .new(|cx| status::StatusPage::new(state, window, cx))
                .into(),
            Self::Gallery => cx
                .new(|cx| gallery::GalleryPage::new(state, window, cx))
                .into(),
            Self::CanvasGallery => cx.new(crate::widgets::gallery::Gallery::new).into(),
        }
    }
}

struct NoDevice(DeviceId);

impl Render for NoDevice {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = format!(
            "{} is not connected. This page comes back when it is.",
            self.0
        );
        Empty::new().header(
            EmptyHeader::new()
                .title(EmptyTitle::new().child("No such device"))
                .description(EmptyDescription::new().child(text)),
        )
    }
}
