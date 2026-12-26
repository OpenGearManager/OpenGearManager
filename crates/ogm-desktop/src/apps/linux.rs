// SPDX-License-Identifier: MIT
//! Programs on Linux: desktop entries, KWin's windows (or processes), `systemd-run`.

use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ogm_protocol::desktop::{AppInfo, AppRef, AppState};

use super::command_program;
use super::entries::{self, Entry, is_launcher};
use super::kwin::{KWin, Window};

/// How long the installed programs are remembered.
const RESCAN: Duration = Duration::from_secs(20);
/// After KWin was not found or failed: when to look again.
const RETRY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Apps {
    entries: Mutex<Option<(Instant, Arc<Vec<Entry>>)>>,
    kwin: tokio::sync::Mutex<Compositor>,
}

#[derive(Default)]
struct Compositor {
    kwin: Option<Arc<KWin>>,
    retry: Option<Instant>,
}

/// A program to look for.
struct Target {
    entry: Option<Entry>,
    /// The file name of its process, if that identifies it.
    process: Option<String>,
    window: String,
}

impl Target {
    fn owns(&self, w: &Window) -> bool {
        let names = [w.app.as_str(), w.class.as_str(), w.name.as_str()];
        let is = |s: &str| names.iter().any(|n| n.eq_ignore_ascii_case(s));
        if !self.window.is_empty() {
            return is(&self.window);
        }
        match &self.entry {
            Some(e) => e.owns(&names),
            None => self.process.as_deref().is_some_and(is),
        }
    }
}

impl Apps {
    async fn entries(&self) -> Arc<Vec<Entry>> {
        let known = |s: &Self| {
            let e = s.entries.lock().unwrap_or_else(|e| e.into_inner());
            e.as_ref()
                .filter(|(at, _)| at.elapsed() < RESCAN)
                .map(|(_, l)| l.clone())
        };
        if let Some(list) = known(self) {
            return list;
        }
        let list = tokio::task::spawn_blocking(entries::scan).await;
        let list = Arc::new(list.unwrap_or_default());
        *self.entries.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((Instant::now(), list.clone()));
        list
    }

    /// The running KWin. `None`: another compositor.
    async fn kwin(&self) -> Option<Arc<KWin>> {
        let mut c = self.kwin.lock().await;
        if let Some(k) = &c.kwin {
            if k.alive().await {
                return Some(k.clone());
            }
            // KWin restarted: the script is gone.
            *c = Compositor::default();
        }
        if c.retry.is_some_and(|at| Instant::now() < at) {
            return None;
        }
        match KWin::start().await {
            Ok(Some(k)) => c.kwin = Some(Arc::new(k)),
            Ok(None) => c.retry = Some(Instant::now() + RETRY),
            Err(e) => {
                eprintln!("ogm: cannot follow windows: {e}");
                c.retry = Some(Instant::now() + RETRY);
            }
        }
        c.kwin.clone()
    }

    fn target(entries: &[Entry], app: &AppRef) -> Target {
        let entry = entries.iter().find(|e| e.id == app.id).cloned();
        let process = if app.id.is_empty() {
            Some(command_program(&app.command)).filter(|p| !is_launcher(p))
        } else {
            entry.as_ref().and_then(Entry::program)
        };
        Target {
            entry,
            process,
            window: app.window.trim().to_owned(),
        }
    }

    pub async fn list(&self) -> Result<Vec<AppInfo>, String> {
        let entries = self.entries().await;
        Ok(entries
            .iter()
            .filter(|e| e.listed)
            .map(|e| AppInfo {
                id: e.id.clone(),
                name: e.name.clone(),
            })
            .collect())
    }

    pub async fn icon(&self, id: &str) -> Result<String, String> {
        let entries = self.entries().await;
        let name = entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.icon.clone())
            .unwrap_or_default();
        let icon = tokio::task::spawn_blocking(move || entries::icon(&name)).await;
        Ok(icon.ok().flatten().unwrap_or_default())
    }

    pub async fn states(&self, apps: &[AppRef]) -> Result<Vec<AppState>, String> {
        let entries = self.entries().await;
        let targets: Vec<Target> = apps.iter().map(|a| Self::target(&entries, a)).collect();
        if let Some(kwin) = self.kwin().await {
            let windows = kwin.windows();
            return Ok(targets
                .iter()
                .map(|t| {
                    let mut mine = windows.iter().filter(|w| t.owns(w)).peekable();
                    AppState {
                        running: mine.peek().is_some(),
                        focused: mine.any(|w| w.active),
                    }
                })
                .collect());
        }
        let names: Vec<Option<String>> = targets.into_iter().map(|t| t.process).collect();
        let running = tokio::task::spawn_blocking(move || {
            let processes = processes();
            names
                .iter()
                .map(|n| {
                    n.as_ref()
                        .is_some_and(|n| processes.iter().any(|(_, p)| p.contains(n)))
                })
                .collect::<Vec<bool>>()
        })
        .await
        .map_err(|e| e.to_string())?;
        Ok(running
            .into_iter()
            .map(|running| AppState {
                running,
                focused: false,
            })
            .collect())
    }

    pub async fn open(&self, app: &AppRef) -> Result<(), String> {
        let entries = self.entries().await;
        let target = Self::target(&entries, app);
        if let Some(kwin) = self.kwin().await {
            let ids = window_ids(&kwin, &target);
            if !ids.is_empty() {
                return kwin.activate(&ids).await;
            }
        }
        let (argv, dir) = match (&target.entry, app.id.is_empty()) {
            (Some(e), _) => (e.argv.clone(), e.dir.clone()),
            (None, true) => (
                vec!["sh".into(), "-c".into(), app.command.clone()],
                String::new(),
            ),
            (None, false) => return Err(format!("`{}` is not installed", app.id)),
        };
        tokio::task::spawn_blocking(move || launch(&argv, &dir))
            .await
            .map_err(|e| e.to_string())?
    }

    pub async fn close(&self, app: &AppRef) -> Result<(), String> {
        let entries = self.entries().await;
        let target = Self::target(&entries, app);
        if let Some(kwin) = self.kwin().await {
            let ids = window_ids(&kwin, &target);
            if ids.is_empty() {
                return Err("the program has no window".into());
            }
            return kwin.close(&ids).await;
        }
        let name = target.process.ok_or("cannot tell which process it is")?;
        tokio::task::spawn_blocking(move || terminate(&name))
            .await
            .map_err(|e| e.to_string())?
    }
}

fn window_ids(kwin: &KWin, target: &Target) -> Vec<String> {
    let windows = kwin.windows();
    windows
        .into_iter()
        .filter(|w| target.owns(w))
        .map(|w| w.id)
        .collect()
}

/// This user's processes: id, and the file names of the executable and of `argv[0]`.
fn processes() -> Vec<(u32, [String; 2])> {
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return Vec::new();
    };
    let file_name = |p: &str| p.rsplit('/').next().unwrap_or_default().to_owned();
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|d| {
            let pid = d.file_name().to_str()?.parse().ok()?;
            if d.metadata().ok()?.uid() != me {
                return None;
            }
            let exe = std::fs::read_link(d.path().join("exe")).unwrap_or_default();
            let cmdline = std::fs::read(d.path().join("cmdline")).unwrap_or_default();
            let arg0 = cmdline.split(|b| *b == 0).next().unwrap_or_default();
            Some((
                pid,
                [
                    file_name(&exe.to_string_lossy()),
                    file_name(&String::from_utf8_lossy(arg0)),
                ],
            ))
        })
        .collect()
}

fn terminate(program: &str) -> Result<(), String> {
    let pids: Vec<String> = processes()
        .into_iter()
        .filter(|(_, names)| names.iter().any(|n| n == program))
        .map(|(pid, _)| pid.to_string())
        .collect();
    if pids.is_empty() {
        return Err("the program is not running".into());
    }
    let status = Command::new("kill")
        .args(&pids)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run kill: {e}"))?;
    // Some may have ended with the first of them.
    let _ = status;
    Ok(())
}

/// Start a program as its own systemd user service: it gets the session's environment (the
/// daemon may have started before the desktop, without `WAYLAND_DISPLAY`) and lives on when
/// the daemon stops. Without a systemd user manager, as a plain child.
fn launch(argv: &[String], dir: &str) -> Result<(), String> {
    let mut cmd = Command::new("systemd-run");
    cmd.args(["--user", "--quiet", "--collect", "--slice=app.slice"])
        // Report a program that cannot be started, and live as long as any process of it.
        .args(["--property=Type=exec", "--property=ExitType=cgroup"]);
    if !dir.is_empty() {
        cmd.arg(format!("--working-directory={dir}"));
    }
    let started = cmd
        .arg("--")
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if started.is_ok_and(|s| s.success()) {
        return Ok(());
    }
    let (program, args) = argv.split_first().ok_or("no command")?;
    let mut cmd = Command::new(program);
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start `{program}`: {e}"))?;
    // Reap it when it ends.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
