// SPDX-License-Identifier: MIT
//! Programs: which are installed, which run, bringing one to the front, closing it.
//!
//! - Linux: installed programs are desktop entries. Windows are listed, activated and
//!   closed through KWin's scripting interface (KDE Plasma, Wayland and X11). Other
//!   compositors offer no common way: there a program runs when its process does, opening
//!   it starts it again (most programs then show the window they have) and closing it
//!   sends SIGTERM.
//! - Windows: Start menu shortcuts and `EnumWindows`.
//! - Elsewhere: unsupported.

#[cfg(target_os = "linux")]
mod entries;
#[cfg(target_os = "linux")]
mod kwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, test))]
mod lnk;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::Apps;
#[cfg(windows)]
pub use windows::Apps;

/// No program handling on this OS.
#[cfg(not(any(target_os = "linux", windows)))]
#[derive(Default)]
pub struct Apps;

#[cfg(not(any(target_os = "linux", windows)))]
mod unsupported {
    use ogm_protocol::desktop::{AppInfo, AppRef, AppState};

    fn no<T>() -> Result<T, String> {
        Err("programs are not supported on this OS".into())
    }

    impl super::Apps {
        pub async fn list(&self) -> Result<Vec<AppInfo>, String> {
            no()
        }
        pub async fn icon(&self, _: &str) -> Result<String, String> {
            no()
        }
        pub async fn states(&self, _: &[AppRef]) -> Result<Vec<AppState>, String> {
            no()
        }
        pub async fn open(&self, _: &AppRef) -> Result<(), String> {
            no()
        }
        pub async fn close(&self, _: &AppRef) -> Result<(), String> {
            no()
        }
    }
}

/// The program of a command line: its first word (quotes respected), without the folder.
#[cfg(any(target_os = "linux", windows))]
fn command_program(command: &str) -> String {
    let c = command.trim_start();
    let word = match c.chars().next() {
        Some(q @ ('"' | '\'')) => c[1..].split(q).next(),
        _ => c.split_whitespace().next(),
    };
    word.unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_owned()
}
