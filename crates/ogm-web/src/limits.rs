// SPDX-License-Identifier: MIT
//! What clients without a session can hold on to: connections and files on their way.

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Sleep;

/// Files that are being sent. Fewer than there are connections, so that whoever fetches files
/// and does not read them leaves room for logins and the API.
const MAX_FILES: usize = 128;
/// A browser opens about six connections.
const MAX_FILES_OF_CLIENT: usize = 32;

#[derive(Default)]
pub(crate) struct Files(Mutex<HashMap<IpAddr, usize>>);

/// One file on its way.
pub(crate) struct FileSlot {
    files: Arc<Files>,
    client: IpAddr,
}

impl Files {
    /// `client` stands for all addresses that count as one.
    pub(crate) fn slot(self: &Arc<Self>, client: IpAddr) -> Option<FileSlot> {
        let mut clients = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let all: usize = clients.values().sum();
        let own = clients.get(&client).copied().unwrap_or_default();
        if all >= MAX_FILES || own >= MAX_FILES_OF_CLIENT {
            return None;
        }
        clients.insert(client, own + 1);
        Some(FileSlot {
            files: self.clone(),
            client,
        })
    }
}

impl Drop for FileSlot {
    fn drop(&mut self) {
        let mut clients = self.files.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = clients.get_mut(&self.client) {
            *count -= 1;
            if *count == 0 {
                clients.remove(&self.client);
            }
        }
    }
}

/// A body that keeps its slot until it is sent or given up.
struct Held {
    body: Body,
    _slot: FileSlot,
}

pub(crate) fn hold(body: Body, slot: FileSlot) -> Body {
    Body::new(Held { body, _slot: slot })
}

impl HttpBody for Held {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// A connection that fails when the other end takes nothing for a time.
pub(crate) struct Timed<S> {
    stream: S,
    limit: Duration,
    /// Runs while a write waits.
    waiting: Option<Pin<Box<Sleep>>>,
}

impl<S> Timed<S> {
    pub(crate) fn new(stream: S, limit: Duration) -> Self {
        Self {
            stream,
            limit,
            waiting: None,
        }
    }

    fn timed<T>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if result.is_ready() {
            self.waiting = None;
            return result;
        }
        let limit = self.limit;
        let waiting = (self.waiting).get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        waiting
            .as_mut()
            .poll(cx)
            .map(|()| Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Timed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Timed<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write(cx, buf);
        self.timed(cx, result)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        self.timed(cx, result)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.stream).poll_shutdown(cx);
        self.timed(cx, result)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    #[test]
    fn slots_are_shared_out() {
        let files = Arc::new(Files::default());
        let ip = |n: u8| IpAddr::from([192, 0, 2, n]);
        let mut taken = Vec::new();
        for client in 0..4 {
            for _ in 0..MAX_FILES_OF_CLIENT {
                taken.push(files.slot(ip(client)).unwrap());
            }
            assert!(files.slot(ip(client)).is_none());
        }
        // All of them together, too.
        assert!(files.slot(ip(9)).is_none());
        taken.pop();
        assert!(files.slot(ip(9)).is_some());
        taken.clear();
        assert!(files.0.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn who_does_not_read_is_dropped() {
        let limit = Duration::from_secs(20);
        let (stream, mut other) = tokio::io::duplex(8);
        let mut stream = Timed::new(stream, limit);
        // Slowly is fine: each write has the whole time.
        let read = tokio::spawn(async move {
            for _ in 0..4 {
                tokio::time::sleep(limit * 3 / 4).await;
                other.read_exact(&mut [0; 8]).await.unwrap();
            }
            other
        });
        stream.write_all(&[0; 40]).await.unwrap();
        let _other = read.await.unwrap();
        let e = stream.write_all(&[0; 8]).await.unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }
}
