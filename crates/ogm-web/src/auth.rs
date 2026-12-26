// SPDX-License-Identifier: MIT
//! Who may use the API: sessions, and how often a password may be tried.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;

use crate::password::{self, PasswordFile};
use crate::private;

/// More browsers than anyone has; the oldest session gives way.
const MAX_SESSIONS: usize = 100;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A point in time on both clocks. The steady one stands still while a computer sleeps, and
/// the other can be set.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    steady: Instant,
    wall: SystemTime,
}

impl Moment {
    pub(crate) fn now() -> Self {
        Self {
            steady: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// Whichever clock says more.
    fn since(self, earlier: Self) -> Duration {
        let steady = self.steady.saturating_duration_since(earlier.steady);
        let wall = self.wall.duration_since(earlier.wall).unwrap_or_default();
        steady.max(wall)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    NoPassword,
    WrongPassword,
    /// The password file cannot be read just now.
    Unavailable,
    /// Too many attempts: try again after this time.
    Wait(Duration),
}

/// What a login gives the browser.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LoggedIn {
    pub session: String,
    pub device: String,
}

struct Session {
    since: Moment,
    /// Ends what the session has open.
    ended: CancellationToken,
}

struct State {
    /// The password's hash as it was last read; every session belongs to it.
    password: Option<String>,
    /// The problem last logged about the file.
    problem: Option<String>,
    /// By the hash of the token, so that how long a lookup takes tells nothing about tokens.
    sessions: HashMap<[u8; 32], Session>,
}

pub(crate) struct Auth {
    file: PasswordFile,
    lifetime: Duration,
    state: Mutex<State>,
    limiter: Mutex<Limiter>,
    /// One password at a time: each takes 64 MiB and a core.
    hashing: std::sync::Arc<tokio::sync::Semaphore>,
}

fn key(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

impl Auth {
    pub(crate) fn new(file: PasswordFile, lifetime: Duration) -> Self {
        Self {
            file,
            lifetime,
            state: Mutex::new(State {
                password: None,
                problem: None,
                sessions: HashMap::new(),
            }),
            limiter: Mutex::default(),
            hashing: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    pub(crate) fn lifetime(&self) -> Duration {
        self.lifetime
    }

    /// The state, for the password as it is in the file now: a change ends all sessions.
    /// `Err` with the state as it was, if the file cannot be read for a reason that says
    /// nothing about the password, such as too many open files. Nobody can log in then, but
    /// it must not log everybody out.
    fn current(&self) -> Result<MutexGuard<'_, State>, MutexGuard<'_, State>> {
        let mut state = lock(&self.state);
        let (password, problem) = match self.file.read() {
            Ok(password) => (Some(password), None),
            Err(e) => {
                use io::ErrorKind::{InvalidData, PermissionDenied};
                let unusable = matches!(e.kind(), InvalidData | PermissionDenied);
                (unusable.then_some(None), Some(e.to_string()))
            }
        };
        if problem != state.problem {
            if let Some(problem) = &problem {
                tracing::error!("cannot use the password: {problem}");
            }
            state.problem = problem;
        }
        let Some(password) = password else {
            return Err(state);
        };
        if password != state.password {
            if !state.sessions.is_empty() {
                tracing::info!("the password changed: ending all sessions");
            }
            for (_, session) in state.sessions.drain() {
                session.ended.cancel();
            }
            state.password = password;
        }
        Ok(state)
    }

    pub(crate) fn has_password(&self) -> bool {
        let (Ok(state) | Err(state)) = self.current();
        state.password.is_some()
    }

    /// The end of the session this token stands for, if it stands for one.
    pub(crate) fn check(&self, token: &str, now: Moment) -> Option<CancellationToken> {
        self.sweep(now);
        let state = lock(&self.state);
        let session = state.sessions.get(&key(token))?;
        Some(session.ended.clone())
    }

    /// End sessions that are over. Also called every few seconds, for open connections.
    pub(crate) fn sweep(&self, now: Moment) {
        let (Ok(mut state) | Err(mut state)) = self.current();
        state.sessions.retain(|_, session| {
            let over = now.since(session.since) >= self.lifetime;
            if over {
                session.ended.cancel();
            }
            !over
        });
    }

    /// A new session, for the right password. `device`: what an earlier login gave.
    pub(crate) async fn log_in(
        &self,
        client: IpAddr,
        device: Option<&str>,
        password: String,
    ) -> Result<LoggedIn, Refused> {
        let hash = match self.current() {
            Ok(state) => state.password.clone().ok_or(Refused::NoPassword)?,
            Err(_) => return Err(Refused::Unavailable),
        };
        let device = device.and_then(|token| known_device(&hash, token, SystemTime::now()));
        let who = match &device {
            Some(id) => Who::Device(id.clone()),
            None => Who::Client(client),
        };
        // Counted before it is checked: many at once are many attempts.
        lock(&self.limiter)
            .attempt(&who, Instant::now())
            .map_err(Refused::Wait)?;
        let permit = self.hashing.clone().acquire_owned().await;
        let checked = hash.clone();
        let right = tokio::task::spawn_blocking(move || {
            // Until it is done, even if the client went away.
            let _permit = permit;
            password.len() <= password::MAX_BYTES && password::verify(&checked, &password)
        })
        .await
        .unwrap_or(false);
        if !right {
            return Err(Refused::WrongPassword);
        }
        let session = self.open(&hash, Moment::now())?;
        lock(&self.limiter).success(&who);
        let device = match device {
            Some(id) => id,
            None => private::token().map_err(|_| Refused::Unavailable)?,
        };
        Ok(LoggedIn {
            session,
            device: device_token(&hash, &device, SystemTime::now()),
        })
    }

    /// Starts a session, if `hash` is still the password's.
    fn open(&self, hash: &str, now: Moment) -> Result<String, Refused> {
        let mut state = self.current().map_err(|_| Refused::Unavailable)?;
        if state.password.as_deref() != Some(hash) {
            return Err(Refused::WrongPassword);
        }
        let token = private::token().map_err(|_| Refused::Unavailable)?;
        if state.sessions.len() >= MAX_SESSIONS {
            let oldest = state.sessions.iter().min_by_key(|(_, s)| s.since.steady);
            let oldest = oldest.map(|(key, _)| *key);
            if let Some(session) = oldest.and_then(|key| state.sessions.remove(&key)) {
                session.ended.cancel();
            }
        }
        let session = Session {
            since: now,
            ended: CancellationToken::new(),
        };
        state.sessions.insert(key(&token), session);
        Ok(token)
    }

    /// Whether there was such a session.
    pub(crate) fn log_out(&self, token: &str) -> bool {
        let session = lock(&self.state).sessions.remove(&key(token));
        if let Some(session) = &session {
            session.ended.cancel();
        }
        session.is_some()
    }
}

/// How long a browser is known after its last login.
pub(crate) const DEVICE_LIFETIME: Duration = Duration::from_secs(180 * 24 * 3600);

/// The code of a known device. The key is the password's hash, which only this user can read:
/// so nothing has to be stored, and a new password makes all devices unknown.
fn device_code(hash: &str, device: &str) -> Hmac<Sha256> {
    let mac = Hmac::<Sha256>::new_from_slice(hash.as_bytes()).expect("takes any length");
    mac.chain_update("ogm-web device ").chain_update(device)
}

/// Shows that a browser logged in before. It opens nothing: it only has attempts of its own,
/// so that strangers who use up everybody's cannot keep it out.
fn device_token(hash: &str, id: &str, now: SystemTime) -> String {
    let until = now.duration_since(UNIX_EPOCH).unwrap_or_default() + DEVICE_LIFETIME;
    let device = format!("{id}.{}", until.as_secs());
    let code = private::hex(&device_code(hash, &device).finalize().into_bytes());
    format!("{device}.{code}")
}

/// The id in such a token, if it is one of ours and not too old.
fn known_device(hash: &str, token: &str, now: SystemTime) -> Option<String> {
    let (device, code) = token.rsplit_once('.')?;
    let bytes = code.as_bytes().chunks(2).map(|two| {
        let digits = std::str::from_utf8(two).ok()?;
        u8::from_str_radix(digits, 16).ok()
    });
    let code: Vec<u8> = bytes.collect::<Option<_>>()?;
    // Compares in constant time.
    device_code(hash, device).verify_slice(&code).ok()?;
    let (id, until) = device.split_once('.')?;
    let now = now.duration_since(UNIX_EPOCH).ok()?;
    (now.as_secs() < until.parse().ok()?).then(|| id.to_owned())
}

/// Attempts without waiting.
const FREE: u32 = 5;
/// The same for all of a larger IPv6 network: providers give one customer a /56 or a /48.
const FREE_56: u32 = 10;
const FREE_48: u32 = 20;
const LONGEST_WAIT: Duration = Duration::from_secs(300);
/// A client that stopped trying starts anew after this.
const FORGET: Duration = Duration::from_secs(3600);
/// Attempts of all clients on the network together, against a password tried from many
/// addresses. Not for this machine and known devices, so that a network cannot lock the
/// owner out.
const NETWORK: (usize, Duration) = (20, Duration::from_secs(60));

struct Attempts {
    free: u32,
    count: u32,
    last: Instant,
}

impl Attempts {
    /// From the last attempt on: nothing, then 1 s, 2 s, 4 s…
    fn wait(&self) -> Duration {
        match self.count.checked_sub(self.free) {
            None => Duration::ZERO,
            Some(n) => Duration::from_secs(1 << n.min(16)).min(LONGEST_WAIT),
        }
    }
}

/// Who tries a password.
enum Who {
    Client(IpAddr),
    /// The id of a known device.
    Device(String),
}

/// Whose attempts are counted together.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Group {
    /// The addresses with these first bits.
    Network(u32, IpAddr),
    Device(String),
}

/// The IPv6 network of this size that an address is in.
fn network(ip: Ipv6Addr, bits: u32) -> Group {
    let start = Ipv6Addr::from_bits(ip.to_bits() & (!0 << (128 - bits)));
    Group::Network(bits, start.into())
}

/// Addresses that one client can choose from count as one: a /64, or those of this machine.
pub(crate) fn one_client(client: IpAddr) -> IpAddr {
    match client.to_canonical() {
        ip if ip.is_loopback() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() & (!0 << 64)).into(),
        ip => ip,
    }
}

impl Who {
    fn is_remote(&self) -> bool {
        matches!(self, Who::Client(ip) if !ip.to_canonical().is_loopback())
    }

    /// From the smallest group to the largest, with the attempts each has without waiting.
    fn groups(&self) -> Vec<(Group, u32)> {
        match self {
            Who::Device(id) => vec![(Group::Device(id.clone()), FREE)],
            Who::Client(ip) => match one_client(*ip) {
                IpAddr::V6(ip) => vec![
                    (network(ip, 64), FREE),
                    (network(ip, 56), FREE_56),
                    (network(ip, 48), FREE_48),
                ],
                ip => vec![(Group::Network(32, ip), FREE)],
            },
        }
    }
}

/// Slows down guessing. What it remembers is bounded by [`NETWORK`] and [`FORGET`], and by the
/// number of devices that logged in.
#[derive(Default)]
struct Limiter {
    groups: HashMap<Group, Attempts>,
    network: VecDeque<Instant>,
}

impl Limiter {
    /// Counts an attempt, or says how long to wait before one.
    fn attempt(&mut self, who: &Who, now: Instant) -> Result<(), Duration> {
        let since = |then: Instant| now.saturating_duration_since(then);
        self.groups.retain(|_, a| since(a.last) < FORGET);
        while self.network.front().is_some_and(|t| since(*t) >= NETWORK.1) {
            self.network.pop_front();
        }
        let groups = who.groups();
        let attempts = groups
            .iter()
            .filter_map(|(group, _)| self.groups.get(group));
        let left = attempts.map(|a| a.wait().saturating_sub(since(a.last)));
        if let Some(left) = left.max().filter(|left| !left.is_zero()) {
            return Err(left);
        }
        if who.is_remote() {
            if let (true, Some(first)) = (self.network.len() >= NETWORK.0, self.network.front()) {
                return Err(NETWORK.1 - since(*first));
            }
            self.network.push_back(now);
        }
        for (group, free) in groups {
            let attempts = self.groups.entry(group).or_insert(Attempts {
                free,
                count: 0,
                last: now,
            });
            attempts.count += 1;
            attempts.last = now;
        }
        Ok(())
    }

    /// The last attempt was right: this client starts anew. For the networks around it only
    /// that attempt does not count, as others may be guessing there.
    fn success(&mut self, who: &Who) {
        for (n, (group, _)) in who.groups().into_iter().enumerate() {
            if n == 0 {
                self.groups.remove(&group);
            } else if let Some(attempts) = self.groups.get_mut(&group) {
                attempts.count = attempts.count.saturating_sub(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password::tests::Folder;

    const PASSWORD: &str = "correct horse battery";
    const LIFETIME: Duration = Duration::from_secs(600);

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn auth(folder: &Folder) -> Auth {
        Auth::new(folder.password(PASSWORD), LIFETIME)
    }

    async fn log_in(auth: &Auth, password: &str) -> Result<String, Refused> {
        let answer = auth.log_in(ip("127.0.0.1"), None, password.to_owned());
        answer.await.map(|new| new.session)
    }

    #[tokio::test]
    async fn the_password_opens_a_session() {
        let folder = Folder::new();
        let auth = auth(&folder);
        assert_eq!(log_in(&auth, "wrong").await, Err(Refused::WrongPassword));
        let a = log_in(&auth, PASSWORD).await.unwrap();
        let b = log_in(&auth, PASSWORD).await.unwrap();
        // 256 bits, in hex.
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        let ended = auth.check(&a, Moment::now()).unwrap();
        for wrong in ["", "x", &a[1..], &a.to_uppercase()] {
            assert!(auth.check(wrong, Moment::now()).is_none());
        }
        // Logging out ends this session only, and what it has open.
        assert!(auth.log_out(&a) && ended.is_cancelled());
        assert!(!auth.log_out(&a));
        assert!(auth.check(&a, Moment::now()).is_none());
        assert!(auth.check(&b, Moment::now()).is_some());
    }

    #[tokio::test]
    async fn too_long_a_password_is_wrong() {
        let folder = Folder::new();
        let long = "x".repeat(password::MAX_BYTES + 1);
        let auth = Auth::new(folder.password(&long), LIFETIME);
        assert_eq!(log_in(&auth, &long).await, Err(Refused::WrongPassword));
    }

    #[tokio::test]
    async fn sessions_expire_by_either_clock() {
        let folder = Folder::new();
        for steady in [true, false] {
            let auth = auth(&folder);
            let token = log_in(&auth, PASSWORD).await.unwrap();
            let ended = auth.check(&token, Moment::now()).unwrap();
            let after = |time| {
                let mut then = Moment::now();
                if steady {
                    then.steady += time;
                } else {
                    then.wall += time;
                }
                then
            };
            auth.sweep(after(LIFETIME - Duration::from_secs(60)));
            assert!(!ended.is_cancelled());
            auth.sweep(after(LIFETIME));
            assert!(ended.is_cancelled());
            assert!(auth.check(&token, Moment::now()).is_none());
        }
    }

    #[tokio::test]
    async fn another_password_ends_sessions() {
        let folder = Folder::new();
        let auth = auth(&folder);
        let hash = auth.file.read().unwrap().unwrap();
        let token = log_in(&auth, PASSWORD).await.unwrap();
        let ended = auth.check(&token, Moment::now()).unwrap();
        folder.password("another password");
        auth.sweep(Moment::now());
        assert!(ended.is_cancelled());
        assert!(auth.check(&token, Moment::now()).is_none());
        assert_eq!(log_in(&auth, PASSWORD).await, Err(Refused::WrongPassword));
        // A login that was being checked when it changed.
        assert_eq!(auth.open(&hash, Moment::now()), Err(Refused::WrongPassword));
        assert!(log_in(&auth, "another password").await.is_ok());
    }

    #[tokio::test]
    async fn nobody_gets_in_without_a_usable_password() {
        let folder = Folder::new();
        let auth = auth(&folder);
        let token = log_in(&auth, PASSWORD).await.unwrap();
        std::fs::write(auth.file.path(), "").unwrap();
        assert!(auth.check(&token, Moment::now()).is_none());
        assert_eq!(log_in(&auth, "").await, Err(Refused::NoPassword));
        std::fs::remove_file(auth.file.path()).unwrap();
        assert!(!auth.has_password());
        assert_eq!(log_in(&auth, PASSWORD).await, Err(Refused::NoPassword));
        assert_eq!(log_in(&auth, "").await, Err(Refused::NoPassword));
    }

    #[tokio::test]
    async fn sessions_are_bounded() {
        let folder = Folder::new();
        let auth = auth(&folder);
        let first = log_in(&auth, PASSWORD).await.unwrap();
        let ended = auth.check(&first, Moment::now()).unwrap();
        let hash = auth.file.read().unwrap().unwrap();
        for _ in 0..MAX_SESSIONS {
            auth.open(&hash, Moment::now()).unwrap();
        }
        assert!(ended.is_cancelled());
        assert_eq!(lock(&auth.state).sessions.len(), MAX_SESSIONS);
    }

    #[tokio::test]
    async fn guessing_must_wait_even_with_the_right_password() {
        let folder = Folder::new();
        let auth = auth(&folder);
        for _ in 0..FREE {
            assert_eq!(log_in(&auth, "wrong").await, Err(Refused::WrongPassword));
        }
        let waits = |r| matches!(r, Err(Refused::Wait(t)) if t <= Duration::from_secs(1));
        assert!(waits(log_in(&auth, PASSWORD).await));
        // Another client does not.
        let other = auth
            .log_in(ip("192.0.2.1"), None, PASSWORD.to_owned())
            .await;
        assert!(other.is_ok());
    }

    #[tokio::test]
    async fn a_known_device_is_not_kept_out_by_others() {
        let folder = Folder::new();
        let auth = auth(&folder);
        let client = ip("192.0.2.1");
        let known = auth.log_in(client, None, PASSWORD.to_owned()).await;
        let known = known.unwrap().device;
        let (now, stranger) = (Instant::now(), Who::Client(client));
        // The network's attempts, and those of its own address.
        while lock(&auth.limiter).attempt(&stranger, now).is_ok() {}
        for n in 0..NETWORK.0 {
            let other = Who::Client(ip(&format!("198.51.100.{n}")));
            let _ = lock(&auth.limiter).attempt(&other, now);
        }
        let log_in = |device: Option<String>, password: &str| {
            let password = password.to_owned();
            let auth = &auth;
            async move { auth.log_in(client, device.as_deref(), password).await }
        };
        let waits = |answer| matches!(answer, Err(Refused::Wait(_)));
        assert!(waits(log_in(None, PASSWORD).await));
        let id = |token: &str| token.split('.').next().unwrap().to_owned();
        let again = log_in(Some(known.clone()), PASSWORD).await.unwrap().device;
        assert_eq!(id(&again), id(&known));
        // It has attempts of its own, not endless ones.
        for _ in 0..FREE {
            let wrong = log_in(Some(known.clone()), "wrong").await;
            assert_eq!(wrong, Err(Refused::WrongPassword));
        }
        assert!(waits(log_in(Some(again), PASSWORD).await));
        // Made-up ones, and all once the password changed, are strangers.
        for made_up in ["", "x", "a.1.b", &known.replace('.', "0."), &known[..80]] {
            assert!(waits(log_in(Some(made_up.to_owned()), PASSWORD).await));
        }
        folder.password("another password");
        assert!(waits(log_in(Some(known), "another password").await));
    }

    #[test]
    fn devices_are_known_for_a_time() {
        let now = SystemTime::now();
        let token = device_token("hash", "id", now);
        let day = Duration::from_secs(24 * 3600);
        let known = |hash, token: &str, now| known_device(hash, token, now);
        let last = now + DEVICE_LIFETIME - day;
        assert_eq!(known("hash", &token, last).as_deref(), Some("id"));
        assert_eq!(known("hash", &token, now + DEVICE_LIFETIME + day), None);
        assert_eq!(known("other", &token, now), None);
        // Nobody can make it last longer.
        let (_, rest) = token.split_once('.').unwrap();
        let (_, code) = rest.split_once('.').unwrap();
        assert_eq!(known("hash", &format!("id.99999999999.{code}"), now), None);
        assert_eq!(known("hash", "id.99999999999.", now), None);
    }

    /// Too many open files, for example. Here: a link that leads to itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_disk_logs_nobody_out() {
        let folder = Folder::new();
        let auth = auth(&folder);
        let token = log_in(&auth, PASSWORD).await.unwrap();
        let path = auth.file.path().to_owned();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&path, &path).unwrap();
        assert!(auth.check(&token, Moment::now()).is_some());
        assert!(auth.has_password());
        assert_eq!(log_in(&auth, PASSWORD).await, Err(Refused::Unavailable));
        // Sessions still end, and another password still counts afterwards.
        let mut later = Moment::now();
        later.steady += LIFETIME;
        auth.sweep(later);
        assert!(auth.check(&token, Moment::now()).is_none());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(log_in(&auth, PASSWORD).await, Err(Refused::NoPassword));
    }

    #[test]
    fn waits_grow_and_end() {
        let mut limiter = Limiter::default();
        let client = &Who::Client(ip("192.0.2.1"));
        let mut now = Instant::now();
        for _ in 0..FREE {
            assert_eq!(limiter.attempt(client, now), Ok(()));
        }
        for wait in [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300] {
            let wait = Duration::from_secs(wait);
            assert_eq!(limiter.attempt(client, now), Err(wait));
            now += wait;
            assert_eq!(limiter.attempt(client, now), Ok(()));
        }
        now += FORGET;
        assert_eq!(limiter.attempt(client, now), Ok(()));
        assert_eq!(limiter.attempt(client, now), Ok(()));
        // The right password starts anew, too.
        for _ in 0..FREE - 2 {
            limiter.attempt(client, now).unwrap();
        }
        limiter.success(client);
        assert_eq!(limiter.attempt(client, now), Ok(()));
    }

    #[test]
    fn many_addresses_do_not_help() {
        let mut limiter = Limiter::default();
        let now = Instant::now();
        let who = |text: &str| Who::Client(ip(text));
        // Those of one network, or of this machine, are one client.
        for (a, b) in [("2001:db8::", "2001:db8::ffff:"), ("127.0.0.", "127.0.1.")] {
            for n in 1..=FREE {
                limiter.attempt(&who(&format!("{a}{n}")), now).unwrap();
            }
            assert!(limiter.attempt(&who(&format!("{b}9")), now).is_err());
        }
        assert!(limiter.attempt(&who("::1"), now).is_err());
        assert!(limiter.attempt(&who("::ffff:127.0.0.1"), now).is_err());
        // And all of the network together have a limit, this machine aside.
        let mut limiter = Limiter::default();
        for n in 0..NETWORK.0 {
            limiter.attempt(&who(&format!("192.0.2.{n}")), now).unwrap();
        }
        let other = who("198.51.100.1");
        assert_eq!(limiter.attempt(&other, now), Err(NETWORK.1));
        assert_eq!(limiter.attempt(&who("127.0.0.1"), now), Ok(()));
        assert_eq!(limiter.attempt(&other, now + NETWORK.1), Ok(()));
    }

    #[test]
    fn larger_networks_have_limits_too() {
        let now = Instant::now();
        // Another /64 each time: of one /56, and of one /48.
        for (free, step) in [(FREE_56, 1), (FREE_48, 0x100)] {
            let mut limiter = Limiter::default();
            let mut later = now;
            let who = |n: u32| Who::Client(ip(&format!("2001:db8:1:{:x}::1", n * step)));
            for n in 0..free {
                assert_eq!(limiter.attempt(&who(n), later), Ok(()));
            }
            // Not the limit of all: that one is over by then.
            later += NETWORK.1;
            for n in 0..6 {
                limiter.groups.values_mut().for_each(|a| a.last = later);
                let wait = Duration::from_secs(1 << n);
                assert_eq!(limiter.attempt(&who(free + n), later), Err(wait));
                later += wait;
                assert_eq!(limiter.attempt(&who(free + n), later), Ok(()));
            }
            // Others are not in it, and a right password there does not reset it.
            let other = Who::Client(ip("2001:db8:2::1"));
            assert_eq!(limiter.attempt(&other, later), Ok(()));
            limiter.success(&who(free));
            assert!(limiter.attempt(&who(free + 9), later).is_err());
        }
    }
}
