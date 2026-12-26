// SPDX-License-Identifier: MIT
//! Local IPC between daemon and clients.
//!
//! - Unix (Linux, macOS, BSD): socket **file** in the runtime dir. The directory is created
//!   `0700` and the socket `0600`, so only the owning user can connect. Abstract-namespace
//!   sockets are deliberately not used: they have no permission checks.
//! - Windows: named pipe with an explicit DACL (first-instance + remote clients rejected by
//!   the `interprocess` crate).

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use interprocess::local_socket::tokio::{Listener as IpListener, Stream, prelude::*};
use interprocess::local_socket::{GenericFilePath, GenericNamespaced, ListenerOptions};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::{Paths, Scope};

pub type BoxRead = Box<dyn AsyncRead + Unpin + Send>;
pub type BoxWrite = Box<dyn AsyncWrite + Unpin + Send>;
/// A connection, split into halves.
pub type Conn = (BoxRead, BoxWrite);

/// Who is on the other end of an accepted connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// May use privileged methods: run commands through actions, register as the desktop
    /// agent, change settings marked `requires_privilege`.
    ///
    /// Unix: always (the socket is owner-only). Windows user pipe: always (owner-only DACL).
    /// Windows service pipe: an elevated administrator, LocalSystem, or a process in the
    /// active console session.
    pub privileged: bool,
    /// Windows session id of the client.
    pub session: Option<u32>,
    pub pid: Option<u32>,
}

impl PeerInfo {
    /// The owner of an owner-only endpoint.
    pub fn owner() -> Self {
        Self {
            privileged: true,
            session: None,
            pid: None,
        }
    }
}

/// Where the daemon listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// Unix socket file.
    Path(PathBuf),
    /// Windows named pipe name (without `\\.\pipe\`).
    Pipe(String),
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Endpoint::Path(p) => write!(f, "{}", p.display()),
            Endpoint::Pipe(n) => write!(f, r"\\.\pipe\{n}"),
        }
    }
}

impl Endpoint {
    /// Default endpoint for a scope. `OGM_SOCKET` overrides (path, or `pipe:<name>`).
    pub fn default_for(scope: Scope, paths: &Paths) -> Endpoint {
        if let Some(v) = crate::env::var_os("OGM_SOCKET").and_then(|v| v.into_string().ok()) {
            return Endpoint::parse(&v);
        }
        if cfg!(windows) {
            match scope {
                Scope::System => Endpoint::Pipe("ogm".into()),
                Scope::User => Endpoint::Pipe(format!(
                    "ogm-{}",
                    std::env::var("USERNAME").unwrap_or_else(|_| "user".into())
                )),
            }
        } else {
            Endpoint::Path(paths.runtime_dir.join("ogm.sock"))
        }
    }

    /// Parse `pipe:<name>` / `\\.\pipe\<name>` or a socket path.
    pub fn parse(s: &str) -> Endpoint {
        if let Some(n) = s
            .strip_prefix("pipe:")
            .or_else(|| s.strip_prefix(r"\\.\pipe\"))
        {
            Endpoint::Pipe(n.to_owned())
        } else {
            Endpoint::Path(s.into())
        }
    }
}

/// One direction of a shared stream (`&Stream` implements both `AsyncRead` and `AsyncWrite`).
struct Half(Arc<Stream>);

impl AsyncRead for Half {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut s: &Stream = &self.0;
        Pin::new(&mut s).poll_read(cx, buf)
    }
}

impl AsyncWrite for Half {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut s: &Stream = &self.0;
        Pin::new(&mut s).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut s: &Stream = &self.0;
        Pin::new(&mut s).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut s: &Stream = &self.0;
        Pin::new(&mut s).poll_shutdown(cx)
    }
}

fn split(stream: Stream) -> Conn {
    let stream = Arc::new(stream);
    (Box::new(Half(stream.clone())), Box::new(Half(stream)))
}

/// Connect to a daemon.
pub async fn connect(endpoint: &Endpoint) -> io::Result<Conn> {
    let stream = match endpoint {
        Endpoint::Path(p) => Stream::connect(p.as_path().to_fs_name::<GenericFilePath>()?).await?,
        Endpoint::Pipe(n) => Stream::connect(n.as_str().to_ns_name::<GenericNamespaced>()?).await?,
    };
    Ok(split(stream))
}

pub struct Listener {
    inner: IpListener,
    endpoint: Endpoint,
    scope: Scope,
}

impl Listener {
    pub async fn accept(&self) -> io::Result<(Conn, PeerInfo)> {
        let stream = self.inner.accept().await?;
        let info = peer_info(&stream, self.scope);
        Ok((split(stream), info))
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
}

/// Start listening. Fails with `AddrInUse` if another daemon is already running there.
pub async fn listen(endpoint: &Endpoint, scope: Scope) -> io::Result<Listener> {
    let inner = match endpoint {
        Endpoint::Path(p) => listen_path(p, scope).await?,
        Endpoint::Pipe(n) => listen_pipe(n, scope)?,
    };
    Ok(Listener {
        inner,
        endpoint: endpoint.clone(),
        scope,
    })
}

#[cfg(not(windows))]
fn peer_info(_: &Stream, _: Scope) -> PeerInfo {
    PeerInfo::owner()
}

/// Windows: the session attached to the physical console, if any. Elsewhere `None`.
#[cfg(windows)]
#[allow(unsafe_code)] // Win32 session query
pub fn console_session() -> Option<u32> {
    // SAFETY: no arguments; returns 0xFFFFFFFF when no session is attached to the console.
    let s = unsafe { windows_sys::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId() };
    (s != u32::MAX).then_some(s)
}

#[cfg(not(windows))]
pub fn console_session() -> Option<u32> {
    None
}

#[cfg(windows)]
fn peer_info(stream: &Stream, scope: Scope) -> PeerInfo {
    if scope == Scope::User {
        return PeerInfo::owner();
    }
    #[allow(unreachable_patterns)]
    let pipe = match stream {
        Stream::NamedPipe(p) => p.inner(),
        _ => return PeerInfo::owner(),
    };
    let session = pipe.client_session_id().ok();
    let pid = pipe.client_process_id().ok();
    let in_console = session.is_some() && session == console_session();
    let privileged = in_console || win::client_is_admin(pipe);
    PeerInfo {
        privileged,
        session,
        pid,
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // Win32 impersonation / token checks
mod win {
    use std::os::windows::io::{AsHandle, AsRawHandle};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        CheckTokenMembership, CreateWellKnownSid, RevertToSelf, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        WinBuiltinAdministratorsSid,
    };
    use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

    /// Whether the pipe client runs elevated as an administrator (or as LocalSystem, which
    /// is in the Administrators group). Impersonates the client on this thread briefly.
    pub fn client_is_admin(pipe: &impl AsHandle) -> bool {
        let handle = pipe.as_handle().as_raw_handle() as HANDLE;
        // SAFETY: plain Win32 calls on a valid pipe handle; impersonation is always reverted
        // before returning and the token handle is closed.
        unsafe {
            if ImpersonateNamedPipeClient(handle) == 0 {
                return false;
            }
            let mut token: HANDLE = std::ptr::null_mut();
            let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) != 0;
            RevertToSelf();
            if !opened {
                return false;
            }
            let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
            let mut len = sid.len() as u32;
            let mut member = 0;
            let ok = CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                std::ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut len,
            ) != 0
                && CheckTokenMembership(token, sid.as_mut_ptr().cast(), &mut member) != 0;
            CloseHandle(token);
            ok && member != 0
        }
    }
}

#[cfg(unix)]
async fn listen_path(path: &std::path::Path, scope: Scope) -> io::Result<IpListener> {
    use interprocess::os::unix::local_socket::ListenerOptionsExt;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    if let Some(dir) = path.parent() {
        let mode = match scope {
            Scope::User => 0o700,
            Scope::System => 0o755,
        };
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(dir)?;
        if scope == Scope::User {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let create = || {
        ListenerOptions::new()
            .name(path.to_fs_name::<GenericFilePath>()?)
            .mode(0o600)
            .create_tokio()
    };
    match create() {
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            // Live daemon, or a stale socket file from a crash?
            if connect(&Endpoint::Path(path.to_owned())).await.is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("a daemon is already listening on {}", path.display()),
                ));
            }
            tracing::info!("removing stale socket {}", path.display());
            std::fs::remove_file(path)?;
            create()
        }
        other => other,
    }
}

#[cfg(not(unix))]
async fn listen_path(path: &std::path::Path, _: Scope) -> io::Result<IpListener> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "socket files are not supported on this OS: {}",
            path.display()
        ),
    ))
}

#[cfg(windows)]
fn listen_pipe(name: &str, scope: Scope) -> io::Result<IpListener> {
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;

    // SY = LocalSystem, BA = Administrators, OW = owner (creator), IU = interactive users.
    // GA = all access, GRGW = read + write. `P` = protected (no inherited ACEs).
    let sddl = match scope {
        Scope::User => "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)",
        Scope::System => "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)",
    };
    let sddl = widestring::U16CString::from_str(sddl)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let sd = SecurityDescriptor::deserialize(&sddl)?;
    ListenerOptions::new()
        .name(name.to_ns_name::<GenericNamespaced>()?)
        .security_descriptor(sd)
        .create_tokio()
}

#[cfg(not(windows))]
fn listen_pipe(name: &str, _: Scope) -> io::Result<IpListener> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("named pipes are not supported on this OS: {name}"),
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn unix_socket_roundtrip_and_permissions() {
        let dir = std::env::temp_dir().join(format!("ogm-ipc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ep = Endpoint::Path(dir.join("sub").join("ogm.sock"));
        let listener = listen(&ep, Scope::User).await.unwrap();

        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.join("sub")), 0o700);
        assert_eq!(mode(&dir.join("sub/ogm.sock")), 0o600);

        let server = tokio::spawn(async move {
            let ((mut r, mut w), info) = listener.accept().await.unwrap();
            assert!(info.privileged);
            let mut buf = [0u8; 4];
            r.read_exact(&mut buf).await.unwrap();
            w.write_all(&buf).await.unwrap();
            w.flush().await.unwrap();
            listener
        });
        let (mut r, mut w) = connect(&ep).await.unwrap();
        w.write_all(b"ping").await.unwrap();
        w.flush().await.unwrap();
        let mut buf = [0u8; 4];
        r.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        let listener = server.await.unwrap();

        // Second listener on a live endpoint is refused.
        let err = listen(&ep, Scope::User).await.err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
        drop(listener);

        // Stale socket file (no listener) is reclaimed.
        std::fs::write(dir.join("sub/ogm.sock"), b"").ok();
        let _l = listen(&ep, Scope::User).await.unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parse_endpoint() {
        assert_eq!(Endpoint::parse("pipe:ogm"), Endpoint::Pipe("ogm".into()));
        assert_eq!(Endpoint::parse(r"\\.\pipe\x"), Endpoint::Pipe("x".into()));
        assert_eq!(
            Endpoint::parse("/run/ogm.sock"),
            Endpoint::Path("/run/ogm.sock".into())
        );
    }
}
