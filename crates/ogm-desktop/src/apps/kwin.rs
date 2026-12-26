// SPDX-License-Identifier: MIT
//! Windows of KDE Plasma, on Wayland and X11, through KWin's scripting interface
//! (`org.kde.KWin /Scripting`): one script stays loaded and reports the windows to this
//! process whenever they change; activating and closing run a short script each.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::Notify;
use zbus::names::{OwnedUniqueName, WellKnownName};

const KWIN: &str = "org.kde.KWin";
const PATH: &str = "/io/github/opengearmanager/OpenGearManager";
/// Longest wait for KWin.
const TIMEOUT: Duration = Duration::from_secs(3);

/// A window, as the script reports it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Window {
    pub id: String,
    /// Application id (desktop entry name), window class and instance; may be empty.
    pub app: String,
    pub class: String,
    pub name: String,
    pub active: bool,
}

#[derive(Default)]
struct Windows {
    /// `None` until the script's first report.
    list: Mutex<Option<Vec<Window>>>,
    reported: Notify,
}

/// What the script calls.
struct Reports {
    windows: Arc<Windows>,
    kwin: OwnedUniqueName,
}

#[zbus::interface(name = "io.github.opengearmanager.OpenGearManager.Windows")]
impl Reports {
    fn update(&self, windows: String, #[zbus(header)] header: zbus::message::Header<'_>) {
        if header.sender().is_none_or(|s| *s != self.kwin) {
            return;
        }
        match serde_json::from_str(&windows) {
            Ok(list) => {
                *self.windows.list.lock().unwrap_or_else(|e| e.into_inner()) = Some(list);
                // Kept for `start` if it does not wait yet.
                self.windows.reported.notify_one();
            }
            Err(e) => eprintln!("ogm: malformed window list from KWin: {e}"),
        }
    }
}

/// The connection to one running KWin.
pub struct KWin {
    bus: zbus::Connection,
    /// The bus name of the KWin the script is loaded in.
    owner: OwnedUniqueName,
    windows: Arc<Windows>,
    /// The script that stays loaded: its file and its name in KWin.
    script: PathBuf,
    script_name: String,
}

async fn owner(bus: &zbus::Connection) -> Result<Option<OwnedUniqueName>, String> {
    let dbus = zbus::fdo::DBusProxy::new(bus).await.map_err(text)?;
    let name = WellKnownName::from_static_str(KWIN).map_err(text)?;
    match dbus.get_name_owner(name.into()).await {
        Ok(o) => Ok(Some(o)),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(e) => Err(text(e)),
    }
}

fn text(e: impl std::fmt::Display) -> String {
    format!("KWin: {e}")
}

async fn timed<T>(f: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(TIMEOUT, f)
        .await
        .unwrap_or_else(|_| Err("KWin does not answer".into()))
}

impl KWin {
    /// Connect and load the script. `None`: KWin does not run.
    pub async fn start() -> Result<Option<KWin>, String> {
        timed(async {
            let Ok(bus) = zbus::Connection::session().await else {
                return Ok(None);
            };
            let Some(owner) = owner(&bus).await? else {
                return Ok(None);
            };
            let dir = script_dir()?;
            unload_stale(&bus, &dir).await;
            let windows = Arc::new(Windows::default());
            let reports = Reports {
                windows: windows.clone(),
                kwin: owner.clone(),
            };
            bus.object_server().at(PATH, reports).await.map_err(text)?;
            let me = bus.unique_name().ok_or("no bus name")?.to_string();
            let script_name = unique("ogm-windows");
            let script = dir.join(format!("{script_name}.js"));
            let kwin = KWin {
                bus,
                owner,
                windows,
                script,
                script_name,
            };
            kwin.run(&kwin.script, &kwin.script_name, &report_script(&me))
                .await?;
            kwin.windows.reported.notified().await;
            Ok(Some(kwin))
        })
        .await
    }

    /// Whether the KWin the script was loaded in still runs.
    pub async fn alive(&self) -> bool {
        matches!(timed(owner(&self.bus)).await, Ok(Some(o)) if o == self.owner)
    }

    pub fn windows(&self) -> Vec<Window> {
        let list = self.windows.list.lock();
        list.unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_default()
    }

    /// Bring the topmost of the windows `ids` to the front; if one of them is active
    /// already, the one furthest back.
    pub async fn activate(&self, ids: &[String]) -> Result<(), String> {
        self.run_once(&with_windows(
            ids,
            "const active = mine.some((w) => w.active);
             const w = active ? mine[0] : mine[mine.length - 1];
             if (w) {
               w.minimized = false;
               if (plasma6) workspace.activeWindow = w; else workspace.activeClient = w;
               if (workspace.raiseWindow) workspace.raiseWindow(w);
             }",
        ))
        .await
    }

    pub async fn close(&self, ids: &[String]) -> Result<(), String> {
        self.run_once(&with_windows(ids, "for (const w of mine) w.closeWindow();"))
            .await
    }

    async fn run_once(&self, code: &str) -> Result<(), String> {
        let name = unique("ogm-once");
        let file = script_dir()?.join(format!("{name}.js"));
        let ran = timed(self.run(&file, &name, code)).await;
        unload(&self.bus, &name).await;
        let _ = std::fs::remove_file(&file);
        ran
    }

    /// Load `code` as the script `name` and run it (returns when it ran).
    async fn run(&self, file: &Path, name: &str, code: &str) -> Result<(), String> {
        std::fs::write(file, code).map_err(|e| format!("{}: {e}", file.display()))?;
        let path = file.to_str().ok_or("the script path is not UTF-8")?;
        let id: i32 = self
            .bus
            .call_method(
                Some(KWIN),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                "loadScript",
                &(path, name),
            )
            .await
            .map_err(text)?
            .body()
            .deserialize()
            .map_err(text)?;
        if id < 0 {
            return Err("KWin did not load the script".into());
        }
        // Plasma 6, then Plasma 5.
        let interface = Some("org.kde.kwin.Script");
        for object in [format!("/Scripting/Script{id}"), format!("/{id}")] {
            let ran = self
                .bus
                .call_method(Some(KWIN), object.as_str(), interface, "run", &())
                .await;
            match ran {
                Ok(_) => return Ok(()),
                Err(e) if object.starts_with("/Scripting") => {
                    let _ = e;
                }
                Err(e) => return Err(text(e)),
            }
        }
        Ok(())
    }
}

impl Drop for KWin {
    fn drop(&mut self) {
        // The file goes only after the script: if this process ends first, the next one
        // finds the file and unloads the script (`unload_stale`).
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (bus, name) = (self.bus.clone(), self.script_name.clone());
            let file = self.script.clone();
            rt.spawn(async move {
                unload(&bus, &name).await;
                let _ = std::fs::remove_file(file);
            });
        }
    }
}

async fn unload(bus: &zbus::Connection, name: &str) {
    let _ = timed(async {
        bus.call_method(
            Some(KWIN),
            "/Scripting",
            Some("org.kde.kwin.Scripting"),
            "unloadScript",
            &(name,),
        )
        .await
        .map_err(text)
    })
    .await;
}

/// `<name>-<pid>-<n>`.
fn unique(name: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("{name}-{}-{n}", std::process::id())
}

/// The user's private folder for script files.
fn script_dir() -> Result<PathBuf, String> {
    let run = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let dir = PathBuf::from(run).join("ogm-kwin");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// Unload the scripts of processes that ended without doing it (their files are left).
async fn unload_stale(bus: &zbus::Connection, dir: &Path) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = f.file_name();
        let Some(name) = file.to_str().and_then(|n| n.strip_suffix(".js")) else {
            continue;
        };
        let pid = name.rsplit('-').nth(1).unwrap_or_default();
        if !Path::new("/proc").join(pid).exists() {
            unload(bus, name).await;
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Reports the windows of the task bar to `bus_name` at once and on every change.
fn report_script(bus_name: &str) -> String {
    r#"
const plasma6 = !!workspace.windowList;
const windows = () => (plasma6 ? workspace.windowList() : workspace.clientList());
function report(gone) {
  const list = windows()
    .filter((w) => w && w !== gone && !w.specialWindow && !w.skipTaskbar)
    .map((w) => ({
      id: String(w.internalId),
      app: String(w.desktopFileName || ""),
      class: String(w.resourceClass || ""),
      name: String(w.resourceName || ""),
      active: !!w.active,
    }));
  callDBus("BUS_NAME", "OBJECT", "io.github.opengearmanager.OpenGearManager.Windows",
    "Update", JSON.stringify(list));
}
function follow(w) {
  for (const s of ["desktopFileNameChanged", "windowClassChanged", "skipTaskbarChanged"])
    if (w[s]) w[s].connect(() => report());
}
windows().forEach(follow);
(plasma6 ? workspace.windowAdded : workspace.clientAdded).connect((w) => { follow(w); report(); });
(plasma6 ? workspace.windowRemoved : workspace.clientRemoved).connect((w) => report(w));
(plasma6 ? workspace.windowActivated : workspace.clientActivated).connect(() => report());
report();
"#
    .replace("BUS_NAME", bus_name)
    .replace("OBJECT", PATH)
}

/// `body` with `mine`: the windows `ids`, from the back to the front.
fn with_windows(ids: &[String], body: &str) -> String {
    let ids = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
    format!(
        "const plasma6 = !!workspace.windowList;
         const ids = {ids};
         const all = workspace.stackingOrder
           || (plasma6 ? workspace.windowList() : workspace.clientList());
         const mine = Array.from(all).filter((w) => ids.includes(String(w.internalId)));
         {body}"
    )
}
