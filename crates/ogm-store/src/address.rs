// SPDX-License-Identifier: MIT
//! Addresses that OGM downloads from. All of them are checked here, wherever they come from:
//! the user, the list of plugins, a release or a redirect.

use std::fmt;

/// `https://…`, or for tests `http://` on loopback. Without user, password or fragment.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Url(String);

/// Longer ones are not addresses of releases. GitHub redirects to signed ones of about 900.
const MAX: usize = 4096;

impl Url {
    /// `loopback`: allow `http://` there.
    pub fn parse(text: &str, loopback: bool) -> Result<Url, String> {
        let bad = |why: &str| Err(format!("`{}` {why}", crate::clean(text, 200)));
        if text.len() > MAX || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return bad("is not an address");
        }
        let (rest, plain) = if let Some(rest) = text.strip_prefix("https://") {
            (rest, false)
        } else if let Some(rest) = text.strip_prefix("http://") {
            (rest, true)
        } else {
            return bad("does not begin with https://");
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        if path.contains(['#', '\\', '"', '<', '>', '`']) {
            return bad("has characters that do not belong in an address");
        }
        let (host, port) = match authority.rsplit_once(':') {
            // The colons of an IPv6 address are in brackets.
            Some((host, port)) if !port.ends_with(']') => (host, Some(port)),
            _ => (authority, None),
        };
        let is_name = |host: &str| {
            let part = |p: &str| {
                let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
                !p.is_empty() && p.bytes().all(ok) && !p.starts_with('-') && !p.ends_with('-')
            };
            host.split('.').all(part)
        };
        let ipv6 = (host.strip_prefix('[').and_then(|h| h.strip_suffix(']')))
            .and_then(|h| h.parse::<std::net::Ipv6Addr>().ok());
        if ipv6.is_none() && !is_name(host) {
            return bad("has no proper name of a server");
        }
        if port.is_some_and(|p| p.parse::<u16>().map_or(true, |p| p == 0)) {
            return bad("has a bad port");
        }
        if plain {
            let local = ipv6.is_some_and(|ip| ip.is_loopback())
                || (host.parse::<std::net::Ipv4Addr>()).is_ok_and(|ip| ip.is_loopback());
            if !(loopback && local) {
                return bad("is not encrypted: it has to begin with https://");
            }
        }
        Ok(Url(text.to_owned()))
    }

    /// Where a redirect from here leads to.
    pub fn redirect(&self, location: &str, loopback: bool) -> Result<Url, String> {
        // `//host/…` would be another server under the same scheme: nobody we use does that.
        if location.starts_with('/') && !location.starts_with("//") {
            return Url::parse(&format!("{}{location}", self.origin()), loopback);
        }
        Url::parse(location, loopback)
    }

    /// Scheme, server and port.
    fn origin(&self) -> &str {
        let start = self.0.find("://").map_or(0, |i| i + 3);
        let end = self.0[start..].find(['/', '?']);
        end.map_or(&self.0[..], |end| &self.0[..start + end])
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where the releases of one plugin are.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Repository {
    GitHub {
        owner: String,
        name: String,
    },
    /// A folder on a web server with the files of the newest release.
    Folder(Url),
}

const GITHUB: &str = "https://github.com";
/// The organization whose repositories are OpenGearManager's own.
const ORGANIZATION: &str = "OpenGearManager";

impl Repository {
    /// What a user writes: `https://` may be missing; `.git` and a slash at the end do not
    /// matter.
    pub fn parse(text: &str, loopback: bool) -> Result<Repository, String> {
        let text = text.trim();
        let full;
        let text = if text.contains("://") {
            text
        } else {
            full = format!("https://{text}");
            &full
        };
        let url = Url::parse(text, loopback)?;
        let text = url.as_str().trim_end_matches('/');
        let shown = crate::clean(text, 200);
        let origin = url.origin().to_ascii_lowercase();
        if origin == GITHUB || origin == "https://www.github.com" {
            let path = text.get(origin.len()..).unwrap_or_default();
            let mut parts = path.trim_start_matches('/').split('/');
            let (owner, name) = (parts.next(), parts.next());
            let name = name.map(|n| n.strip_suffix(".git").unwrap_or(n));
            return match (owner, name, parts.next()) {
                (Some(owner), Some(name), None) if is_part(owner) && is_part(name) => {
                    Ok(Repository::GitHub {
                        owner: owner.to_owned(),
                        name: name.to_owned(),
                    })
                }
                _ => Err(format!(
                    "`{shown}` is not a repository: it should be like \
                     https://github.com/OpenGearManager/ogm-plugin-logitech"
                )),
            };
        }
        let path = &text[url.origin().len().min(text.len())..];
        if path.contains('?') || !path.split('/').skip(1).all(is_part) {
            return Err(format!("`{shown}` is not the address of a folder"));
        }
        // The server's name in one form, so that the same source is not there twice.
        Url::parse(&format!("{origin}{path}"), loopback).map(Repository::Folder)
    }

    /// The description of the newest release (`ogm-plugin.json`).
    pub fn release(&self, loopback: bool) -> Result<Url, String> {
        let file = ogm_plugin_release::RELEASE_FILE;
        match self {
            Repository::GitHub { .. } => {
                Url::parse(&format!("{self}/releases/latest/download/{file}"), loopback)
            }
            Repository::Folder(folder) => Url::parse(&format!("{folder}/{file}"), loopback),
        }
    }

    /// A file of the release `version`; both were checked. On GitHub that release's own, not
    /// the latest one's: a new release may come out between the two downloads.
    pub fn asset(&self, version: &str, asset: &str, loopback: bool) -> Result<Url, String> {
        match self {
            Repository::GitHub { .. } => Url::parse(
                &format!("{self}/releases/download/v{version}/{asset}"),
                loopback,
            ),
            Repository::Folder(folder) => Url::parse(&format!("{folder}/{asset}"), loopback),
        }
    }

    /// Of the OpenGearManager organization.
    pub fn is_ours(&self) -> bool {
        matches!(self, Repository::GitHub { owner, .. } if owner.eq_ignore_ascii_case(ORGANIZATION))
    }

    /// Whose it is.
    pub fn owner(&self) -> &str {
        match self {
            Repository::GitHub { owner, .. } => owner,
            Repository::Folder(folder) => folder.origin(),
        }
    }

    /// The same place. GitHub does not look at upper and lower case.
    pub fn same(&self, other: &Repository) -> bool {
        self.to_string().eq_ignore_ascii_case(&other.to_string())
    }
}

/// One part of a path: nothing that is escaped, hidden, or leads up.
fn is_part(part: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
    !part.is_empty() && part.bytes().all(ok) && !part.starts_with('.')
}

impl fmt::Display for Repository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Repository::GitHub { owner, name } => write!(f, "{GITHUB}/{owner}/{name}"),
            Repository::Folder(url) => url.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        for good in [
            "https://github.com/a/b",
            "https://example.com:8443/x?sig=a%2Fb&se=1",
            "https://[::1]:80/",
            "https://example.com",
        ] {
            assert_eq!(Url::parse(good, false).unwrap().as_str(), good);
        }
        for bad in [
            "",
            "http://example.com/x",
            "http://127.0.0.1/x",
            "file:///etc/passwd",
            "ftp://example.com",
            "HTTPS//x",
            "https://",
            "https://user@example.com/",
            "https://github.com@evil.example/",
            "https://user:pw@example.com/",
            "https://exa mple.com/",
            "https://example.com/a#b",
            "https://example.com:0/",
            "https://example.com:99999/",
            "https://-x.com/",
            "https://a..b/",
            "https://[::1/",
            "https://exämple.com/",
            "https://example.com\\@evil.example/",
            "https://example.com/\r\nHost: x",
        ] {
            assert!(Url::parse(bad, false).is_err(), "{bad}");
        }
        assert!(Url::parse(&format!("https://a/{}", "x".repeat(5000)), false).is_err());
        for local in ["http://127.0.0.1:8080/x", "http://[::1]:1/"] {
            assert!(Url::parse(local, true).is_ok(), "{local}");
        }
        for other in ["http://10.0.0.1/", "http://localhost.evil.example/"] {
            assert!(Url::parse(other, true).is_err(), "{other}");
        }
    }

    #[test]
    fn redirects_stay_encrypted() {
        let from = Url::parse("https://github.com/a/b?x=/y", false).unwrap();
        let to = |location| from.redirect(location, false).map(|u| u.0);
        assert_eq!(to("/c?d").unwrap(), "https://github.com/c?d");
        assert_eq!(to("https://x.example/").unwrap(), "https://x.example/");
        for bad in [
            "http://x.example/",
            "file:///etc/passwd",
            "//x.example/",
            "c",
            "",
        ] {
            assert!(to(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn repositories() {
        let parse = |text| Repository::parse(text, false).map(|r| r.to_string());
        for same in [
            "https://github.com/me/ogm-plugin-lamp",
            "github.com/me/ogm-plugin-lamp",
            " https://GitHub.com/me/ogm-plugin-lamp/ ",
            "https://www.github.com/me/ogm-plugin-lamp.git",
        ] {
            assert_eq!(
                parse(same).unwrap(),
                "https://github.com/me/ogm-plugin-lamp"
            );
        }
        assert_eq!(
            parse("https://Example.com:444/Plugins/lamp/").unwrap(),
            "https://example.com:444/Plugins/lamp"
        );
        for bad in [
            "https://github.com",
            "https://github.com/me",
            "https://github.com/me/lamp/releases",
            "https://github.com/me/..",
            "https://github.com/../lamp",
            "https://github.com/me/%2e%2e",
            "https://github.com/me/lamp?x",
            "https://example.com/a/../b",
            "https://example.com/a//b",
            "https://example.com/a?b",
            "http://example.com/a",
            "git@github.com:me/lamp.git",
            "/home/me/lamp",
            "",
        ] {
            assert!(parse(bad).is_err(), "{bad}: {:?}", parse(bad));
        }
        let ours = Repository::parse("github.com/opengearmanager/x", false).unwrap();
        assert!(ours.is_ours());
        for other in [
            "github.com/OpenGearManager-evil/x",
            "example.com/OpenGearManager/x",
            "github.com.evil.example/OpenGearManager/x",
        ] {
            assert!(
                !Repository::parse(other, false).unwrap().is_ours(),
                "{other}"
            );
        }
    }

    #[test]
    fn files_of_a_release() {
        let github = Repository::parse("github.com/me/lamp", false).unwrap();
        assert_eq!(
            github.release(false).unwrap().as_str(),
            "https://github.com/me/lamp/releases/latest/download/ogm-plugin.json"
        );
        assert_eq!(
            github.asset("1.2.3", "a.so", false).unwrap().as_str(),
            "https://github.com/me/lamp/releases/download/v1.2.3/a.so"
        );
        let folder = Repository::parse("example.com/lamp", false).unwrap();
        assert_eq!(
            folder.asset("1.2.3", "a.so", false).unwrap().as_str(),
            "https://example.com/lamp/a.so"
        );
    }
}
