// SPDX-License-Identifier: MIT
//! Media players on Linux (MPRIS on the session bus): what plays, its cover, and control.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::Duration;

use base64::Engine;
use ogm_protocol::desktop::NowPlaying;
use zbus::zvariant::{OwnedValue, Value};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// Longest wait for one player: a hung one must not hold up the others for long.
const TIMEOUT: Duration = Duration::from_millis(700);
/// Largest cover read.
const MAX_ART: u64 = 4 * 1024 * 1024;

type Properties = HashMap<String, OwnedValue>;

#[derive(Default)]
pub struct Players {
    bus: tokio::sync::Mutex<Option<zbus::Connection>>,
}

impl Players {
    async fn bus(&self) -> Result<zbus::Connection, String> {
        let mut bus = self.bus.lock().await;
        if let Some(b) = &*bus {
            return Ok(b.clone());
        }
        let new = zbus::Connection::session()
            .await
            .map_err(|e| format!("no session bus: {e}"))?;
        Ok(bus.insert(new).clone())
    }

    /// The bus name and properties of the player to show: one that plays, else a paused
    /// one. `filter`: only players whose name contains it.
    async fn pick(&self, filter: &str) -> Result<Option<(String, Properties)>, String> {
        let bus = self.bus().await?;
        let listed = async {
            let dbus = zbus::fdo::DBusProxy::new(&bus).await?;
            dbus.list_names().await
        }
        .await;
        let names = match listed {
            Ok(n) => n,
            Err(e) => {
                // The connection broke: a new one next time.
                *self.bus.lock().await = None;
                return Err(e.to_string());
            }
        };
        let filter = filter.trim().to_lowercase();
        let mut best: Option<(u8, String, Properties)> = None;
        for name in names.iter().map(|n| n.as_str()) {
            let Some(player) = name.strip_prefix(PREFIX) else {
                continue;
            };
            // playerctld repeats another player.
            if player == "playerctld" || !player.to_lowercase().contains(&filter) {
                continue;
            }
            let Some(p) = properties(&bus, name).await else {
                continue;
            };
            let rank = match text(&p, "PlaybackStatus").as_str() {
                "Playing" => 2,
                "Paused" => 1,
                _ => 0,
            };
            if best.as_ref().is_none_or(|(r, ..)| rank > *r) {
                best = Some((rank, name.to_owned(), p));
            }
        }
        Ok(best.map(|(_, name, p)| (name, p)))
    }

    pub async fn now_playing(&self, filter: &str) -> Result<Option<NowPlaying>, String> {
        Ok(self.pick(filter).await?.map(|(name, p)| {
            let meta = metadata(&p);
            NowPlaying {
                player: name.trim_start_matches(PREFIX).to_owned(),
                title: text(&meta, "xesam:title"),
                artist: list(&meta, "xesam:artist").join(", "),
                playing: text(&p, "PlaybackStatus") == "Playing",
                art: art_key(text(&meta, "mpris:artUrl")),
            }
        }))
    }

    /// The cover of what now plays, as a `data:` URI; `""` if there is none.
    pub async fn art(&self, filter: &str) -> Result<String, String> {
        let Some((_, p)) = self.pick(filter).await? else {
            return Ok(String::new());
        };
        let url = text(&metadata(&p), "mpris:artUrl");
        let art = tokio::task::spawn_blocking(move || load(&url)).await;
        Ok(art.ok().flatten().unwrap_or_default())
    }

    pub async fn control(&self, filter: &str, command: &str) -> Result<(), String> {
        let method = match command {
            "play_pause" => "PlayPause",
            "next" => "Next",
            "previous" => "Previous",
            "stop" => "Stop",
            other => return Err(format!("unknown player command `{other}`")),
        };
        let Some((name, _)) = self.pick(filter).await? else {
            return Err("no media player is open".into());
        };
        let bus = self.bus().await?;
        let call = bus.call_method(Some(name.as_str()), PATH, Some(PLAYER), method, &());
        tokio::time::timeout(TIMEOUT, call)
            .await
            .map_err(|_| "the media player does not answer".to_owned())?
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// The address of the cover; one that is the picture itself is long: its hash instead.
fn art_key(url: String) -> String {
    if !url.starts_with("data:") {
        return url;
    }
    let mut h = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&url, &mut h);
    format!("data:{:x}", std::hash::Hasher::finish(&h))
}

async fn properties(bus: &zbus::Connection, name: &str) -> Option<Properties> {
    let call = bus.call_method(
        Some(name),
        PATH,
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &(PLAYER,),
    );
    let reply = tokio::time::timeout(TIMEOUT, call).await.ok()?.ok()?;
    reply.body().deserialize().ok()
}

fn metadata(p: &Properties) -> Properties {
    p.get("Metadata")
        .and_then(|m| Properties::try_from(m.try_clone().ok()?).ok())
        .unwrap_or_default()
}

fn text(p: &Properties, key: &str) -> String {
    p.get(key)
        .and_then(|v| v.downcast_ref::<String>().ok())
        .unwrap_or_default()
}

/// A list of strings; some players send one string.
fn list(p: &Properties, key: &str) -> Vec<String> {
    match p.get(key).map(|v| &**v) {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.downcast_ref::<String>().ok())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Some(text(p, key))
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect(),
    }
}

/// Read a cover: a file, a web address (Spotify) or a `data:` URI. Blocking.
fn load(url: &str) -> Option<String> {
    if url.starts_with("data:image/") {
        return Some(url.to_owned());
    }
    let bytes = if let Some(path) = url.strip_prefix("file://") {
        let path = percent_decode(path);
        if std::fs::metadata(&path).ok()?.len() > MAX_ART {
            return None;
        }
        std::fs::read(path).ok()?
    } else if url.starts_with("https://") || url.starts_with("http://") {
        // curl is on practically every desktop, and spares a TLS stack here. Without it
        // there is no cover.
        let out = Command::new("curl")
            .args(["--silent", "--fail", "--location", "--max-time", "5"])
            .args(["--proto", "=http,https", "--proto-redir", "=http,https"])
            .args(["--max-filesize", &MAX_ART.to_string(), "--url", url])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        out.stdout
    } else {
        return None;
    };
    let mime = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'R', b'I', b'F', b'F', ..] => "image/webp",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        _ => return None,
    };
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{data}"))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn covers_from_files() {
        assert_eq!(percent_decode("/a%20b%C3%A4%zz%"), "/a bä%zz%");
        let f = std::env::temp_dir().join(format!("ogm art {}.png", std::process::id()));
        std::fs::write(&f, b"\x89PNG....").unwrap();
        let url = format!("file://{}", f.display()).replace(' ', "%20");
        assert!(load(&url).unwrap().starts_with("data:image/png;base64,"));
        // Not a picture: never sent.
        std::fs::write(&f, b"secret").unwrap();
        assert_eq!(load(&url), None);
        std::fs::remove_file(&f).unwrap();
        assert_eq!(load("ftp://example.org/a.png"), None);
    }

    struct Fake {
        status: &'static str,
        title: &'static str,
        calls: Arc<Mutex<Vec<&'static str>>>,
    }

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl Fake {
        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.status.into()
        }
        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, Value<'static>> {
            HashMap::from([
                ("xesam:title".into(), Value::from(self.title)),
                ("xesam:artist".into(), Value::from(vec!["A", "B"])),
            ])
        }
        fn play_pause(&self) {
            self.calls.lock().unwrap().push("play_pause");
        }
    }

    /// `dbus-run-session -- cargo test -p ogm-desktop -- --ignored`
    #[tokio::test]
    #[ignore = "needs a session bus without media players"]
    async fn follows_players() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut buses = Vec::new();
        let players = Players::default();
        assert_eq!(players.now_playing("").await.unwrap(), None);
        for (name, status, title) in [("one", "Paused", "Old"), ("two.i1", "Playing", "New")] {
            let fake = Fake {
                status,
                title,
                calls: calls.clone(),
            };
            let bus = zbus::connection::Builder::session()
                .unwrap()
                .name(format!("{PREFIX}{name}"))
                .unwrap()
                .serve_at(PATH, fake)
                .unwrap()
                .build()
                .await
                .unwrap();
            buses.push(bus);
        }
        // The one that plays, unless another is asked for.
        let now = players.now_playing("").await.unwrap().unwrap();
        assert_eq!((now.title.as_str(), now.artist.as_str()), ("New", "A, B"));
        assert!(now.playing);
        let now = players.now_playing("ONE").await.unwrap().unwrap();
        assert_eq!((now.title.as_str(), now.playing), ("Old", false));
        players.control("", "play_pause").await.unwrap();
        assert_eq!(*calls.lock().unwrap(), ["play_pause"]);
        assert!(players.control("three", "next").await.is_err());
    }
}
