// SPDX-License-Identifier: MIT
//! Whether this process runs with elevated rights.

/// Whether the effective user is root (Unix). Always `false` elsewhere.
#[cfg(unix)]
#[allow(unsafe_code)] // libc call
pub fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Whether the effective user is root (Unix). Always `false` elsewhere.
#[cfg(not(unix))]
pub fn is_root() -> bool {
    false
}

/// Whether this process runs with rights an ordinary user does not have: as root, or as the
/// Windows service (LocalSystem). Such a process must not load code from places users can
/// write to (docs/PLUGINS.md of ogm-sdk §6).
pub fn is_elevated() -> bool {
    is_root() || crate::service::running_as_service()
}
