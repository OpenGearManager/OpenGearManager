// SPDX-License-Identifier: MIT
//! `ogm-ui`: the native app, or (built for wasm32) the browser entry point.
//!
//! ```sh
//! ogm-ui [--hidden] [--mock] [<route>]
//! # --hidden: only the tray icon at first. Route as in the browser's address: '#page=mixer'
//! ```

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(target_family = "wasm"))]
fn main() -> std::process::ExitCode {
    use ogm_ui::desktop::{Options, run};

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    match Options::parse(std::env::args().skip(1)) {
        Ok(options) => run(options),
        Err(e) => {
            eprintln!("{e}; {}", Options::USAGE);
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(target_family = "wasm")]
fn main() {
    ogm_ui::web::start();
}
