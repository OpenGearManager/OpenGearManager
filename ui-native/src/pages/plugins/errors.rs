// SPDX-License-Identifier: MIT
//! Says in plain words what the daemon refused. Its texts name system errors. One that is not
//! known here is shown as it is.

use ogm_protocol::rpc::RpcError;

pub fn plain(e: &RpcError) -> String {
    if e.code == RpcError::PERMISSION_DENIED {
        return "This connection may look, but not change anything here.".into();
    }
    let text = e.message.trim();
    // `<path>: <the system's words> (os error 2)`; on Windows 3 is a missing folder.
    let system_error = |numbers: &[u32]| {
        numbers
            .iter()
            .any(|n| text.ends_with(&format!("(os error {n})")))
    };
    let path = || {
        let path = text.rsplit_once(": ").map_or(text, |(path, _)| path);
        path.trim_start_matches("cannot read ")
    };
    if system_error(&[2, 3]) {
        return format!(
            "There is nothing at {}. The daemon looks for it on the computer it runs on.",
            path()
        );
    }
    if system_error(&[5, 13]) {
        return format!("The daemon is not allowed to read {}.", path());
    }
    // The same again as JSON.
    let text = text.split_once(";: [{").map_or(text, |(text, _)| text);
    sentence(text)
}

/// A capital at the start and a full stop at the end.
pub(crate) fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return "Something went wrong, and the daemon did not say what.".into();
    };
    // A path or a quoted name stays as it is, and so does an address.
    let mut out: String = if text.starts_with("https://") {
        text.to_owned()
    } else {
        first.to_uppercase().chain(chars).collect()
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_it_in_plain_words() {
        let say = |text: &str| plain(&RpcError::new(RpcError::UNSUPPORTED, text));
        for (text, part) in [
            (
                "/x/y.d: No such file or directory (os error 2)",
                "nothing at /x/y.d.",
            ),
            (
                "cannot read /x: No such file or directory (os error 2)",
                "nothing at /x.",
            ),
            (
                r"C:\a b\x.zip: The system cannot find the path specified. (os error 3)",
                r"nothing at C:\a b\x.zip.",
            ),
            (
                "/x: Permission denied (os error 13)",
                "not allowed to read /x.",
            ),
            (
                "invalid actions document: links[1]: no;: [{\"path\":\"links[1]\"}]",
                "Invalid actions document: links[1]: no.",
            ),
        ] {
            let said = say(text);
            assert!(said.contains(part), "{text} -> {said}");
            assert!(!said.contains("os error"), "{said}");
        }
        assert_eq!(say("core not running"), "Core not running.");
        assert_eq!(say("https://x.example: no"), "https://x.example: no.");
        assert!(!say("").is_empty());
        let denied = RpcError::new(RpcError::PERMISSION_DENIED, "x");
        assert!(plain(&denied).contains("may look"));
    }
}
