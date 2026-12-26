// SPDX-License-Identifier: MIT
//! `SendInput` and `ShellExecuteW`. Only works in the interactive user's session.
#![allow(unsafe_code)] // Win32 input APIs

use std::mem::size_of;

use windows_sys::Win32::System::Power::SetSuspendState;
use windows_sys::Win32::System::Shutdown::{EWX_LOGOFF, ExitWindowsEx, LockWorkStation};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::keys::{Key, parse_combo};
use crate::{DesktopAction, media_key_name};

fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Keys that need the extended-key flag (navigation cluster, right-hand modifiers, ...).
fn extended(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2d | 0x2e | 0x5b | 0x5d | 0xa5 | 0x2c | 0xad..=0xb3)
}

fn send(inputs: &[INPUT]) -> Result<(), String> {
    // SAFETY: `inputs` is a valid slice of INPUT structures of the declared size.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err(
            "SendInput was blocked (is a window of another user or an elevated app focused?)"
                .into(),
        )
    }
}

fn combo(keys: &[Key]) -> Result<(), String> {
    let flag = |k: &Key| {
        if extended(k.vk) {
            KEYEVENTF_EXTENDEDKEY
        } else {
            0
        }
    };
    let mut inputs: Vec<INPUT> = keys.iter().map(|k| key_input(k.vk, 0, flag(k))).collect();
    inputs.extend(
        keys.iter()
            .rev()
            .map(|k| key_input(k.vk, 0, flag(k) | KEYEVENTF_KEYUP)),
    );
    send(&inputs)
}

/// `lock`, `sleep` or `log_out` (programs with unsaved work can hold it up).
pub fn session(command: &str) -> Result<(), String> {
    // SAFETY: calls without pointers.
    let ok = unsafe {
        match command {
            "lock" => LockWorkStation() != 0,
            "sleep" => SetSuspendState(false, false, false),
            "log_out" => ExitWindowsEx(EWX_LOGOFF, 0) != 0,
            other => return Err(format!("unknown session command `{other}`")),
        }
    };
    if ok {
        Ok(())
    } else {
        Err(format!("Windows refused to {}", command.replace('_', " ")))
    }
}

/// Press and release Alt.
pub fn tap_alt() -> Result<(), String> {
    combo(&[crate::key("alt")?])
}

pub fn perform(action: &DesktopAction) -> Result<(), String> {
    match action {
        DesktopAction::Keys(s) => {
            for c in s.split_whitespace() {
                combo(&parse_combo(c)?)?;
            }
            Ok(())
        }
        DesktopAction::Media(m) => combo(&parse_combo(&media_key_name(m)?)?),
        DesktopAction::Text(t) => {
            let mut inputs = Vec::new();
            for unit in t.encode_utf16() {
                inputs.push(key_input(0, unit, KEYEVENTF_UNICODE));
                inputs.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
            send(&inputs)
        }
        DesktopAction::Command(_)
        | DesktopAction::Url(_)
        | DesktopAction::Spawn(_)
        | DesktopAction::Kill(_)
        | DesktopAction::OpenApp(_)
        | DesktopAction::CloseApp(_)
        | DesktopAction::Player(_)
        | DesktopAction::Session(_) => unreachable!("handled by caller"),
    }
}

pub fn open_url(url: &str) -> Result<(), String> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, target) = (wide("open"), wide(url));
    // SAFETY: null-terminated UTF-16 strings that live across the call.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean success.
    if r as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "cannot open `{url}` (ShellExecute error {})",
            r as isize
        ))
    }
}
