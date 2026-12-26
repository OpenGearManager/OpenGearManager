// SPDX-License-Identifier: MIT
//! Where a request comes from, and whether it may be answered at all.

use std::net::IpAddr;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;
use std::{fmt, io};

use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderName, Method, header};
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::Sha256;

use crate::private;

/// The address of the UI behind a reverse proxy: `https://` and a host, with a port if it is
/// not 443.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicUrl(String);

impl FromStr for PublicUrl {
    type Err = String;

    fn from_str(url: &str) -> Result<Self, String> {
        let host = url
            .strip_prefix("https://")
            .ok_or("it must start with https://, as passwords are sent to it")?;
        let host = host.strip_suffix('/').unwrap_or(host);
        if host.contains(['/', '?', '#']) {
            return Err("only a host: the UI needs an origin of its own, not a folder".into());
        }
        let host = parse_host(host, true).ok_or("that is not a host name")?;
        Ok(Self(host.as_str().to_owned()))
    }
}

/// What the reverse proxy adds to every request ([`PROXY_SECRET`]). Its address proves
/// nothing where other users can connect from the same one, as on this machine.
#[derive(Clone)]
pub struct ProxySecret(String);

/// The header with the [`ProxySecret`].
pub const PROXY_SECRET: &str = "x-ogm-proxy-secret";

/// Not into logs.
impl fmt::Debug for ProxySecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProxySecret")
    }
}

impl ProxySecret {
    /// `None`: there is no such file.
    pub fn read(path: &Path) -> io::Result<Option<Self>> {
        match private::read(path)? {
            Some(text) if text.len() < 32 => {
                let problem = "has no secret of at least 32 characters";
                Err(private::error(path, io::ErrorKind::InvalidData, problem))
            }
            text => Ok(text.map(Self)),
        }
    }

    /// Makes a random one, in place of the one there was.
    pub fn create(path: &Path) -> io::Result<Self> {
        let secret = private::token()?;
        private::write(path, &secret)?;
        Ok(Self(secret))
    }

    /// For the proxy's configuration.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// In constant time, for any length.
    fn is(&self, given: &str) -> bool {
        let code = |key: &str| {
            Hmac::<Sha256>::new_from_slice(key.as_bytes())
                .map(|mac| mac.chain_update(PROXY_SECRET))
                .ok()
        };
        let (Some(right), Some(given)) = (code(&self.0), code(given)) else {
            return false;
        };
        right.verify(&given.finalize().into_bytes()).is_ok()
    }
}

/// From whom requests are taken.
#[derive(Debug, Clone, Default)]
pub struct Site {
    /// Besides the names of this machine.
    pub public: Vec<PublicUrl>,
    /// Reverse proxies whose `X-Forwarded-For` and `X-Forwarded-Proto` are believed, if they
    /// know the secret too.
    pub proxies: Vec<IpAddr>,
    pub secret: Option<ProxySecret>,
}

/// A request that may be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visit {
    /// The other end of the connection.
    pub peer: IpAddr,
    /// The browser, as the proxy says if there is one. A loopback address only if it is on
    /// this machine.
    pub client: IpAddr,
    /// It came to a [`PublicUrl`].
    pub public: bool,
    /// The browser came over HTTPS (to the proxy).
    pub https: bool,
    /// As the browser sees it, with a port that is not the scheme's.
    pub host: String,
}

const FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
const FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");

/// Only proxies send these.
const OF_PROXIES: [&str; 5] = [
    PROXY_SECRET,
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-forwarded-host",
    "forwarded",
];

/// Why a request is refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Stranger(&'static str),
    /// It looks like a proxy that is not set up right, which its admin wants to know.
    Setup(&'static str),
}

impl Refusal {
    pub(crate) fn text(&self) -> &'static str {
        match self {
            Self::Stranger(text) | Self::Setup(text) => text,
        }
    }
}

/// `host[:port]`, in the form a browser has it in `Origin`.
fn parse_host(text: &str, https: bool) -> Option<Authority> {
    let text = text.to_ascii_lowercase();
    let default = if https { ":443" } else { ":80" };
    let host: Authority = text.strip_suffix(default).unwrap_or(&text).parse().ok()?;
    let sound = !host.as_str().contains('@') && !host.host().is_empty();
    // A colon must have a port behind it.
    let port = host.as_str().len() == host.host().len() || host.port_u16().is_some();
    (sound && port).then_some(host)
}

/// A name of this machine. A page that points its own domain name at 127.0.0.1 (DNS
/// rebinding) still sends that name.
fn is_loopback(host: &Authority) -> bool {
    let host = host.host();
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost" || ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// The only header of this name.
fn single(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// A list in one or more headers, from its end: what the nearest proxy wrote comes first.
fn from_end(headers: &HeaderMap, name: HeaderName) -> impl Iterator<Item = &str> {
    let values = headers.get_all(name).iter().rev();
    values.flat_map(|value| value.to_str().unwrap_or("?").rsplit(',').map(str::trim))
}

impl Site {
    fn is_proxy(&self, ip: IpAddr) -> bool {
        self.proxies.iter().any(|p| p.to_canonical() == ip)
    }

    /// Whether a connection from there is worth anything, before a request came.
    pub(crate) fn may_connect(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        peer.is_loopback() || self.is_proxy(peer)
    }

    /// Who sends this request to which name, or why it is refused. `peer`: the other end of
    /// the connection.
    pub(crate) fn visit(&self, peer: IpAddr, headers: &HeaderMap) -> Result<Visit, Refusal> {
        use Refusal::{Setup, Stranger};
        let peer = peer.to_canonical();
        if !self.may_connect(peer) {
            let problem = "only this machine and trusted proxies may connect";
            return Err(Stranger(problem));
        }
        let by_proxy = self.by_proxy(peer, headers)?;
        let https = by_proxy && from_end(headers, FORWARDED_PROTO).next() == Some("https");
        let mut client = peer;
        if by_proxy {
            client = self.forwarded(headers).ok_or(Setup(
                "the proxy does not say in X-Forwarded-For whose request this is",
            ))?;
            // Its own machine, not this one.
            if client.is_loopback() && !peer.is_loopback() {
                client = peer;
            }
        }
        let host = single(headers, header::HOST)
            .and_then(|host| parse_host(host, https))
            .ok_or(Stranger("bad host"))?;
        let public = self.public.iter().any(|p| p.0 == host.as_str());
        if public && !by_proxy {
            return Err(Stranger("this name is only served through the proxy"));
        } else if public && !https {
            let problem = "this name is only served over HTTPS, and the proxy does not say so in \
                           X-Forwarded-Proto";
            return Err(Setup(problem));
        } else if !public && !(is_loopback(&host) && client.is_loopback()) {
            return Err(Stranger("unknown host"));
        }
        Ok(Visit {
            peer,
            client,
            public,
            https,
            host: host.as_str().to_owned(),
        })
    }

    /// Whether the proxy sends this, as its address and the secret prove. A request that only
    /// looks like it is refused: taken for a local one, everybody behind a proxy that was
    /// not set up would seem to be on this machine.
    fn by_proxy(&self, peer: IpAddr, headers: &HeaderMap) -> Result<bool, Refusal> {
        if !OF_PROXIES.iter().any(|name| headers.contains_key(*name)) && peer.is_loopback() {
            return Ok(false);
        }
        let given = single(headers, HeaderName::from_static(PROXY_SECRET));
        let right = (self.secret.as_ref().zip(given)).is_some_and(|(s, given)| s.is(given));
        if right && self.is_proxy(peer) {
            return Ok(true);
        }
        Err(Refusal::Setup(
            "it comes through a proxy that is not trusted: it needs --trusted-proxy, and the \
             header with the secret of `ogm-web proxy-secret`",
        ))
    }

    /// The client in `X-Forwarded-For`: the last address that is not a proxy's.
    fn forwarded(&self, headers: &HeaderMap) -> Option<IpAddr> {
        let mut client = None;
        for hop in from_end(headers, FORWARDED_FOR) {
            let ip = hop.parse::<IpAddr>().ok()?.to_canonical();
            client = Some(ip);
            if !self.is_proxy(ip) {
                break;
            }
        }
        client
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Cookie {
    Session,
    /// It logged in before ([`crate::auth`]).
    Device,
}

impl Visit {
    /// Browsers then never use HTTP for this name. Not for names of this machine: other
    /// servers on it may have no HTTPS.
    pub(crate) fn wants_hsts(&self) -> bool {
        let host = self.host.parse::<Authority>();
        let local = host.is_ok_and(|host| host.host().ends_with(".localhost"));
        self.public && self.https && !local
    }

    /// The origin of the pages of this server.
    fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{}", self.host)
    }

    /// Browsers let any page send requests and open WebSockets to any server, with that
    /// server's cookies if both are on one machine: ports do not separate them. They say
    /// where the page is from, always for WebSockets and for requests that change something.
    pub(crate) fn allows(&self, method: &Method, path: &str, headers: &HeaderMap) -> bool {
        if headers.contains_key(header::ORIGIN) {
            return single(headers, header::ORIGIN) == Some(self.origin().as_str());
        }
        matches!(*method, Method::GET | Method::HEAD) && path != "/ws"
    }

    /// Where this server's pages may connect to: older browsers do not count WebSockets as
    /// the same origin.
    pub(crate) fn socket_origin(&self) -> String {
        let scheme = if self.https { "wss" } else { "ws" };
        format!("{scheme}://{}", self.host)
    }

    /// Cookies are sent to all ports of a host, so servers of ours on two ports need two
    /// names. With `__Host-`, browsers take the cookie from this very host over HTTPS only.
    fn cookie_name(&self, cookie: Cookie) -> String {
        let name = match cookie {
            Cookie::Session => "ogm_session",
            Cookie::Device => "ogm_device",
        };
        let prefix = if self.https { "__Host-" } else { "" };
        let port = self.host.parse::<Authority>().ok();
        match port.and_then(|host| host.port_u16()) {
            Some(port) => format!("{prefix}{name}_{port}"),
            None => format!("{prefix}{name}"),
        }
    }

    pub(crate) fn cookie<'a>(&self, cookie: Cookie, headers: &'a HeaderMap) -> Option<&'a str> {
        let name = self.cookie_name(cookie);
        let cookies = headers.get_all(header::COOKIE).iter();
        cookies
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(';'))
            .filter_map(|cookie| cookie.trim().split_once('='))
            .find(|(n, _)| *n == name)
            .map(|(_, token)| token)
    }

    /// `Set-Cookie` for a token, or to remove it.
    pub(crate) fn set_cookie(&self, cookie: Cookie, token: Option<(&str, Duration)>) -> String {
        let name = self.cookie_name(cookie);
        let (token, age) = token.map_or(("", 0), |(token, time)| (token, time.as_secs()));
        let secure = if self.https { "; Secure" } else { "" };
        format!("{name}={token}; Path=/; Max-Age={age}; HttpOnly; SameSite=Strict{secure}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = "127.0.0.1";
    const PROXY: &str = "192.0.2.10";
    const OTHER: &str = "192.0.2.66";
    const HTTPS: (&str, &str) = ("x-forwarded-proto", "https");
    const PUBLIC: (&str, &str) = ("host", "ogm.example.com");
    const SECRET: &str = "0123456789abcdef0123456789abcdef";
    const PROOF: (&str, &str) = (PROXY_SECRET, SECRET);

    type Headers<'a> = &'a [(&'static str, &'a str)];

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn headers(list: Headers) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in list {
            headers.append(*name, value.parse().unwrap());
        }
        headers
    }

    fn site(proxy: &str) -> Site {
        Site {
            public: vec!["https://ogm.example.com".parse().unwrap()],
            proxies: vec![ip(proxy)],
            secret: Some(ProxySecret(SECRET.to_owned())),
        }
    }

    /// With a proxy on another machine.
    fn visit(peer: &str, list: Headers) -> Result<Visit, Refusal> {
        site(PROXY).visit(ip(peer), &headers(list))
    }

    /// As documented first: the proxy is on this machine.
    fn beside(list: Headers) -> Result<Visit, Refusal> {
        site(LOCAL).visit(ip(LOCAL), &headers(list))
    }

    /// Through the proxy of [`beside`], for this client.
    fn through(client: &str, host: (&'static str, &str)) -> Result<Visit, Refusal> {
        beside(&[host, HTTPS, PROOF, ("x-forwarded-for", client)])
    }

    #[test]
    fn local_hosts() {
        for ok in [
            "localhost",
            "LOCALHOST:7890",
            "127.0.0.1:7890",
            "[::1]:7890",
        ] {
            let host = ("host", ok);
            assert!(visit(LOCAL, &[host]).is_ok(), "{ok}");
            // Beside a proxy too, as through a tunnel.
            let direct = beside(&[host]).unwrap();
            assert_eq!((direct.client, direct.https), (ip(LOCAL), false));
            // Names of this machine are for browsers on this machine, whoever passes them on.
            assert!(through(LOCAL, host).is_ok(), "{ok}");
            assert!(through(OTHER, host).is_err(), "{ok}");
            let list = [host, HTTPS, PROOF, ("x-forwarded-for", LOCAL)];
            assert!(visit(PROXY, &list).is_err(), "{ok}");
        }
        for bad in [
            "example.com",
            "localhost.example.com:7890",
            "127.0.0.1.example.com",
            "192.168.1.2:7890",
            "user@localhost",
            "localhost:",
            "localhost:99999",
            "ogm.example.com",
            "",
        ] {
            assert!(visit(LOCAL, &[("host", bad)]).is_err(), "{bad}");
            assert!(beside(&[("host", bad)]).is_err(), "{bad}");
        }
        assert!(visit(LOCAL, &[]).is_err());
        let two = [("host", "localhost"), ("host", "localhost")];
        assert!(visit(LOCAL, &two).is_err());
        assert!(visit("::ffff:127.0.0.1", &[("host", "localhost")]).is_ok());
    }

    #[test]
    fn who_may_connect() {
        for (peer, ok) in [
            (LOCAL, true),
            ("::1", true),
            ("::ffff:127.0.0.1", true),
            (PROXY, true),
            ("::ffff:192.0.2.10", true),
            (OTHER, false),
            ("2001:db8::1", false),
        ] {
            assert_eq!(site(PROXY).may_connect(ip(peer)), ok, "{peer}");
        }
        assert!(!Site::default().may_connect(ip(PROXY)));
    }

    #[test]
    fn the_public_name_needs_the_proxy_and_https() {
        let from = ("x-forwarded-for", OTHER);
        let ok = visit(PROXY, &[PUBLIC, HTTPS, PROOF, from]).unwrap();
        assert_eq!((ok.client, ok.peer), (ip(OTHER), ip(PROXY)));
        assert!(ok.https && ok.public);
        assert_eq!(ok.origin(), "https://ogm.example.com");
        assert!(through(OTHER, ("host", "OGM.example.com:443")).is_ok());
        // Not over HTTP, not as another name, and not by going around the proxy.
        let http = |proto| beside(&[PUBLIC, PROOF, from, ("x-forwarded-proto", proto)]);
        assert!(http("https").is_ok());
        assert!(http("http").is_err() && http("https, http").is_err());
        assert!(beside(&[PUBLIC, PROOF, from]).is_err());
        assert!(through(OTHER, ("host", "ogm.example.com:8443")).is_err());
        assert!(through(OTHER, ("host", "evil.example")).is_err());
        for peer in [LOCAL, OTHER] {
            let list = [PUBLIC, HTTPS, PROOF, from];
            assert!(visit(peer, &list).is_err(), "{peer}");
        }
        assert!(visit(OTHER, &[("host", "localhost")]).is_err());
    }

    /// Every local user can connect from the address of a proxy on this machine.
    #[test]
    fn strangers_cannot_pass_for_the_proxy() {
        let from = ("x-forwarded-for", OTHER);
        let localhost = ("host", "localhost:7890");
        for host in [PUBLIC, localhost] {
            assert!(beside(&[host, HTTPS, from]).is_err());
            for wrong in ["", "wrong", &SECRET[1..], &SECRET.to_uppercase()] {
                let list = [host, HTTPS, from, (PROXY_SECRET, wrong)];
                assert!(beside(&list).is_err(), "{wrong}");
            }
            assert!(beside(&[host, HTTPS, from, PROOF, PROOF]).is_err());
            // Nor one that forgot a part of it, or a proxy nobody set up.
            for name in OF_PROXIES {
                assert!(beside(&[host, (name, "x")]).is_err(), "{name}");
                let list = headers(&[localhost, (name, "x")]);
                assert!(Site::default().visit(ip(LOCAL), &list).is_err(), "{name}");
            }
        }
        assert!(beside(&[PUBLIC]).is_err());
        // Without a secret there is no proxy.
        let mut site = site(LOCAL);
        site.secret = None;
        let list = headers(&[PUBLIC, HTTPS, from, PROOF]);
        assert!(site.visit(ip(LOCAL), &list).is_err());
    }

    #[test]
    fn the_client_is_who_the_proxy_says() {
        // What the browser wrote itself is on the left.
        for list in [
            OTHER,
            "1.1.1.1, 192.0.2.66",
            "1.1.1.1,192.0.2.66, 127.0.0.1",
        ] {
            assert_eq!(through(list, PUBLIC).unwrap().client, ip(OTHER), "{list}");
        }
        assert_eq!(through(LOCAL, PUBLIC).unwrap().client, ip(LOCAL));
        // Nobody must seem to be on this machine because the proxy does not say.
        for bad in ["", "unknown", "1.1.1.1, x", "192.0.2.66:1234"] {
            let refusal = through(bad, PUBLIC).unwrap_err();
            assert!(matches!(refusal, Refusal::Setup(_)), "{bad}");
        }
        assert!(beside(&[PUBLIC, HTTPS, PROOF]).is_err());
        // Another machine's own addresses are not ours.
        let list = [PUBLIC, HTTPS, PROOF, ("x-forwarded-for", LOCAL)];
        assert_eq!(visit(PROXY, &list).unwrap().client, ip(PROXY));
    }

    #[test]
    fn origins() {
        let local = visit(LOCAL, &[("host", "localhost:7890")]).unwrap();
        let public = through(OTHER, PUBLIC).unwrap();
        let get = |visit: &Visit, path, origin| {
            visit.allows(&Method::GET, path, &headers(&[("origin", origin)]))
        };
        let post = |visit: &Visit, origin| {
            visit.allows(&Method::POST, "/api/login", &headers(&[("origin", origin)]))
        };
        for (visit, own) in [
            (&local, "http://localhost:7890"),
            (&public, "https://ogm.example.com"),
        ] {
            assert!(get(visit, "/ws", own) && post(visit, own));
            for foreign in [
                "https://example.com",
                "null",
                "",
                "http://localhost:7891",
                "http://localhost",
                "https://localhost:7890",
                "http://127.0.0.1:7890",
                "http://ogm.example.com",
                "https://ogm.example.com:8443",
                "https://ogm.example.com.evil.example",
            ] {
                assert!(!get(visit, "/ws", foreign), "{foreign}");
                assert!(!get(visit, "/api/session", foreign), "{foreign}");
                assert!(!post(visit, foreign), "{foreign}");
            }
            // Browsers name it for these, so without one it is something else.
            let none = HeaderMap::new();
            assert!(!visit.allows(&Method::GET, "/ws", &none));
            assert!(!visit.allows(&Method::POST, "/api/login", &none));
            assert!(visit.allows(&Method::GET, "/", &none));
            let two = headers(&[("origin", own), ("origin", own)]);
            assert!(!visit.allows(&Method::GET, "/ws", &two));
        }
    }

    #[test]
    fn cookies() {
        let local = visit(LOCAL, &[("host", "localhost:7890")]).unwrap();
        let public = through(OTHER, PUBLIC).unwrap();
        let token = Some(("abc", Duration::from_secs(60)));
        assert_eq!(
            local.set_cookie(Cookie::Session, token),
            "ogm_session_7890=abc; Path=/; Max-Age=60; HttpOnly; SameSite=Strict"
        );
        assert_eq!(
            public.set_cookie(Cookie::Device, token),
            "__Host-ogm_device=abc; Path=/; Max-Age=60; HttpOnly; SameSite=Strict; Secure"
        );
        let gone = local.set_cookie(Cookie::Session, None);
        assert!(gone.contains("=; Path=/; Max-Age=0;"));
        let sent = headers(&[
            (
                "cookie",
                "a=b; ogm_session_7891=other; ogm_session_7890=mine",
            ),
            ("cookie", "ogm_session=plain; __Host-ogm_session=secure"),
        ]);
        assert_eq!(local.cookie(Cookie::Session, &sent), Some("mine"));
        assert_eq!(public.cookie(Cookie::Session, &sent), Some("secure"));
        assert_eq!(public.cookie(Cookie::Device, &sent), None);
        // A cookie set over HTTP does not count over HTTPS.
        let plain = headers(&[("cookie", "ogm_session=x")]);
        assert_eq!(public.cookie(Cookie::Session, &plain), None);
    }

    #[test]
    fn hsts_is_for_public_names() {
        assert!(through(OTHER, PUBLIC).unwrap().wants_hsts());
        let localhost = ("host", "localhost:8443");
        assert!(!through(LOCAL, localhost).unwrap().wants_hsts());
        assert!(!beside(&[localhost]).unwrap().wants_hsts());
        let mut site = site(LOCAL);
        site.public = vec!["https://ogm.localhost".parse().unwrap()];
        let list = [
            ("host", "ogm.localhost"),
            HTTPS,
            PROOF,
            ("x-forwarded-for", OTHER),
        ];
        assert!(!site.visit(ip(LOCAL), &headers(&list)).unwrap().wants_hsts());
    }

    #[test]
    fn proxy_secrets() {
        let folder = crate::password::tests::Folder::new();
        let path = folder.0.join("web-proxy-secret");
        assert!(ProxySecret::read(&path).unwrap().is_none());
        let made = ProxySecret::create(&path).unwrap();
        assert_eq!(made.expose().len(), 64);
        let read = ProxySecret::read(&path).unwrap().unwrap();
        assert!(read.is(made.expose()));
        assert_eq!(format!("{read:?}"), "ProxySecret");
        assert!(!ProxySecret::create(&path).unwrap().is(made.expose()));
        for short in ["", "short"] {
            private::write(&path, short).unwrap();
            assert!(ProxySecret::read(&path).is_err());
        }
    }

    #[test]
    fn public_urls() {
        let parse = |url: &str| url.parse::<PublicUrl>().map(|url| url.0);
        assert_eq!(
            parse("https://OGM.example.com/").unwrap(),
            "ogm.example.com"
        );
        assert_eq!(parse("https://a.example:443").unwrap(), "a.example");
        assert_eq!(parse("https://a.example:8443").unwrap(), "a.example:8443");
        for bad in [
            "http://ogm.example.com",
            "ogm.example.com",
            "https://",
            "https://ogm.example.com/ogm",
            "https://user@ogm.example.com",
            "https://ogm.example.com?x",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
