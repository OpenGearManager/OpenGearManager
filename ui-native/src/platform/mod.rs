// SPDX-License-Identifier: MIT
//! What the native app and the browser do differently, besides reaching the daemon
//! ([`crate::backend`]). Both have the same functions, so pages need no `cfg`.
//!
//! - [`pick_file`]: let the user choose a file, and read it.
//! - [`location`], [`set_location`], [`locations`]: the browser's address and back button.
//! - [`open_plugin_page`]: a plugin's settings page in a window of its own.
//! - [`one_enter`]: a press of Enter counts once in the browser too.

// Only the browser needs it; the tests run natively.
#[cfg(any(target_family = "wasm", test))]
mod enter;

#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(target_family = "wasm")]
mod web;

#[cfg(not(target_family = "wasm"))]
use native as imp;
#[cfg(target_family = "wasm")]
use web as imp;

pub use imp::{
    HAS_HISTORY, HAS_PLUGIN_PAGES, location, locations, one_enter, open_plugin_page,
    plugin_page_to_front, set_location,
};

use gpui_kit::{AsyncApp, SharedString};

/// Pictures and equalizer files are far smaller; a mistaken choice must not fill the memory.
pub const MAX_FILE: u64 = 32 << 20;

/// A settings page a plugin brings as HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPage {
    /// What it is about, such as the action: each has one window.
    pub key: String,
    /// The window's.
    pub title: String,
    /// Folder on the daemon's machine; the page may load files from here only.
    pub root: String,
    /// The page, relative to `root`.
    pub entry: String,
    /// Script that connects the page with its plugin. It can hold secrets of the plugin's.
    pub bootstrap: String,
}

/// Which files to offer.
#[derive(Debug, Clone)]
pub struct FileFilter {
    /// Title of the dialog, where it has one: "Choose a picture".
    pub title: SharedString,
    /// Lower-case extensions without the dot. Empty: any file.
    pub extensions: &'static [&'static str],
}

impl FileFilter {
    pub const IMAGES: &'static [&'static str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

    pub fn new(title: impl Into<SharedString>, extensions: &'static [&'static str]) -> Self {
        Self {
            title: title.into(),
            extensions,
        }
    }

    /// The dialogs only suggest a type, or cannot filter at all.
    fn check(&self, name: &str) -> Result<(), String> {
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
        let fits = extension.is_some_and(|e| self.extensions.contains(&e.as_str()));
        if self.extensions.is_empty() || fits {
            return Ok(());
        }
        let list = self.extensions.join(", ");
        Err(format!("`{name}` is not a file of these types: {list}"))
    }
}

fn check_size(name: &str, size: u64) -> Result<(), String> {
    if size <= MAX_FILE {
        return Ok(());
    }
    let limit = MAX_FILE >> 20;
    Err(format!("`{name}` is larger than {limit} MB"))
}

/// A file the user chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedFile {
    /// Without folders.
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Lets the user choose one file and reads it. `Ok(None)`: they closed the dialog. Call it
/// from the click that asks for it: a browser opens the dialog only shortly after one.
///
/// ```text
/// self.picking = Some(cx.spawn_in(window, async move |this, cx| {
///     let filter = FileFilter::new("Choose a picture", FileFilter::IMAGES);
///     match platform::pick_file(filter, cx).await { … }
/// }));
/// ```
pub async fn pick_file(filter: FileFilter, cx: &AsyncApp) -> Result<Option<PickedFile>, String> {
    imp::pick_file(filter, cx).await
}
