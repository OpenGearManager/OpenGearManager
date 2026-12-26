// SPDX-License-Identifier: MIT
//! Programs on Windows: Start menu shortcuts and top-level windows, recognised by the
//! executable of their process. Must run in the user's session.
#![allow(unsafe_code)] // Win32 window APIs

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};

use ogm_protocol::desktop::{AppInfo, AppRef, AppState};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetForegroundWindow, GetWindow, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SW_RESTORE,
    SetForegroundWindow, ShowWindow, WM_CLOSE,
};
use windows_sys::core::BOOL;

use super::{command_program, lnk};

#[derive(Default)]
pub struct Apps;

/// A top-level window of the task bar. The handle as a number, so it can cross threads.
struct Window {
    handle: isize,
    /// Full path of its process's executable.
    exe: String,
}

/// What a program's windows are recognised by.
enum Target {
    Path(String),
    FileName(String),
    Unknown,
}

impl Target {
    fn of(app: &AppRef) -> Target {
        let file_name = |n: &str| {
            let n = n.trim().to_lowercase();
            Target::FileName(if n.ends_with(".exe") {
                n
            } else {
                format!("{n}.exe")
            })
        };
        if !app.window.trim().is_empty() {
            return file_name(&app.window);
        }
        if app.id.is_empty() {
            return file_name(&command_program(&app.command));
        }
        match std::fs::read(&app.id).ok().and_then(|f| lnk::target(&f)) {
            Some(path) => Target::Path(path),
            None => Target::Unknown,
        }
    }

    fn owns(&self, w: &Window) -> bool {
        match self {
            Target::Path(p) => w.exe.eq_ignore_ascii_case(p),
            Target::FileName(n) => w
                .exe
                .rsplit('\\')
                .next()
                .is_some_and(|f| f.eq_ignore_ascii_case(n)),
            Target::Unknown => false,
        }
    }
}

impl Apps {
    pub async fn list(&self) -> Result<Vec<AppInfo>, String> {
        blocking(|| {
            let mut out = Vec::new();
            for var in ["ProgramData", "APPDATA"] {
                if let Some(dir) = std::env::var_os(var) {
                    let menu = PathBuf::from(dir).join("Microsoft\\Windows\\Start Menu\\Programs");
                    shortcuts(&menu, 0, &mut out);
                }
            }
            out.sort_by_cached_key(|a: &AppInfo| (a.name.to_lowercase(), a.id.clone()));
            Ok(out)
        })
        .await
    }

    /// Not supported yet: the label is shown.
    pub async fn icon(&self, _: &str) -> Result<String, String> {
        Ok(String::new())
    }

    pub async fn states(&self, apps: &[AppRef]) -> Result<Vec<AppState>, String> {
        let apps = apps.to_vec();
        blocking(move || {
            let windows = windows();
            // SAFETY: no arguments; the handle is only compared.
            let front = unsafe { GetForegroundWindow() } as isize;
            Ok(apps
                .iter()
                .map(|a| {
                    let target = Target::of(a);
                    let mut mine = windows.iter().filter(|w| target.owns(w)).peekable();
                    AppState {
                        running: mine.peek().is_some(),
                        focused: mine.any(|w| w.handle == front),
                    }
                })
                .collect())
        })
        .await
    }

    pub async fn open(&self, app: &AppRef) -> Result<(), String> {
        let app = app.clone();
        blocking(move || {
            let mine = windows_of(&app);
            // `EnumWindows` lists from the front to the back.
            // SAFETY: no arguments; the handle is only compared.
            let front = unsafe { GetForegroundWindow() } as isize;
            let next = if mine.contains(&front) {
                mine.last()
            } else {
                mine.first()
            };
            match next {
                Some(w) => to_front(*w),
                None if app.id.is_empty() => crate::spawn_shell(&app.command),
                None => crate::windows::open_url(&app.id),
            }
        })
        .await
    }

    pub async fn close(&self, app: &AppRef) -> Result<(), String> {
        let app = app.clone();
        blocking(move || {
            let mine = windows_of(&app);
            if mine.is_empty() {
                return Err("the program has no window".into());
            }
            for w in mine {
                // SAFETY: posting to a window that is gone fails without harm.
                unsafe { PostMessageW(w as HWND, WM_CLOSE, 0, 0) };
            }
            Ok(())
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

fn shortcuts(dir: &Path, depth: u32, out: &mut Vec<AppInfo>) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = f.path();
        if path.is_dir() {
            if depth < 4 {
                shortcuts(&path, depth + 1, out);
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && let (Some(name), Some(id)) =
                (path.file_stem().and_then(|n| n.to_str()), path.to_str())
        {
            out.push(AppInfo {
                id: id.to_owned(),
                name: name.to_owned(),
            });
        }
    }
}

fn windows_of(app: &AppRef) -> Vec<isize> {
    let target = Target::of(app);
    windows()
        .into_iter()
        .filter(|w| target.owns(w))
        .map(|w| w.handle)
        .collect()
}

/// The windows of the task bar, from the front to the back.
fn windows() -> Vec<Window> {
    unsafe extern "system" fn each(window: HWND, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the vector passed to `EnumWindows` below, which calls this only
        // before it returns.
        let out = unsafe { &mut *(out as *mut Vec<HWND>) };
        out.push(window);
        1
    }
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: the callback matches the signature and `handles` outlives the call.
    unsafe { EnumWindows(Some(each), &raw mut handles as LPARAM) };
    handles
        .into_iter()
        .filter(|w| in_task_bar(*w))
        .filter_map(|w| {
            Some(Window {
                handle: w as isize,
                exe: executable(w)?,
            })
        })
        .collect()
}

fn in_task_bar(w: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: plain queries of a window that may be gone (they then fail); `cloaked` is a
    // DWORD of the stated size.
    unsafe {
        DwmGetWindowAttribute(
            w,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        IsWindowVisible(w) != 0
            && cloaked == 0
            && GetWindow(w, GW_OWNER).is_null()
            && GetWindowTextLengthW(w) > 0
    }
}

fn executable(w: HWND) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: valid out pointers; `len` is the buffer's length; the handle is closed.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok =
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
    }
    Some(String::from_utf16_lossy(&path[..len as usize]))
}

fn to_front(window: isize) -> Result<(), String> {
    let w = window as HWND;
    // SAFETY: calls on a window that may be gone, which then fail.
    unsafe {
        if IsIconic(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
        if SetForegroundWindow(w) != 0 {
            return Ok(());
        }
    }
    // Only the process with the last input may change the front window: give some.
    crate::windows::tap_alt()?;
    // SAFETY: as above.
    if unsafe { SetForegroundWindow(w) } != 0 {
        Ok(())
    } else {
        Err("Windows did not let the window come to the front".into())
    }
}
