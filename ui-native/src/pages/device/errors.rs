// SPDX-License-Identifier: MIT
//! Says in plain words what went wrong with a device. The daemon's texts name settings by
//! their path and pass on what the system said. One that is not known here is shown as it is.

use ogm_protocol::rpc::RpcError;

use crate::pages::plugins::errors::sentence;

pub fn plain(e: &RpcError) -> String {
    match e.code {
        RpcError::DISCONNECTED | RpcError::UNKNOWN_DEVICE => {
            "The device is not connected any more.".into()
        }
        RpcError::CONNECTION_CLOSED => {
            "The connection to the daemon was lost. Try again when it is back.".into()
        }
        RpcError::NOT_MANAGED => "The device is paused or not managed.".into(),
        RpcError::UNKNOWN_ACTION => "The device does not have this action.".into(),
        _ => plain_text(&e.message),
    }
}

/// For errors that come as text: why a device did not open, why a setting was refused.
pub fn plain_text(text: &str) -> String {
    let mut text = text.trim();
    for prefix in [
        "i/o error: ",
        "unsupported: ",
        "invalid value: ",
        "permission denied: ",
        "plugin error: ",
    ] {
        text = text.strip_prefix(prefix).unwrap_or(text);
    }
    if text.ends_with("needs an administrator or the user at the console") {
        return "Only an administrator, or the user at the daemon's computer, may do this.".into();
    }
    let lower = text.to_lowercase();
    let system_error =
        |numbers: &[u32]| (numbers.iter()).any(|n| lower.ends_with(&format!("(os error {n})")));
    // Linux and macOS number them alike; Windows has 5 for "access denied".
    let denied = lower.contains("permission denied") || lower.contains("access is denied");
    if denied {
        return "The daemon is not allowed to use the device. On Linux its udev rules may be \
                missing."
            .into();
    }
    if system_error(&[16, 32]) {
        return "Another program uses the device. Close it and try again.".into();
    }
    if lower == "device disconnected" || system_error(&[19]) {
        return "The device is not connected any more.".into();
    }
    if system_error(&[5, 110]) {
        return "The device does not answer. Unplug it and plug it in again.".into();
    }
    sentence(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_it_in_plain_words() {
        for (text, part) in [
            ("i/o error: Permission denied (os error 13)", "not allowed"),
            ("permission denied", "not allowed"),
            ("Access is denied. (os error 5)", "not allowed"),
            ("i/o error: Input/output error (os error 5)", "not answer"),
            ("Device or resource busy (os error 16)", "Another program"),
            ("device disconnected", "not connected"),
            (
                "changing `tuning.power` needs an administrator or the user at the console",
                "Only an administrator",
            ),
            (
                "permission denied: GPU tuning needs root: enable the helper",
                "GPU tuning needs root: enable the helper.",
            ),
            ("unsupported: no fans", "No fans."),
        ] {
            let said = plain_text(text);
            assert!(said.contains(part), "{text} -> {said}");
        }
        let e = RpcError::new(RpcError::UNKNOWN_ACTION, "unknown action `x`");
        assert!(!plain(&e).contains('`'));
        assert!(!plain(&RpcError::internal("")).is_empty());
    }
}
