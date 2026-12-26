// SPDX-License-Identifier: MIT
//! The tray icon: a click or "Show" shows the window, "Quit" ends the app.
//!
//! Linux only so far: a StatusNotifierItem over D-Bus ([`linux`]). **Windows and macOS: not
//! yet.** There, and on desktops without a tray, the app works without one.

#[cfg(target_os = "linux")]
mod linux;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::channel::mpsc::UnboundedSender;

use super::Event;

/// Its icon stays until the app ends.
#[derive(Clone, Default)]
pub struct Tray {
    shown: Arc<AtomicBool>,
}

impl Tray {
    /// Shows the icon as soon as the desktop has a tray, which may start after the app.
    pub fn start(events: UnboundedSender<Event>) -> Self {
        let tray = Self::default();
        #[cfg(target_os = "linux")]
        linux::start(tray.clone(), events);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = events;
            tracing::debug!("no tray icon on this system yet");
        }
        tray
    }

    /// Whether there is an icon to bring the window back with.
    pub fn is_shown(&self) -> bool {
        self.shown.load(Ordering::Relaxed)
    }

    #[cfg(target_os = "linux")]
    fn set_shown(&self, shown: bool) {
        self.shown.store(shown, Ordering::Relaxed);
    }
}
