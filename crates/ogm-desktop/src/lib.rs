// SPDX-License-Identifier: MIT
//! Desktop actions: press key combinations, type text, media keys, run commands, open URLs,
//! show and close programs (module `apps`).
//!
//! - Linux: a virtual keyboard through `/dev/uinput` (works on X11 and Wayland; needs the
//!   `uinput` udev rule from `ogm udev-rules`). Text is typed with a US layout.
//! - Windows: `SendInput` (text as Unicode, so any layout works) and `ShellExecuteW`.
//!   Must run in the user's session: the Windows service forwards actions to `ogm agent`.
//! - Elsewhere: unsupported.

use async_trait::async_trait;
use serde_json::{Value, json};

mod apps;
mod keys;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod media;
mod session;
#[cfg(windows)]
mod windows;

pub use keys::{KEYS, Key, key, parse_combo, us_char};
/// The action types and the trait live in `ogm-protocol`, so plugins get them without this
/// crate.
pub use ogm_protocol::desktop::{
    AppInfo, AppRef, AppState, Desktop, DesktopAction, DesktopQuery, NowPlaying, PlayerCommand,
    ProcessSpec,
};

/// Check an action without performing it.
pub fn validate(action: &DesktopAction) -> Result<(), String> {
    match action {
        DesktopAction::Keys(s) => {
            for combo in s.split_whitespace() {
                parse_combo(combo)?;
            }
            if s.trim().is_empty() {
                return Err("no keys given".into());
            }
            Ok(())
        }
        DesktopAction::Media(m) => key(&media_key_name(m)?).map(|_| ()),
        DesktopAction::Url(u) => {
            let scheme = u.split_once(':').map(|(s, _)| s).unwrap_or_default();
            if scheme.is_empty()
                || !scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            {
                return Err(format!("`{u}` is not a URL"));
            }
            Ok(())
        }
        DesktopAction::Text(_) | DesktopAction::Command(_) | DesktopAction::Kill(_) => Ok(()),
        DesktopAction::Spawn(s) => {
            if s.id.is_empty() || s.program.is_empty() {
                return Err("process id and program are required".into());
            }
            Ok(())
        }
        DesktopAction::OpenApp(a) | DesktopAction::CloseApp(a) => {
            if a.is_empty() {
                return Err("no program chosen".into());
            }
            Ok(())
        }
        DesktopAction::Player(p) => match p.command.as_str() {
            "play_pause" | "next" | "previous" | "stop" => Ok(()),
            other => Err(format!("unknown player command `{other}`")),
        },
        DesktopAction::Session(s) => {
            if session::COMMANDS.contains(&s.as_str()) {
                Ok(())
            } else {
                Err(format!("unknown session command `{s}`"))
            }
        }
    }
}

/// Map a media action name to its key name.
pub fn media_key_name(name: &str) -> Result<String, String> {
    let k = match name {
        "play_pause" | "play" | "pause" => "media_play_pause",
        "next" => "media_next",
        "previous" | "prev" => "media_previous",
        "stop" => "media_stop",
        "volume_up" => "volume_up",
        "volume_down" => "volume_down",
        "mute" => "volume_mute",
        other => return Err(format!("unknown media key `{other}`")),
    };
    Ok(k.into())
}

/// Performs actions in this process's session.
#[derive(Default)]
pub struct LocalDesktop {
    #[cfg(target_os = "linux")]
    keyboard: std::sync::Mutex<Option<linux::Keyboard>>,
    apps: apps::Apps,
    #[cfg(target_os = "linux")]
    players: media::Players,
    processes: std::sync::Mutex<std::collections::HashMap<String, std::process::Child>>,
}

impl Drop for LocalDesktop {
    fn drop(&mut self) {
        let mut procs = self.processes.lock().unwrap_or_else(|e| e.into_inner());
        for (_, mut c) in procs.drain() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl LocalDesktop {
    pub fn new() -> Self {
        Self::default()
    }

    fn perform_blocking(&self, action: &DesktopAction) -> Result<(), String> {
        validate(action)?;
        match action {
            DesktopAction::Command(c) => spawn_shell(c),
            DesktopAction::Url(u) => open_url(u),
            DesktopAction::Spawn(spec) => self.spawn(spec),
            DesktopAction::Kill(id) => {
                self.kill(id);
                Ok(())
            }
            _ => self.input(action),
        }
    }

    fn kill(&self, id: &str) {
        let child = self
            .processes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if let Some(mut c) = child {
            let _ = c.kill();
            // Reap without blocking the caller.
            std::thread::spawn(move || {
                let _ = c.wait();
            });
        }
    }

    fn spawn(&self, spec: &ProcessSpec) -> Result<(), String> {
        use std::process::{Command, Stdio};
        self.kill(&spec.id);
        let out = match &spec.log {
            Some(path) => {
                if let Some(dir) = std::path::Path::new(path).parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|e| format!("cannot open log {path}: {e}"))?;
                Some(f)
            }
            None => None,
        };
        let mut candidates = vec![spec.program.clone()];
        candidates.extend(spec.fallbacks.iter().map(|p| expand_home(p)));
        let mut last_err = String::new();
        for program in candidates {
            let mut cmd = Command::new(&program);
            cmd.args(&spec.args)
                .current_dir(&spec.cwd)
                .stdin(Stdio::null());
            match &out {
                Some(f) => {
                    let (a, b) = (f.try_clone(), f.try_clone());
                    cmd.stdout(a.map(Stdio::from).unwrap_or_else(|_| Stdio::null()));
                    cmd.stderr(b.map(Stdio::from).unwrap_or_else(|_| Stdio::null()));
                }
                None => {
                    cmd.stdout(Stdio::null()).stderr(Stdio::null());
                }
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            match cmd.spawn() {
                Ok(child) => {
                    self.processes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(spec.id.clone(), child);
                    return Ok(());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    last_err = format!("`{program}` not found");
                }
                Err(e) => return Err(format!("cannot start `{program}`: {e}")),
            }
        }
        Err(last_err)
    }

    #[cfg(target_os = "linux")]
    fn input(&self, action: &DesktopAction) -> Result<(), String> {
        let mut guard = self.keyboard.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(linux::Keyboard::new()?);
        }
        let kb = guard.as_mut().expect("created above");
        let res = linux::perform(kb, action);
        if res.is_err() {
            // Recreate the device next time (e.g. after /dev/uinput permissions changed).
            *guard = None;
        }
        res
    }

    #[cfg(windows)]
    fn input(&self, action: &DesktopAction) -> Result<(), String> {
        windows::perform(action)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn input(&self, _action: &DesktopAction) -> Result<(), String> {
        Err("key injection is not supported on this OS".into())
    }
}

#[async_trait]
impl Desktop for LocalDesktop {
    async fn perform(&self, action: DesktopAction) -> Result<(), String> {
        validate(&action)?;
        match &action {
            DesktopAction::OpenApp(a) => self.apps.open(a).await,
            DesktopAction::CloseApp(a) => self.apps.close(a).await,
            #[cfg(target_os = "linux")]
            DesktopAction::Player(p) => self.players.control(&p.player, &p.command).await,
            // The media keys: the system picks the player.
            #[cfg(not(target_os = "linux"))]
            DesktopAction::Player(p) => {
                let key = DesktopAction::Media(p.command.clone());
                tokio::task::block_in_place(|| self.perform_blocking(&key))
            }
            DesktopAction::Session(s) if s == "screenshot" => {
                let keys = DesktopAction::Keys(session::screenshot_keys().into());
                tokio::task::block_in_place(|| self.perform_blocking(&keys))
            }
            DesktopAction::Session(s) => session::perform(s).await,
            // Key injection and process spawning block briefly.
            _ => tokio::task::block_in_place(|| self.perform_blocking(&action)),
        }
    }

    async fn query(&self, query: DesktopQuery) -> Result<Value, String> {
        match query {
            DesktopQuery::Apps => Ok(json!(self.apps.list().await?)),
            DesktopQuery::AppStates(apps) => Ok(json!(self.apps.states(&apps).await?)),
            DesktopQuery::AppIcon(id) => Ok(json!(self.apps.icon(&id).await?)),
            #[cfg(target_os = "linux")]
            DesktopQuery::NowPlaying(p) => Ok(json!(self.players.now_playing(&p).await?)),
            #[cfg(target_os = "linux")]
            DesktopQuery::PlayerArt(p) => Ok(json!(self.players.art(&p).await?)),
            #[cfg(not(target_os = "linux"))]
            DesktopQuery::NowPlaying(_) | DesktopQuery::PlayerArt(_) => {
                Err("what plays is not known on this OS".into())
            }
        }
    }
}

/// `~/x` → `<home>/x`.
fn expand_home(p: &str) -> String {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    match (p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")), home) {
        (Some(rest), Some(h)) => std::path::Path::new(&h).join(rest).display().to_string(),
        _ => p.to_owned(),
    }
}

fn spawn_shell(command: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = Command::new("cmd");
        c.arg("/C")
            .raw_arg(command)
            .creation_flags(CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start `{command}`: {e}"))?;
    // Reap the child in the background so it does not linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn open_url(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::open_url(url)
    }
    #[cfg(target_os = "macos")]
    {
        spawn_args("open", url)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        spawn_args("xdg-open", url)
    }
}

#[cfg(not(windows))]
fn spawn_args(program: &str, arg: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format() {
        let a: DesktopAction =
            serde_json::from_value(json!({"type": "keys", "value": "ctrl+c"})).unwrap();
        assert_eq!(a, DesktopAction::Keys("ctrl+c".into()));
        assert_eq!(
            serde_json::to_value(DesktopAction::Media("next".into())).unwrap(),
            json!({"type": "media", "value": "next"})
        );
    }

    #[test]
    fn validation() {
        assert!(validate(&DesktopAction::Keys("ctrl+shift+t alt+tab".into())).is_ok());
        assert!(validate(&DesktopAction::Keys("ctrl+nope".into())).is_err());
        assert!(validate(&DesktopAction::Media("next".into())).is_ok());
        assert!(validate(&DesktopAction::Media("louder".into())).is_err());
        assert!(validate(&DesktopAction::Url("https://example.org".into())).is_ok());
        assert!(validate(&DesktopAction::Url("not a url".into())).is_err());
        assert!(validate(&DesktopAction::Session("lock".into())).is_ok());
        assert!(validate(&DesktopAction::Session("explode".into())).is_err());
        assert!(validate(&DesktopAction::Keys(session::screenshot_keys().into())).is_ok());
    }
}
