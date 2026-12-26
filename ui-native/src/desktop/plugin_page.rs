// SPDX-License-Identifier: MIT
//! Settings pages of plugins, each in a window of the program `ogm-plugin-page`
//! (`ui-native/plugin-page`). The page gets what it needs on the program's standard input; see
//! there. Its windows close with the app, as their input ends then.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::Mutex;

use futures::channel::oneshot;
use serde_json::json;

use super::APP_ID;
use crate::platform::PluginPage;

const PROGRAM: &str = "ogm-plugin-page";

/// The open pages by their keys, with the program's process id and input.
static OPEN: Mutex<BTreeMap<String, (u32, ChildStdin)>> = Mutex::new(BTreeMap::new());

fn open_pages() -> std::sync::MutexGuard<'static, BTreeMap<String, (u32, ChildStdin)>> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Brings the page to the front if it is open.
pub fn to_front(key: &str) -> bool {
    let mut pages = open_pages();
    let Some((_, input)) = pages.get_mut(key) else {
        return false;
    };
    let told = input.write_all(b"front\n").and_then(|()| input.flush());
    if told.is_err() {
        pages.remove(key);
    }
    told.is_ok()
}

/// Opens the page; `Ok` once it is loaded. Dropping the future does not close it.
pub async fn open(page: PluginPage) -> Result<(), String> {
    open_with(&program(), page).await
}

/// Beside the app, or where a package puts programs that are not for the user. Else from
/// `PATH`.
fn program() -> PathBuf {
    let file = format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX);
    let app = std::env::current_exe().unwrap_or_default();
    let folder = app.parent().unwrap_or(Path::new(""));
    let places = [
        folder.join(&file),
        folder.join("../lib/opengearmanager").join(&file),
    ];
    (places.into_iter().find(|p| p.is_file())).unwrap_or_else(|| file.into())
}

async fn open_with(program: &Path, page: PluginPage) -> Result<(), String> {
    let child = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let child = child.map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            format!("Plugin settings pages need the program {PROGRAM}, which is not installed.")
        }
        _ => format!("Cannot open the page: {e}"),
    })?;
    let (done, result) = oneshot::channel();
    std::thread::spawn(move || watch(child, page, done));
    result.await.unwrap_or(Ok(()))
}

/// From the start of the program to its end.
fn watch(mut child: Child, page: PluginPage, done: oneshot::Sender<Result<(), String>>) {
    let (Some(mut input), Some(output), Some(errors)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return;
    };
    let errors = std::thread::spawn(move || last_lines(errors));
    let request = json!({
        "title": page.title,
        "app_id": APP_ID,
        "root": page.root,
        "entry": page.entry,
        "bootstrap": page.bootstrap,
    });
    // If this fails, the program ended, and says why below.
    let _ = input
        .write_all(format!("{request}\n").as_bytes())
        .and_then(|()| input.flush());
    let id = child.id();
    open_pages().insert(page.key.clone(), (id, input));

    let mut lines = BufReader::new(output).lines().map_while(Result::ok);
    let ready = lines.any(|line| line == "ready");
    let mut done = Some(done);
    if ready && let Some(done) = done.take() {
        let _ = done.send(Ok(()));
    }
    // Until the window is closed.
    lines.for_each(drop);
    let status = child.wait();
    let mut pages = open_pages();
    if pages.get(&page.key).is_some_and(|(open, _)| *open == id) {
        pages.remove(&page.key);
    }
    drop(pages);
    let errors = errors.join().unwrap_or_default();
    // Closed before the page was loaded: no error.
    let failed = !status.is_ok_and(|status| status.success());
    if let Some(done) = done {
        let _ = done.send(if failed {
            Err(explain(&errors))
        } else {
            Ok(())
        });
    }
}

/// Reads all, so that the program never waits, and keeps the end.
fn last_lines(errors: ChildStderr) -> String {
    let mut kept: Vec<String> = Vec::new();
    for line in BufReader::new(errors).lines().map_while(Result::ok) {
        tracing::debug!("{PROGRAM}: {line}");
        if kept.len() == 10 {
            kept.remove(0);
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn explain(errors: &str) -> String {
    // The program is installed without the web view it is linked to.
    if errors.contains("error while loading shared libraries") {
        return "Plugin settings pages need WebKitGTK (the package webkit2gtk-4.1), which is not \
                installed."
            .into();
    }
    match errors.lines().last() {
        Some(line) if !line.is_empty() => format!("Cannot open the page: {line}"),
        _ => "Cannot open the page: the program for it ended.".into(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, Instant};

    use futures::executor::block_on;

    use super::*;

    fn page(key: &str) -> PluginPage {
        PluginPage {
            key: key.into(),
            title: "Demo".into(),
            root: "/plugins/demo".into(),
            entry: "ui/a.html".into(),
            bootstrap: "go()".into(),
        }
    }

    /// A program that does `script` in its own folder.
    fn fake(name: &str, script: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("ogm-page-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(PROGRAM);
        let text = format!("#!/bin/sh\ncd '{}'\n{script}\n", folder.display());
        std::fs::write(&file, text).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    /// Opens it, again if another test's fork still holds the file open.
    fn open(program: &Path, key: &str) -> Result<(), String> {
        for _ in 0..50 {
            match block_on(open_with(program, page(key))) {
                Err(e) if e.contains("Text file busy") => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                result => return result,
            }
        }
        panic!("still busy");
    }

    fn eventually(what: impl Fn() -> bool) {
        let start = Instant::now();
        while !what() {
            assert!(start.elapsed() < Duration::from_secs(10), "too slow");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_page_opens_once_and_comes_to_the_front() {
        let script = "head -n1 > request; echo ready; head -n1 > again; exit 0";
        let program = fake("good", script);
        let folder = program.parent().unwrap().to_owned();
        assert!(!to_front("good"));
        assert_eq!(open(&program, "good"), Ok(()));
        let request = std::fs::read_to_string(folder.join("request")).unwrap();
        let request: serde_json::Value = serde_json::from_str(&request).unwrap();
        assert_eq!(
            request,
            json!({
                "title": "Demo", "app_id": APP_ID, "root": "/plugins/demo",
                "entry": "ui/a.html", "bootstrap": "go()",
            })
        );
        assert!(to_front("good"));
        eventually(|| std::fs::read_to_string(folder.join("again")).is_ok_and(|s| s == "front\n"));
        // It ended.
        eventually(|| !open_pages().contains_key("good"));
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn says_why_a_page_does_not_open() {
        let program = fake(
            "bad",
            "echo 'one' >&2; echo 'the plugin has no page' >&2; exit 1",
        );
        let error = open(&program, "bad").unwrap_err();
        assert_eq!(error, "Cannot open the page: the plugin has no page");
        let _ = std::fs::remove_dir_all(program.parent().unwrap());

        let text = "x: error while loading shared libraries: libwebkit2gtk-4.1.so.0: cannot open";
        assert!(explain(text).contains("WebKitGTK"));
        let missing = block_on(open_with(Path::new("/no/such/program"), page("missing")));
        assert!(missing.unwrap_err().contains("not installed"));
    }
}
