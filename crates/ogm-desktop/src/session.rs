// SPDX-License-Identifier: MIT
//! Lock, sleep and log out, in the user's session. A screenshot is the desktop's own
//! screenshot key ([`screenshot_keys`]).

pub const COMMANDS: [&str; 4] = ["lock", "sleep", "log_out", "screenshot"];

pub fn screenshot_keys() -> &'static str {
    if cfg!(windows) {
        "super+shift+s"
    } else {
        "printscreen"
    }
}

/// Logging out asks the user first where the desktop can (KDE, GNOME).
#[cfg(target_os = "linux")]
pub async fn perform(command: &str) -> Result<(), String> {
    let bus = zbus::Connection::session()
        .await
        .map_err(|e| format!("no session bus: {e}"))?;
    match command {
        "lock" => {
            let names = [
                (
                    "org.freedesktop.ScreenSaver",
                    "/org/freedesktop/ScreenSaver",
                ),
                ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
            ];
            for (name, path) in names {
                if bus
                    .call_method(Some(name), path, Some(name), "Lock", &())
                    .await
                    .is_ok()
                {
                    return Ok(());
                }
            }
            run("loginctl", "lock-sessions").await
        }
        "sleep" => run("systemctl", "suspend").await,
        "log_out" => {
            let kde = "org.kde.LogoutPrompt";
            if bus
                .call_method(Some(kde), "/LogoutPrompt", Some(kde), "promptLogout", &())
                .await
                .is_ok()
            {
                return Ok(());
            }
            let gnome = "org.gnome.SessionManager";
            // 0: ask.
            bus.call_method(
                Some(gnome),
                "/org/gnome/SessionManager",
                Some(gnome),
                "Logout",
                &(0u32,),
            )
            .await
            .map(|_| ())
            .map_err(|_| "logging out is supported on KDE and GNOME only".into())
        }
        other => Err(format!("unknown session command `{other}`")),
    }
}

#[cfg(target_os = "linux")]
async fn run(program: &'static str, arg: &'static str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let out = tokio::task::spawn_blocking(move || {
        Command::new(program).arg(arg).stdin(Stdio::null()).output()
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("cannot run {program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} {arg}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[cfg(windows)]
pub async fn perform(command: &str) -> Result<(), String> {
    crate::windows::session(command)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub async fn perform(_: &str) -> Result<(), String> {
    Err("not supported on this OS".into())
}
