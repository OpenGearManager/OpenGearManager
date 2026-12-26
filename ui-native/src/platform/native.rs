// SPDX-License-Identifier: MIT

use std::path::Path;

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::{App, AsyncApp, PathPromptOptions};

use super::{FileFilter, PickedFile, PluginPage, check_size};
use crate::desktop::plugin_page;

pub async fn pick_file(filter: FileFilter, cx: &AsyncApp) -> Result<Option<PickedFile>, String> {
    let options = PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(filter.title.clone()),
    };
    let answer = cx.update(|cx| cx.prompt_for_paths(options)).await;
    let paths = match answer {
        Ok(Ok(paths)) => paths,
        Ok(Err(e)) => return Err(format!("cannot open the file dialog: {e}")),
        // The window is gone.
        Err(_) => None,
    };
    let Some(path) = paths.and_then(|p| p.into_iter().next()) else {
        return Ok(None);
    };
    let read = cx.background_executor().spawn(async move {
        let name = path.file_name().unwrap_or_default();
        let name = name.to_string_lossy().into_owned();
        filter.check(&name)?;
        let bytes = read(&path, &name)?;
        Ok(Some(PickedFile { name, bytes }))
    });
    read.await
}

fn read(path: &Path, name: &str) -> Result<Vec<u8>, String> {
    let error = |e: std::io::Error| format!("cannot read `{name}`: {e}");
    check_size(name, std::fs::metadata(path).map_err(error)?.len())?;
    std::fs::read(path).map_err(error)
}

/// The app keeps its own list of pages to go back to.
pub const HAS_HISTORY: bool = false;

/// The native app has no address.
pub fn location() -> Option<String> {
    None
}

pub fn set_location(_address: &str, _new_entry: bool) {}

pub fn locations() -> UnboundedReceiver<String> {
    unbounded().1
}

/// Every Enter is a key of its own here.
pub fn one_enter(_: &mut App) {}

pub const HAS_PLUGIN_PAGES: bool = true;

/// `Ok` once the page is loaded.
pub async fn open_plugin_page(page: PluginPage) -> Result<(), String> {
    plugin_page::open(page).await
}

/// `false`: it is not open.
pub fn plugin_page_to_front(key: &str) -> bool {
    plugin_page::to_front(key)
}
