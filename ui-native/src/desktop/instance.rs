// SPDX-License-Identifier: MIT
//! One app per user: the first start listens on a socket (Windows: a named pipe) of the user's
//! own, and a later one tells it to show its window and ends.
//!
//! One line of JSON each way: [`Show`], and `true` once it is passed on.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io;
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use ogm_platform::{Endpoint, Listener, Paths, Scope};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use super::Event;

/// A start that does not get an answer in this time gives up.
const ANSWER: Duration = Duration::from_secs(5);
/// Far more than a route needs.
const LONGEST: u64 = 64 << 10;

/// "Come to the front."
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Show {
    /// Where to go, as in the address: `#page=mixer`.
    pub route: Option<String>,
    /// From the program that started the second one: lets the window take the focus.
    pub token: Option<String>,
}

/// Where the app of this user listens. One that uses a daemon of its own (`OGM_SOCKET`, for
/// development) is another app: it must not show the window of the usual one.
pub fn endpoint() -> io::Result<Endpoint> {
    let mut name = "app".to_owned();
    if let Some(daemon) = ogm_platform::env::var_os("OGM_SOCKET") {
        let mut hash = DefaultHasher::new();
        daemon.hash(&mut hash);
        name = format!("app-{:016x}", hash.finish());
    }
    Ok(if cfg!(windows) {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        Endpoint::Pipe(format!("ogm-{name}-{user}"))
    } else {
        let folder = Paths::new(Scope::User)?.runtime_dir;
        Endpoint::Path(folder.join(format!("{name}.sock")))
    })
}

/// Whether this is the first start.
pub enum Start {
    /// Keep it for as long as the app runs.
    First(Instance),
    /// The app that runs was told.
    Second,
}

pub struct Instance {
    _runtime: tokio::runtime::Runtime,
}

/// `show`: what a running app is to do; `None` leaves it as it is.
pub fn start(
    endpoint: &Endpoint,
    show: Option<&Show>,
    events: UnboundedSender<Event>,
) -> io::Result<Start> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("ogm-instance")
        .enable_all()
        .build()?;
    let listener = runtime.block_on(async {
        // Two that start at once can both find nobody; only one of them can listen then.
        let mut tries = 0;
        loop {
            if tell(endpoint, show).await? {
                return Ok(None);
            }
            match ogm_platform::listen(endpoint, Scope::User).await {
                Ok(listener) => return Ok(Some(listener)),
                // Windows says "access denied" when another one made the pipe first.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                    ) && tries < 10 =>
                {
                    tries += 1
                }
                Err(e) => return Err(e),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })?;
    let Some(listener) = listener else {
        return Ok(Start::Second);
    };
    runtime.spawn(serve(listener, events));
    Ok(Start::First(Instance { _runtime: runtime }))
}

/// `false`: no app runs.
async fn tell(endpoint: &Endpoint, show: Option<&Show>) -> io::Result<bool> {
    let Ok((reader, mut writer)) = ogm_platform::connect(endpoint).await else {
        return Ok(false);
    };
    let Some(show) = show else {
        return Ok(true);
    };
    let talk = async {
        let mut line = serde_json::to_string(show)?;
        line.push('\n');
        writer.write_all(line.as_bytes()).await?;
        writer.flush().await?;
        let mut answer = String::new();
        BufReader::new(reader).read_line(&mut answer).await?;
        Ok::<_, io::Error>(answer.trim() == "true")
    };
    match tokio::time::timeout(ANSWER, talk).await {
        Ok(answer) => answer,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the app runs already but does not answer",
        )),
    }
}

async fn serve(listener: Listener, events: UnboundedSender<Event>) {
    loop {
        let (reader, mut writer) = match listener.accept().await {
            Ok((connection, _)) => connection,
            Err(e) => {
                tracing::warn!("a second start could not reach this app: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let events = events.clone();
        tokio::spawn(async move {
            let mut line = String::new();
            let mut reader = BufReader::new(reader.take(LONGEST));
            let read = tokio::time::timeout(ANSWER, reader.read_line(&mut line)).await;
            // One that only looks whether an app runs says nothing.
            if !matches!(read, Ok(Ok(n)) if n > 0) {
                return;
            }
            let Ok(show) = serde_json::from_str(&line) else {
                return;
            };
            let passed_on = events.unbounded_send(Event::Show(show)).is_ok();
            let _ = writer.write_all(format!("{passed_on}\n").as_bytes()).await;
            let _ = writer.flush().await;
        });
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt as _;
    use futures::channel::mpsc::{UnboundedReceiver, unbounded};

    use super::*;

    fn private(name: &str) -> Endpoint {
        let name = format!("ogm-instance-{name}-{}", std::process::id());
        if cfg!(windows) {
            Endpoint::Pipe(name)
        } else {
            Endpoint::Path(std::env::temp_dir().join(name).join("app.sock"))
        }
    }

    fn clean(endpoint: &Endpoint) {
        if let Endpoint::Path(path) = endpoint {
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    fn next(events: &mut UnboundedReceiver<Event>) -> Option<Event> {
        futures::executor::block_on(events.next())
    }

    #[test]
    fn a_second_start_shows_the_first() {
        let at = private("second");
        let (tx, mut rx) = unbounded();
        let Start::First(first) = start(&at, Some(&Show::default()), tx.clone()).unwrap() else {
            panic!("nobody else runs");
        };
        let show = Show {
            route: Some("#page=mixer".into()),
            token: Some("token".into()),
        };
        let second = start(&at, Some(&show), tx.clone()).unwrap();
        assert!(matches!(second, Start::Second));
        assert_eq!(next(&mut rx), Some(Event::Show(show)));

        // Started hidden: the app that runs stays as it is.
        assert!(matches!(
            start(&at, None, tx.clone()).unwrap(),
            Start::Second
        ));
        assert!(rx.try_recv().is_err());

        drop(first);
        assert!(matches!(
            start(&at, Some(&Show::default()), tx).unwrap(),
            Start::First(_)
        ));
        clean(&at);
    }

    #[test]
    fn only_one_of_many_is_first() {
        let at = private("many");
        let (tx, mut rx) = unbounded();
        let starts: Vec<_> = (0..8)
            .map(|_| {
                let (at, tx) = (at.clone(), tx.clone());
                std::thread::spawn(move || start(&at, Some(&Show::default()), tx).unwrap())
            })
            .collect();
        let starts: Vec<_> = starts.into_iter().map(|t| t.join().unwrap()).collect();
        let first = starts.iter().filter(|s| matches!(s, Start::First(_)));
        assert_eq!(first.count(), 1);
        for _ in 0..7 {
            assert_eq!(next(&mut rx), Some(Event::Show(Show::default())));
        }
        clean(&at);
    }
}
