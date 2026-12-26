// SPDX-License-Identifier: MIT
//! `ogm mixer ...`: the audio mixer (docs/MIXER.md of ogm-plugin-mixer), through the calls its plugin answers
//! (`extension.call`, §6 there).

use clap::{Subcommand, ValueEnum};
use ogm_mixer_model::{DEVICE_ID, PLUGIN_ID};
use ogm_plugin_api::{DeviceId, Management, Value};
use ogm_protocol::api::Api;
use ogm_protocol::rpc::RpcError;
use serde_json::json;

use crate::print_json;

type Result<T = ()> = std::result::Result<T, RpcError>;

#[derive(Subcommand)]
pub enum MixerCmd {
    /// Whether it runs, its channels with what plays into them, and what is wrong.
    Status,
    /// The channels: volume, mute and the devices they play on.
    Channels,
    /// Set a channel's volume in percent, or change it: `ogm mixer volume game +5`.
    Volume {
        /// Id or name of the channel.
        channel: String,
        /// 0 to 100, +n or -n.
        #[arg(allow_hyphen_values = true, value_parser = parse_volume)]
        volume: Volume,
    },
    /// Mute a channel (or not).
    Mute {
        channel: String,
        #[arg(value_enum, default_value_t = Switch::Toggle)]
        state: Switch,
    },
    /// Send a program to a channel, now and from now on.
    Assign {
        /// As `ogm mixer status` shows it, or the name of an executable.
        program: String,
        channel: String,
    },
    /// Turn the mixer on (manages its device).
    On,
    /// Turn the mixer off. Its channels are kept for the next time.
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Volume {
    To(u8),
    By(i16),
}

impl Volume {
    /// Applied to a fader (0–1).
    fn apply(self, now: f64) -> f64 {
        let percent = match self {
            Self::To(percent) => f64::from(percent),
            Self::By(step) => now * 100.0 + f64::from(step),
        };
        (percent / 100.0).clamp(0.0, 1.0)
    }
}

fn parse_volume(s: &str) -> std::result::Result<Volume, String> {
    let error = || format!("`{s}` is not 0 to 100, +n or -n");
    let volume = if s.starts_with(['+', '-']) {
        Volume::By(s.parse().map_err(|_| error())?)
    } else {
        Volume::To(s.parse().map_err(|_| error())?)
    };
    match volume {
        Volume::To(101..) => Err(error()),
        volume => Ok(volume),
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Switch {
    On,
    Off,
    Toggle,
}

async fn call(api: &dyn Api, method: &str, params: Value) -> Result<Value> {
    api.extension_call(PLUGIN_ID, method, params).await
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn percent(channel: &Value) -> f64 {
    (channel["volume"].as_f64().unwrap_or_default() * 100.0).round()
}

/// The channel with this id or, if there is none, this name.
fn find<'a>(document: &'a Value, wanted: &str) -> Result<&'a Value> {
    let channels = list(&document["channels"]);
    let same_name = |c: &&Value| text(&c["name"]).eq_ignore_ascii_case(wanted);
    let by_id = channels.iter().find(|c| text(&c["id"]) == wanted);
    by_id
        .or_else(|| channels.iter().find(same_name))
        .ok_or_else(|| {
            let ids: Vec<&str> = channels.iter().map(|c| text(&c["id"])).collect();
            let ids = ids.join(", ");
            RpcError::invalid_params(format!("no channel `{wanted}` (there are: {ids})"))
        })
}

/// `50%`, `50% muted`.
fn level(channel: &Value) -> String {
    let muted = channel["mute"].as_bool() == Some(true);
    format!("{}%{}", percent(channel), if muted { " muted" } else { "" })
}

fn show_channels(document: &Value) {
    for channel in list(&document["channels"]) {
        let input = text(&channel["direction"]) == "input";
        out!(
            "{:<14} {:<20} {:<11} {}",
            text(&channel["id"]),
            text(&channel["name"]),
            level(channel),
            if input { "input" } else { "output" }
        );
        for route in list(&channel["routes"]) {
            let label = match text(&route["label"]) {
                "" => text(&route["device"]),
                label => label,
            };
            let off = route["enabled"].as_bool() == Some(false);
            out!(
                "{:<14} {} {label} {}%{}",
                "",
                if input { "<-" } else { "->" },
                percent(route),
                if off { " (off)" } else { "" }
            );
        }
    }
}

/// A name for a stream's program.
fn program(stream: &Value) -> &str {
    let names = ["binary", "app", "flatpak", "steam_app"].map(|key| text(&stream[key]));
    names.into_iter().find(|n| !n.is_empty()).unwrap_or("?")
}

fn show_status(status: &Value, document: Option<&Value>) {
    let on = status["on"].as_bool() == Some(true);
    out!("mixer:    {}", if on { "on" } else { "off" });
    if on {
        let server = status["probe"]["server"].as_str();
        out!("server:   {}", server.unwrap_or("not connected"));
    }
    if let Some(document) = document {
        out!("");
        show_channels(document);
    }
    let streams = list(&status["streams"]);
    if !streams.is_empty() {
        out!("\nPrograms");
    }
    for stream in streams {
        let channel = stream["channel"].as_str().unwrap_or("(no channel)");
        let rule = if stream["rule"].is_u64() {
            " (rule)"
        } else {
            ""
        };
        out!("  {:<28} {channel}{rule}", program(stream));
    }
    for error in list(&status["errors"]) {
        out!("\nproblem: {}", text(error));
    }
}

pub async fn run(api: &dyn Api, cmd: &MixerCmd, json: bool) -> Result {
    match cmd {
        MixerCmd::Status => {
            let status = call(api, "status", Value::Null).await?;
            if json {
                print_json(&status);
            } else {
                // Not there if the file is broken, which is among the status' errors.
                let snapshot = call(api, "get", Value::Null).await.ok();
                show_status(&status, snapshot.as_ref().map(|s| &s["document"]));
            }
        }
        MixerCmd::Channels => {
            let snapshot = call(api, "get", Value::Null).await?;
            if json {
                print_json(&snapshot["document"]["channels"]);
            } else {
                show_channels(&snapshot["document"]);
            }
        }
        MixerCmd::Volume { channel, volume } => {
            change(api, channel, json, |channel| {
                let now = channel["volume"].as_f64().unwrap_or_default();
                ("volume", json!(volume.apply(now)))
            })
            .await?;
        }
        MixerCmd::Mute { channel, state } => {
            change(api, channel, json, |channel| {
                let muted = channel["mute"].as_bool() == Some(true);
                let mute = match state {
                    Switch::On => true,
                    Switch::Off => false,
                    Switch::Toggle => !muted,
                };
                ("mute", json!(mute))
            })
            .await?;
        }
        MixerCmd::Assign {
            program: wanted,
            channel,
        } => {
            let snapshot = call(api, "get", Value::Null).await?;
            let channel = find(&snapshot["document"], channel)?;
            let status = call(api, "status", Value::Null).await?;
            // For a program that runs, the mixer knows what is best to recognise it by.
            let known = list(&status["streams"]).iter().find(|stream| {
                stream["direction"] == channel["direction"]
                    && ["binary", "app", "flatpak", "steam_app"]
                        .iter()
                        .any(|key| text(&stream[*key]).eq_ignore_ascii_case(wanted))
            });
            let mut params = match known {
                Some(stream) => json!({ "stream": stream["id"] }),
                None => json!({ "binary": wanted }),
            };
            params["channel"] = channel["id"].clone();
            params["remember"] = json!(true);
            let result = call(api, "assign", params).await?;
            if json {
                print_json(&result);
            } else {
                out!("{wanted}: {}", text(&channel["id"]));
            }
        }
        MixerCmd::On | MixerCmd::Off => {
            let on = matches!(cmd, MixerCmd::On);
            let management = match on {
                true => Management::Managed,
                false => Management::Unmanaged,
            };
            let device = DeviceId::from_raw(DEVICE_ID);
            let changed = api.set_management(&device, management).await;
            let summary = changed.map_err(|e| match e.code {
                RpcError::UNKNOWN_DEVICE => RpcError::new(
                    e.code,
                    "there is no audio mixer: its plugin is not loaded (it exists for Linux only)",
                ),
                _ => e,
            })?;
            if json {
                print_json(&summary);
            }
            if let (true, Some(e)) = (on, &summary.error) {
                let message = format!("the mixer did not start: {e}");
                return Err(RpcError::new(RpcError::PLUGIN, message));
            }
            if !json {
                out!("mixer {}", if on { "on" } else { "off" });
            }
        }
    }
    Ok(())
}

/// Sets one value of a channel, computed from what the channel is now, and shows it.
async fn change(
    api: &dyn Api,
    channel: &str,
    json: bool,
    value: impl Fn(&Value) -> (&'static str, Value),
) -> Result {
    let snapshot = call(api, "get", Value::Null).await?;
    let mut channel = find(&snapshot["document"], channel)?.clone();
    let (key, value) = value(&channel);
    let op = json!({ "op": key, "channel": channel["id"], "value": value });
    let result = call(api, "patch", json!({ "ops": [op] })).await?;
    channel[key] = value;
    if json {
        print_json(&json!({
            "channel": channel["id"],
            "volume": channel["volume"],
            "mute": channel["mute"],
            "revision": result["revision"],
        }));
    } else {
        out!("{}: {}", text(&channel["id"]), level(&channel));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ogm_core::{Core, CoreOptions, CoreParts};
    use ogm_mixer_model::backend::{Probe, Stream};
    use ogm_mixer_model::model::{
        Assign, Direction, Document, Op, Program, Rule, Snapshot, Status, StreamStatus,
    };
    use ogm_mixer_model::rules;
    use ogm_platform::Paths;
    use ogm_plugin_api::schema::DeviceClass;
    use ogm_plugin_api::{
        API_VERSION, ApplyReport, Connection, Device, DeviceContext, DeviceDescriptor, DeviceInfo,
        Platform, Plugin, PluginContext, PluginError, PluginKind, PluginManifest, Values,
        async_trait,
    };
    use ogm_plugin_host::PluginHost;
    use ogm_protocol::actions::{ActionProvider, ActionType, Attached};

    use super::*;

    #[test]
    fn volumes() {
        assert_eq!(parse_volume("40"), Ok(Volume::To(40)));
        assert_eq!(parse_volume("+5"), Ok(Volume::By(5)));
        assert_eq!(parse_volume("-5"), Ok(Volume::By(-5)));
        for wrong in ["101", "", "+", "loud", "1.5", "+-3"] {
            assert!(parse_volume(wrong).is_err(), "{wrong}");
        }
        assert_eq!(Volume::To(40).apply(0.9), 0.4);
        assert_eq!(Volume::By(20).apply(0.9), 1.0);
        assert_eq!(Volume::By(-95).apply(0.9), 0.0);
        assert_eq!((Volume::By(5).apply(0.5) * 100.0).round(), 55.0);
    }

    #[test]
    fn arguments() {
        use clap::Parser;
        for line in [
            "ogm mixer volume game -5",
            "ogm mixer volume game 30 --json",
            "ogm mixer mute game",
            "ogm mixer mute game off",
            "ogm mixer assign firefox media",
        ] {
            crate::Cli::try_parse_from(line.split(' '))
                .map_err(|e| panic!("{line}: {e}"))
                .ok();
        }
        assert!(crate::Cli::try_parse_from("ogm mixer volume game 200".split(' ')).is_err());
    }

    /// Stands in for the mixer plugin, which is in another repository: its document and types,
    /// without an audio server. The calls answer as docs/MIXER.md of ogm-plugin-mixer §6 there says.
    #[derive(Default)]
    struct Mixer {
        /// `Some` while it is on.
        on: Mutex<Option<()>>,
        document: Mutex<Document>,
        revision: Mutex<u64>,
        streams: Mutex<Vec<Stream>>,
    }

    impl Mixer {
        fn is_on(&self) -> bool {
            self.on.lock().unwrap().is_some()
        }

        fn changed(&self) -> Value {
            let mut revision = self.revision.lock().unwrap();
            *revision += 1;
            json!({ "revision": *revision })
        }

        fn status(&self) -> Status {
            let document = self.document.lock().unwrap();
            let stream = |s: &Stream| {
                let choice = rules::choose(&document, s);
                StreamStatus {
                    id: s.id,
                    pid: s.pid,
                    program: s.program.clone(),
                    direction: s.direction,
                    channel: choice.as_ref().map(|c| c.channel.to_owned()),
                    rule: choice.and_then(|c| c.rule),
                }
            };
            let streams = self.streams.lock().unwrap();
            Status {
                on: self.is_on(),
                probe: Probe::default(),
                streams: streams.iter().map(stream).collect(),
                ..Status::default()
            }
        }
    }

    /// Both halves of the plugin.
    struct Half(Arc<Mixer>);

    #[async_trait]
    impl ActionProvider for Half {
        fn id(&self) -> &str {
            PLUGIN_ID
        }

        async fn types(&self) -> Vec<ActionType> {
            Vec::new()
        }

        async fn attached(&self, _: Attached) {}

        async fn detached(&self, _: &str) {}

        async fn call(&self, method: &str, params: Value) -> std::result::Result<Value, String> {
            let mixer = &self.0;
            let invalid = |e: serde_json::Error| format!("invalid: {e}");
            if !mixer.is_on() && matches!(method, "patch" | "assign") {
                return Err("off: the mixer is off".into());
            }
            match method {
                "status" => Ok(json!(mixer.status())),
                "get" => Ok(json!(Snapshot {
                    document: mixer.document.lock().unwrap().clone(),
                    revision: *mixer.revision.lock().unwrap(),
                })),
                "patch" => {
                    let ops: Vec<Op> =
                        serde_json::from_value(params["ops"].clone()).map_err(invalid)?;
                    for op in &ops {
                        mixer.document.lock().unwrap().apply(op)?;
                    }
                    Ok(mixer.changed())
                }
                "assign" => {
                    let assign: Assign = serde_json::from_value(params).map_err(invalid)?;
                    assert!(assign.remember);
                    let streams = mixer.streams.lock().unwrap();
                    let known = streams.iter().find(|s| Some(s.id) == assign.stream);
                    let program = known.map_or(assign.program, |s| s.program.clone());
                    mixer.document.lock().unwrap().rules.push(Rule {
                        channel: assign.channel,
                        program,
                    });
                    Ok(mixer.changed())
                }
                other => Err(format!("unsupported: unknown method `{other}`")),
            }
        }
    }

    #[async_trait]
    impl Plugin for Half {
        fn manifest(&self) -> PluginManifest {
            PluginManifest {
                id: PLUGIN_ID.into(),
                name: "Audio mixer".into(),
                version: "0.0.0".into(),
                license: "MIT".into(),
                description: String::new(),
                platforms: vec![Platform::Linux, Platform::Windows],
                usb_ids: vec![],
                api_version: API_VERSION,
                kinds: vec![PluginKind::Driver, PluginKind::Actions],
            }
        }

        async fn discover(&self, _: &PluginContext) -> ogm_plugin_api::Result<Vec<DeviceInfo>> {
            Ok(vec![DeviceInfo {
                id: DeviceId::from_raw(DEVICE_ID),
                plugin: PLUGIN_ID.into(),
                model: "mixer".into(),
                name: "Audio mixer".into(),
                vendor: "OGM".into(),
                class: DeviceClass::Other,
                serial: None,
                connection: Connection::Virtual,
            }])
        }

        async fn open(
            &self,
            info: &DeviceInfo,
            _: DeviceContext,
        ) -> ogm_plugin_api::Result<Box<dyn Device>> {
            *self.0.on.lock().unwrap() = Some(());
            Ok(Box::new(Running(info.clone(), self.0.clone())))
        }
    }

    /// The device: the mixer is on while this exists.
    struct Running(DeviceInfo, Arc<Mixer>);

    impl Drop for Running {
        fn drop(&mut self) {
            *self.1.on.lock().unwrap() = None;
        }
    }

    #[async_trait]
    impl Device for Running {
        fn info(&self) -> &DeviceInfo {
            &self.0
        }

        fn descriptor(&self) -> DeviceDescriptor {
            DeviceDescriptor::default()
        }

        async fn get(&self, _: &[String]) -> ogm_plugin_api::Result<Values> {
            Ok(Values::new())
        }

        async fn apply(&self, _: &Values) -> ogm_plugin_api::Result<ApplyReport> {
            Ok(ApplyReport::default())
        }

        async fn read_state(&self) -> ogm_plugin_api::Result<Values> {
            Ok(Values::new())
        }

        async fn invoke(&self, action: &str, _: Value) -> ogm_plugin_api::Result<Value> {
            Err(PluginError::UnknownAction(action.into()))
        }
    }

    const DOCUMENT: &str = r#"
version = 1
default_output = "media"
[[channels]]
id = "game"
name = "Game"
[[channels]]
id = "chat"
name = "Chat"
[[channels]]
id = "media"
name = "Media"
"#;

    /// The commands against a core with a mixer.
    #[tokio::test]
    async fn commands() {
        let base = std::env::temp_dir().join(format!("ogm-cli-mixer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = Paths {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            runtime_dir: base.join("run"),
        };
        let mixer = Arc::new(Mixer::default());
        *mixer.document.lock().unwrap() = Document::from_toml(DOCUMENT).unwrap();
        let mut host = PluginHost::new();
        host.register(Arc::new(Half(mixer.clone()))).unwrap();
        let options = CoreOptions {
            paths,
            mode: "test".into(),
        };
        let parts = CoreParts {
            providers: vec![Arc::new(Half(mixer.clone()))],
            ..CoreParts::default()
        };
        let core = Core::with_parts(host, options, parts);
        assert_eq!(core.start().await, Vec::<String>::new());
        let api: &dyn Api = core.as_ref();
        let run = |cmd: MixerCmd, json: bool| async move { run(api, &cmd, json).await };
        let volume = |channel: &str, volume| MixerCmd::Volume {
            channel: channel.into(),
            volume,
        };
        let assign = |channel: &str| MixerCmd::Assign {
            program: "Firefox".into(),
            channel: channel.into(),
        };

        // Off, and never on before.
        run(MixerCmd::Status, false).await.unwrap();
        run(MixerCmd::Channels, true).await.unwrap();
        let error = run(volume("game", Volume::To(50)), false)
            .await
            .unwrap_err();
        assert!(error.message.starts_with("off: "), "{error}");

        run(MixerCmd::On, false).await.unwrap();
        run(volume("game", Volume::To(50)), false).await.unwrap();
        run(volume("Game", Volume::By(-10)), true).await.unwrap();
        let mute = MixerCmd::Mute {
            channel: "chat".into(),
            state: Switch::Toggle,
        };
        run(mute, false).await.unwrap();
        let error = run(volume("nope", Volume::To(1)), false).await.unwrap_err();
        assert!(error.message.contains("game, chat"), "{error}");

        mixer.streams.lock().unwrap().push(Stream {
            id: 7,
            direction: Direction::Output,
            node_name: "Firefox".into(),
            program: Program {
                binary: Some("firefox".into()),
                ..Program::default()
            },
            pid: None,
            target: None,
            monitor: false,
            link_group: false,
            capture_sink: false,
        });
        let status = call(api, "status", Value::Null).await.unwrap();
        assert_eq!(status["streams"][0]["channel"], "media", "{status}");
        run(assign("chat"), false).await.unwrap();
        run(MixerCmd::Status, false).await.unwrap();
        let status = call(api, "status", Value::Null).await.unwrap();
        assert_eq!(status["streams"][0]["channel"], "chat", "{status}");

        run(MixerCmd::Off, false).await.unwrap();
        assert!(!mixer.is_on());
        let document = call(api, "get", Value::Null).await.unwrap()["document"].take();
        assert_eq!(percent(find(&document, "game").unwrap()), 40.0);
        assert_eq!(find(&document, "chat").unwrap()["mute"], true);
        let rule = json!([{ "channel": "chat", "binary": "firefox" }]);
        assert_eq!(document["rules"], rule);
        let error = run(assign("chat"), false).await.unwrap_err();
        assert!(error.message.starts_with("off: "), "{error}");

        core.shutdown(Duration::from_secs(5)).await;
        std::fs::remove_dir_all(&base).ok();
    }
}
