// SPDX-License-Identifier: MIT
//! Reads what a plugin library says about itself. That runs code of it, so the daemon lets a
//! process of its own do it: a library that crashes or cannot be loaded here (another C
//! library, a missing one) is found out before it takes the place of one that works.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use ogm_plugin_api::PluginManifest;
use ogm_plugins::Library;

/// The argument that makes `ogmd` and `ogm` do this and nothing else.
const ARGUMENT: &str = "--describe-plugin";
const TIME: Duration = Duration::from_secs(20);
const MAX_ANSWER: u64 = 1024 * 1024;

/// First of all in `main`: `Some` if this process was started to describe a library.
pub fn describe_for_parent() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != ARGUMENT {
        return None;
    }
    let file = PathBuf::from(args.next()?);
    Some(match Library::open(&file) {
        Ok(library) => match serde_json::to_string(library.manifest()) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(_) => ExitCode::FAILURE,
        },
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    })
}

/// In this process.
pub fn here(library: &Path) -> Result<PluginManifest, String> {
    Library::open(library).map(|l| l.manifest().clone())
}

/// `program`: this one, whose `main` calls [`describe_for_parent`].
pub fn in_child(program: &Path, library: &Path) -> Result<PluginManifest, String> {
    let failed = |e: std::io::Error| format!("the plugin cannot be tried out: {e}");
    let mut child = Command::new(program)
        .arg(ARGUMENT)
        .arg(library)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    let read = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(MAX_ANSWER).read_to_end(&mut text);
            }
            String::from_utf8_lossy(&text).into_owned()
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as _));
    let err = read(child.stderr.take().map(|p| Box::new(p) as _));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        if start.elapsed() > TIME {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the plugin does not say what it is".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if !status.success() {
        let err = err.join().unwrap_or_default();
        let last = err.lines().rfind(|l| !l.trim().is_empty());
        let why = last.map_or_else(|| status.to_string(), |l| crate::clean(l, 300));
        return Err(format!("the plugin cannot be loaded here: {why}"));
    }
    // Not waited for if something the library started keeps the pipe open.
    while !out.is_finished() && start.elapsed() < TIME {
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = if out.is_finished() {
        out.join().unwrap_or_default()
    } else {
        String::new()
    };
    let last = out.lines().last().unwrap_or_default();
    serde_json::from_str(last).map_err(|_| "the plugin does not say what it is".into())
}
