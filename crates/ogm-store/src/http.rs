// SPDX-License-Identifier: MIT
//! Downloads: plain GETs that say nothing about this machine or its user, with limits on size
//! and time. What comes back is checked by the callers.

use std::io::Read as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ureq::http::{HeaderMap, StatusCode, header};

use crate::address::Url;

/// Without a version or a system in it.
const USER_AGENT: &str = "OpenGearManager";
/// GitHub needs one for a file of a release and two for the newest one's.
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone)]
pub struct Timeouts {
    /// To connect, and then again until the answer begins.
    pub answer: Duration,
    /// For everything of a small file.
    pub small: Duration,
    /// For everything of a large file.
    pub large: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            answer: Duration::from_secs(20),
            small: Duration::from_secs(40),
            large: Duration::from_secs(20 * 60),
        }
    }
}

/// Blocks: for threads that may.
pub struct Http {
    agent: ureq::Agent,
    /// Allow `http://` on loopback, for tests.
    pub loopback: bool,
    /// Asked in place of `https://github.com`, for tests.
    github: Option<String>,
    timeouts: Timeouts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Nobody answered: no network, a name that does not exist, a certificate that is wrong.
    Unreachable(String),
    /// 404.
    Missing,
    /// Something else that is not as it should be.
    Bad(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::Unreachable(e) => write!(f, "cannot connect: {e}"),
            Problem::Missing => f.write_str("not found on the server"),
            Problem::Bad(e) => f.write_str(e),
        }
    }
}

/// Ring has no key exchange that a quantum computer could not break one day, and rustls marks
/// it as deprecated for that. It would only show, years from now, which public files were
/// downloaded; aws-lc-rs, which has one, is ten times the code to build.
#[allow(deprecated)]
fn crypto() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

impl Http {
    pub fn new(loopback: bool, github: Option<String>, timeouts: Timeouts) -> Http {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(crypto()))
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .user_agent(USER_AGENT)
            // Followed here, where every address is checked.
            .max_redirects(0)
            .http_status_as_error(false)
            .https_only(!loopback)
            .timeout_resolve(Some(timeouts.answer))
            .timeout_connect(Some(timeouts.answer))
            .timeout_recv_response(Some(timeouts.answer))
            .build()
            .new_agent();
        Http {
            agent,
            loopback,
            github,
            timeouts,
        }
    }

    fn request(
        &self,
        url: &Url,
        time: Duration,
    ) -> Result<(StatusCode, HeaderMap, ureq::Body), Problem> {
        let at_github = url.as_str().strip_prefix("https://github.com");
        let request = match (&self.github, at_github) {
            (Some(instead), Some(path)) => self.agent.get(format!("{instead}{path}")),
            _ => self.agent.get(url.as_str()),
        };
        let request = request.config().timeout_global(Some(time)).build();
        match request.call() {
            Ok(answer) => {
                let (head, body) = answer.into_parts();
                Ok((head.status, head.headers, body))
            }
            Err(e) => {
                let mut e = e.to_string();
                if e.contains("invalid peer certificate") {
                    e = format!("the server cannot prove who it is ({e})");
                }
                Err(Problem::Unreachable(e))
            }
        }
    }

    /// Where `url` redirects to, without going there.
    pub fn location(&self, url: &Url) -> Result<Option<Url>, Problem> {
        let (status, headers, _) = self.request(url, self.timeouts.small)?;
        if !status.is_redirection() {
            return Ok(None);
        }
        self.target(url, &headers).map(Some)
    }

    fn target(&self, from: &Url, headers: &HeaderMap) -> Result<Url, Problem> {
        let to = headers.get(header::LOCATION).and_then(|v| v.to_str().ok());
        let to = to.ok_or_else(|| Problem::Bad("the server redirects to nowhere".into()))?;
        (from.redirect(to, self.loopback))
            .map_err(|e| Problem::Bad(format!("the server redirects, but {e}")))
    }

    /// Gives the file to `each`, piece by piece, and never more than `limit` bytes.
    fn stream(
        &self,
        url: &Url,
        limit: u64,
        time: Duration,
        each: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), Problem> {
        let end = Instant::now() + time;
        let mut url = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            let left = end.saturating_duration_since(Instant::now());
            let (status, headers, body) = self.request(&url, left.max(Duration::from_millis(1)))?;
            if status.is_redirection() {
                url = self.target(&url, &headers)?;
                continue;
            }
            match status.as_u16() {
                200 => {}
                404 | 410 => return Err(Problem::Missing),
                other => return Err(Problem::Bad(format!("the server answered {other}"))),
            }
            let too_large = || Problem::Bad(format!("the file is larger than {limit} bytes"));
            if body.content_length().is_some_and(|n| n > limit) {
                return Err(too_large());
            }
            let mut reader = body.into_reader();
            let mut piece = vec![0; 64 * 1024];
            let mut size = 0;
            loop {
                let n = reader
                    .read(&mut piece)
                    .map_err(|e| Problem::Bad(format!("the download broke off: {e}")))?;
                if n == 0 {
                    return Ok(());
                }
                size += n as u64;
                if size > limit {
                    return Err(too_large());
                }
                each(&piece[..n]).map_err(Problem::Bad)?;
            }
        }
        Err(Problem::Bad("the server redirects too often".into()))
    }

    /// A small file as text.
    pub fn text(&self, url: &Url, limit: u64) -> Result<String, Problem> {
        let mut bytes = Vec::new();
        self.stream(url, limit, self.timeouts.small, &mut |piece| {
            bytes.extend_from_slice(piece);
            Ok(())
        })?;
        String::from_utf8(bytes).map_err(|_| Problem::Bad("the file is not text".into()))
    }

    /// A large file.
    pub fn file(
        &self,
        url: &Url,
        limit: u64,
        each: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), Problem> {
        self.stream(url, limit, self.timeouts.large, each)
    }
}
