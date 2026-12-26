// SPDX-License-Identifier: MIT
//! The built-in actions driven through their provider interface, with a fake router sink,
//! client API and desktop.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use base64::Engine;
use common::*;
use ogm_plugin_actions::{BuiltinActions, manifest};
use ogm_plugin_api::{Event, PluginInit};
use ogm_plugin_sdk::actions::{
    ActionProvider, ActionsDocument, AppRef, AppState, Button, Control, Delivery, DesktopAction,
    DevicePages, ExtensionInit, LightCaps, LightValue, NowPlaying, PlayerCommand, PortRef, Pulse,
    ScreenCaps, autolink,
};
use ogm_plugin_sdk::schema::Rgba;
use ogm_render as render;
use serde_json::json;

async fn provider(world: &World) -> BuiltinActions {
    let p = BuiltinActions::new(&ExtensionInit {
        init: PluginInit::default(),
        desktop: world.desktop.clone(),
    });
    p.start(world.host.clone()).await;
    p
}

fn pulse(instance: &str, port: PortRef, attachment: &str, count: u32) -> Pulse {
    Pulse {
        instance: instance.into(),
        port,
        attachment: attachment.into(),
        gesture: "press".into(),
        count,
    }
}

const GREEN: LightValue = LightValue::Color(Rgba {
    r: 0,
    g: 200,
    b: 60,
    a: 255,
});

#[tokio::test(flavor = "multi_thread")]
async fn types_are_valid_and_complete() {
    let w = World::new();
    let p = provider(&w).await;
    assert_eq!(p.id(), manifest().id);
    let types = p.types().await;
    let ids: Vec<&str> = types.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "keys",
            "text",
            "media",
            "command",
            "url",
            "session",
            "open_app",
            "sequence",
            "toggle",
            "now_playing",
            "clock",
            "timer",
            "counter",
            "device_value",
            "system_monitor",
            "page",
            "device_set",
            "device_action",
            "display",
            "multi"
        ]
    );
    for t in &types {
        assert!(t.check().is_empty(), "{}: {:?}", t.id, t.check());
        assert!(t.settings.is_some(), "{} has settings", t.id);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_action_draws_runs_and_flashes() {
    let w = World::new();
    let p = provider(&w).await;
    p.attached(attached(
        "keys_1",
        "keys",
        json!({"keys": "ctrl+c", "label": "Copy", "color": "#2050ff"}),
        vec![
            input("in", PortRef::new("run"), "3", Delivery::Pulse),
            screen("big", PortRef::new("face"), "3", ScreenCaps::new(96, 96)),
            light("st", PortRef::new("status"), "3", LightCaps::Rgb),
        ],
    ))
    .await;
    wait_for("face drawn", || !w.sink.draws("big").is_empty()).await;
    assert_eq!(size_of(&w.sink.draws("big")[0]), (96, 96));

    p.pulse(pulse("keys_1", PortRef::new("run"), "in", 1)).await;
    assert_eq!(
        *w.desktop.done.lock().unwrap(),
        [DesktopAction::Keys("ctrl+c".into())]
    );
    // Green, then released.
    wait_for("light released", || w.sink.lights("st").len() == 2).await;
    assert_eq!(w.sink.lights("st"), [Some(GREEN), None]);

    // A failure flashes red; a dial turned twice runs twice.
    w.desktop.fail.store(true, Ordering::SeqCst);
    p.pulse(pulse("keys_1", PortRef::new("run"), "in", 1)).await;
    let red = Some(LightValue::Color(Rgba::rgb(230, 20, 20)));
    assert_eq!(w.sink.lights("st")[2], red);
    w.desktop.fail.store(false, Ordering::SeqCst);
    p.pulse(pulse("keys_1", PortRef::new("run"), "in", 2)).await;
    assert_eq!(w.desktop.done.lock().unwrap().len(), 4);

    // Media and text take their own settings.
    p.attached(attached(
        "media_1",
        "media",
        json!({"key": "mute"}),
        vec![input("m", PortRef::new("run"), "4", Delivery::Pulse)],
    ))
    .await;
    p.pulse(pulse("media_1", PortRef::new("run"), "m", 1)).await;
    assert_eq!(
        w.desktop.done.lock().unwrap().last(),
        Some(&DesktopAction::Media("mute".into()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn faces_are_drawn_per_size_once() {
    let w = World::new();
    let p = provider(&w).await;
    let atts = |both: bool| {
        let mut v = vec![screen(
            "strip",
            PortRef::new("face"),
            "dial_0",
            ScreenCaps::new(200, 100),
        )];
        if both {
            v.push(screen(
                "key",
                PortRef::new("face"),
                "1",
                ScreenCaps::new(72, 72)
                    .mono()
                    .formats(vec![ogm_plugin_sdk::actions::ImageFormat::Jpeg]),
            ));
        }
        v
    };
    let settings = json!({"url": "https://example.org", "label": "Docs"});
    p.attached(attached("url_1", "url", settings.clone(), atts(true)))
        .await;
    wait_for("both drawn", || {
        w.sink.draws("strip").len() == 1 && w.sink.draws("key").len() == 1
    })
    .await;
    assert_eq!(size_of(&w.sink.draws("strip")[0]), (200, 100));
    let key = &w.sink.draws("key")[0];
    assert!(key.starts_with("data:image/jpeg;base64,"), "{key:.40}");
    assert_eq!(size_of(key), (72, 72));

    // The same again: nothing is redrawn.
    p.attached(attached("url_1", "url", settings.clone(), atts(true)))
        .await;
    settle().await;
    assert_eq!(w.sink.draws("strip").len(), 1);
    // The key's page hidden and shown again: the key is drawn again, the strip is not.
    p.attached(attached("url_1", "url", settings.clone(), atts(false)))
        .await;
    p.attached(attached("url_1", "url", settings.clone(), atts(true)))
        .await;
    wait_for("key drawn again", || w.sink.draws("key").len() == 2).await;
    assert_eq!(w.sink.draws("strip").len(), 1);
    // New settings: both change.
    p.attached(attached(
        "url_1",
        "url",
        json!({"url": "https://example.org", "label": "Other"}),
        atts(true),
    ))
    .await;
    wait_for("redrawn", || w.sink.draws("strip").len() == 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_drawn_or_fetched_without_a_screen() {
    let w = World::new();
    let p = provider(&w).await;
    w.api
        .values
        .lock()
        .unwrap()
        .insert((dev(), "audio.mode".into()), json!("anc"));
    p.attached(attached(
        "set_1",
        "device_set",
        json!({"device": dev().to_string(), "path": "audio.mode", "values": ["anc", "off"]}),
        vec![input("in", PortRef::new("next"), "1", Delivery::Pulse)],
    ))
    .await;
    p.attached(attached(
        "page_1",
        "page",
        json!({"target": "next"}),
        vec![input("go", PortRef::new("go"), "2", Delivery::Pulse)],
    ))
    .await;
    p.attached(attached("disp_1", "display", json!({"label": "x"}), vec![]))
        .await;
    settle().await;
    assert!(w.sink.all().is_empty(), "{:?}", w.sink.all());
    assert_eq!(w.api.gets.load(Ordering::SeqCst), 0);
    assert_eq!(w.api.doc_reads.load(Ordering::SeqCst), 0);
    // A change of the setting does not fetch it either.
    w.api.emit(Event::SettingsChanged {
        device: dev(),
        values: [("audio.mode".to_owned(), json!("off"))]
            .into_iter()
            .collect(),
        by_device: true,
    });
    settle().await;
    assert_eq!(w.api.gets.load(Ordering::SeqCst), 0);
}

/// A two-frame GIF as a `data:` URI.
fn gif() -> String {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, RgbaImage};
    let mut bytes = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut bytes);
        let frames = [[255u8, 0, 0, 255], [0, 0, 255, 255]].map(|c| {
            Frame::from_parts(
                RgbaImage::from_pixel(16, 16, image::Rgba(c)),
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            )
        });
        enc.encode_frames(frames).unwrap();
    }
    format!(
        "data:image/gif;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn animated_images_pass_through_or_become_stills() {
    let w = World::new();
    let p = provider(&w).await;
    let anim = gif();
    let stills_only = ScreenCaps::new(80, 80).formats(vec![
        ogm_plugin_sdk::actions::ImageFormat::Png,
        ogm_plugin_sdk::actions::ImageFormat::Jpeg,
    ]);
    let mut no_gif = ScreenCaps::new(80, 80).animated(10);
    no_gif
        .formats
        .retain(|f| *f != ogm_plugin_sdk::actions::ImageFormat::Gif);
    p.attached(attached(
        "disp_1",
        "display",
        json!({"image": anim, "label": "Hi"}),
        vec![
            screen(
                "plays",
                PortRef::new("screen"),
                "1",
                ScreenCaps::new(120, 120).animated(15),
            ),
            screen("still", PortRef::new("screen"), "2", stills_only),
            screen("nogif", PortRef::new("screen"), "3", no_gif),
        ],
    ))
    .await;
    wait_for("all drawn", || {
        ["plays", "still", "nogif"]
            .iter()
            .all(|a| !w.sink.draws(a).is_empty())
    })
    .await;
    assert_eq!(w.sink.draws("plays")[0], anim, "passed through untouched");
    for a in ["still", "nogif"] {
        let d = &w.sink.draws(a)[0];
        assert!(d.starts_with("data:image/png;base64,"), "{a}");
        assert_eq!(size_of(d), (80, 80), "{a}");
    }
    // A still picture is drawn at the size, even on an animating screen.
    p.attached(attached(
        "keys_1",
        "keys",
        json!({"image": anim}),
        vec![screen(
            "face",
            PortRef::new("face"),
            "4",
            ScreenCaps::new(64, 64).animated(15),
        )],
    ))
    .await;
    wait_for("face", || !w.sink.draws("face").is_empty()).await;
    assert_eq!(size_of(&w.sink.draws("face")[0]), (64, 64));
}

#[tokio::test(flavor = "multi_thread")]
async fn device_set_cycles_and_shows_the_value() {
    let w = World::new();
    let p = provider(&w).await;
    w.api
        .values
        .lock()
        .unwrap()
        .insert((dev(), "audio.mode".into()), json!("anc"));
    p.attached(attached(
        "set_1",
        "device_set",
        json!({"device": dev().to_string(), "path": "audio.mode",
               "values": ["anc", "transparency", "off"], "label": "Noise"}),
        vec![
            input("next", PortRef::new("next"), "dial_0", Delivery::Pulse),
            input("prev", PortRef::new("previous"), "dial_0", Delivery::Pulse),
            screen(
                "strip",
                PortRef::new("face"),
                "dial_0",
                ScreenCaps::new(200, 100),
            ),
        ],
    ))
    .await;
    wait_for("value shown", || w.sink.draws("strip").len() == 1).await;
    assert!(w.api.gets.load(Ordering::SeqCst) >= 1);

    p.pulse(pulse("set_1", PortRef::new("next"), "next", 1))
        .await;
    let current = || w.api.values.lock().unwrap()[&(dev(), "audio.mode".to_owned())].clone();
    assert_eq!(current(), json!("transparency"));
    // The change is shown.
    wait_for("redrawn", || w.sink.draws("strip").len() == 2).await;
    p.pulse(pulse("set_1", PortRef::new("previous"), "prev", 1))
        .await;
    assert_eq!(current(), json!("anc"));
    p.pulse(pulse("set_1", PortRef::new("previous"), "prev", 1))
        .await;
    assert_eq!(current(), json!("off"));
    // Turned two steps: two moves.
    p.pulse(pulse("set_1", PortRef::new("next"), "next", 2))
        .await;
    assert_eq!(current(), json!("transparency"));
    // JSON values are set as JSON.
    p.attached(attached(
        "set_2",
        "device_set",
        json!({"device": dev().to_string(), "path": "dpi", "values": ["800"]}),
        vec![input("in", PortRef::new("next"), "1", Delivery::Pulse)],
    ))
    .await;
    p.pulse(pulse("set_2", PortRef::new("next"), "in", 1)).await;
    assert_eq!(
        w.api.values.lock().unwrap()[&(dev(), "dpi".to_owned())],
        json!(800)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn page_goes_to_pages_and_shows_the_current_one() {
    let w = World::new();
    let p = provider(&w).await;
    *w.api.doc.lock().unwrap() = ActionsDocument {
        pages: [(
            dev(),
            DevicePages {
                pages: vec!["Main".into(), "Media".into(), "Games".into()],
                current: None,
            },
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    };
    p.attached(attached(
        "page_1",
        "page",
        json!({"target": "games"}),
        vec![
            input("go", PortRef::new("go"), "1", Delivery::Pulse),
            input("next", PortRef::new("next"), "dial_0", Delivery::Pulse),
            input("prev", PortRef::new("previous"), "dial_0", Delivery::Pulse),
            screen(
                "strip",
                PortRef::new("face"),
                "dial_0",
                ScreenCaps::new(200, 100),
            ),
        ],
    ))
    .await;
    wait_for("page name shown", || w.sink.draws("strip").len() == 1).await;
    let current = || {
        w.api
            .doc
            .lock()
            .unwrap()
            .current_page(&dev())
            .map(str::to_owned)
    };
    p.pulse(pulse("page_1", PortRef::new("go"), "go", 1)).await;
    assert_eq!(current().as_deref(), Some("Games"));
    // The face follows the page.
    wait_for("redrawn", || w.sink.draws("strip").len() == 2).await;
    p.pulse(pulse("page_1", PortRef::new("next"), "next", 1))
        .await;
    assert_eq!(current().as_deref(), Some("Main"));
    p.pulse(pulse("page_1", PortRef::new("previous"), "prev", 2))
        .await;
    assert_eq!(current().as_deref(), Some("Media"));
    // A device without pages: the light (none here) would flash red; nothing changes.
    p.attached(attached(
        "page_2",
        "page",
        json!({"target": "2", "device": "dummy:virtual:OTHER"}),
        vec![input("go", PortRef::new("go"), "1", Delivery::Pulse)],
    ))
    .await;
    p.pulse(pulse("page_2", PortRef::new("go"), "go", 1)).await;
    assert_eq!(current().as_deref(), Some("Media"));
}

#[tokio::test(flavor = "multi_thread")]
async fn device_action_runs_with_json_args() {
    let w = World::new();
    let p = provider(&w).await;
    p.attached(attached(
        "act_1",
        "device_action",
        json!({"device": dev().to_string(), "action": "identify", "args": "{\"times\": 3}"}),
        vec![
            input("in", PortRef::new("run"), "g1", Delivery::Pulse),
            light(
                "st",
                PortRef::new("status"),
                "g1",
                LightCaps::Mono { levels: 2 },
            ),
        ],
    ))
    .await;
    p.pulse(pulse("act_1", PortRef::new("run"), "in", 1)).await;
    assert_eq!(
        *w.api.actions.lock().unwrap(),
        [(dev(), "identify".to_owned(), json!({"times": 3}))]
    );
    // The router adapts the colour to the mono light.
    assert_eq!(w.sink.lights("st")[0], Some(GREEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_slots_run_draw_and_light_while_held() {
    let w = World::new();
    let p = provider(&w).await;
    let slot = |i: u32, port: &str| PortRef::slot("keys", i, port);
    p.attached(attached(
        "multi_1",
        "multi",
        json!({"keys": [
            {"action": "keys", "value": "a", "label": "A", "color": "#ff0000"},
            {"action": "url", "value": "https://example.org", "label": "Web"},
        ]}),
        vec![
            input("p0", slot(0, "press"), "1", Delivery::Button),
            screen("s0", slot(0, "screen"), "1", ScreenCaps::new(72, 72)),
            light("l0", slot(0, "light"), "1", LightCaps::Rgb),
            input("p1", slot(1, "press"), "2", Delivery::Pulse),
            screen("s1", slot(1, "screen"), "2", ScreenCaps::new(96, 96)),
            light("l1", slot(1, "light"), "2", LightCaps::Rgb),
        ],
    ))
    .await;
    wait_for("slots drawn", || {
        w.sink.draws("s0").len() == 1 && w.sink.draws("s1").len() == 1
    })
    .await;
    assert_eq!(size_of(&w.sink.draws("s0")[0]), (72, 72));
    assert_eq!(size_of(&w.sink.draws("s1")[0]), (96, 96));
    // The two slots differ.
    assert_ne!(w.sink.draws("s0")[0], w.sink.draws("s1")[0]);

    let button = |down: bool| Button {
        instance: "multi_1".into(),
        port: slot(0, "press"),
        attachment: "p0".into(),
        down,
    };
    p.button(button(true)).await;
    assert_eq!(
        *w.desktop.done.lock().unwrap(),
        [DesktopAction::Keys("a".into())]
    );
    assert_eq!(
        w.sink.lights("l0"),
        [Some(LightValue::Color(Rgba::rgb(255, 0, 0)))]
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Still held: still lit.
    assert_eq!(w.sink.lights("l0").len(), 1);
    p.button(button(false)).await;
    assert_eq!(w.sink.lights("l0")[1], None);

    p.pulse(pulse("multi_1", slot(1, "press"), "p1", 1)).await;
    assert_eq!(
        w.desktop.done.lock().unwrap().last(),
        Some(&DesktopAction::Url("https://example.org".into()))
    );
    // A pulse flashes its own slot's light only.
    assert_eq!(w.sink.lights("l1")[0], Some(GREEN));
    assert_eq!(w.sink.lights("l0").len(), 2);

    p.detached("multi_1").await;
    p.pulse(pulse("multi_1", slot(1, "press"), "p1", 1)).await;
    assert_eq!(w.desktop.done.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn open_app_opens_closes_and_shows_whether_it_runs() {
    let w = World::new();
    *w.desktop.apps.lock().unwrap() = vec!["Editor", "Files"];
    let p = provider(&w).await;
    let types = p.types().await;
    let ty = types.iter().find(|t| t.id == "open_app").unwrap();
    // The installed programs are offered.
    let ty = serde_json::to_value(ty).unwrap();
    let offered = &ty["settings"]["fields"][0]["hints"]["suggestions"];
    assert_eq!(offered[1]["value"], "editor");
    assert_eq!(offered[2]["label"], "Files");

    let editor = |command: &str| AppRef {
        id: "editor".into(),
        command: command.into(),
        ..AppRef::default()
    };
    p.attached(attached(
        "app",
        "open_app",
        json!({"app": "editor"}),
        vec![
            input("o", PortRef::new("open"), "1", Delivery::Pulse),
            input("c", PortRef::new("close"), "1", Delivery::Pulse),
            screen("s", PortRef::new("face"), "1", ScreenCaps::new(72, 72)),
            light("l", PortRef::new("running"), "1", LightCaps::Rgb),
        ],
    ))
    .await;
    wait_for("not running", || w.sink.lights("l") == [None]).await;
    wait_for("face drawn", || w.sink.draws("s").len() == 1).await;

    // Several steps at once start it once, and success does not flash.
    p.pulse(pulse("app", PortRef::new("open"), "o", 3)).await;
    p.pulse(pulse("app", PortRef::new("close"), "c", 1)).await;
    assert_eq!(
        *w.desktop.done.lock().unwrap(),
        [
            DesktopAction::OpenApp(editor("")),
            DesktopAction::CloseApp(editor(""))
        ]
    );
    let state = |running, focused| AppState { running, focused };
    *w.desktop.state.lock().unwrap() = state(true, true);
    wait_for("running shown", || w.sink.lights("l").len() == 2).await;
    assert_eq!(w.sink.lights("l")[1], Some(GREEN));
    wait_for("marked", || w.sink.draws("s").len() == 2).await;
    *w.desktop.state.lock().unwrap() = state(true, false);
    wait_for("in the back", || w.sink.lights("l").len() == 3).await;
    let back = w.sink.lights("l")[2];
    assert!(back.is_some() && back != Some(GREEN));

    // A failure flashes, then the state shows again.
    w.desktop.fail.store(true, Ordering::SeqCst);
    p.pulse(pulse("app", PortRef::new("open"), "o", 1)).await;
    wait_for("state again", || w.sink.lights("l").len() == 5).await;
    assert_eq!(w.sink.lights("l")[4], back);
}

#[tokio::test(flavor = "multi_thread")]
async fn clock_ticks_only_when_its_text_changes() {
    let w = World::new();
    let p = provider(&w).await;
    let show = |instance: &str, settings| {
        attached(
            instance,
            "clock",
            settings,
            vec![screen(
                instance,
                PortRef::new("face"),
                "1",
                ScreenCaps::new(72, 72),
            )],
        )
    };
    p.attached(show(
        "s",
        json!({"seconds": true, "timezone": "Asia/Tokyo"}),
    ))
    .await;
    p.attached(show("d", json!({"show": "date"}))).await;
    wait_for("ticks", || w.sink.draws("s").len() >= 3).await;
    assert_eq!(size_of(&w.sink.draws("s")[0]), (72, 72));
    let seconds = w.sink.draws("s");
    assert_ne!(seconds[0], seconds[1]);
    wait_for("date", || !w.sink.draws("d").is_empty()).await;
    // One draw, two if the test runs over midnight.
    let dates = w.sink.draws("d").len();
    assert!((1..=2).contains(&dates), "{dates}");
    // Hidden: no more ticks.
    p.detached("s").await;
    let drawn = w.sink.draws("s").len();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(w.sink.draws("s").len() <= drawn + 1);
}

/// Dropped on a key: press opens, hold closes.
#[test]
fn open_app_links_press_and_hold() {
    let control = Control::new("1", "1")
        .press()
        .screen(ScreenCaps::new(72, 72));
    let types = ogm_plugin_actions::types::all(&[], &[]);
    let ty = types.iter().find(|t| t.id == "open_app").unwrap();
    let links: Vec<(String, Option<String>)> = autolink(ty, &control, None)
        .into_iter()
        .map(|l| (l.port.port, l.gesture))
        .collect();
    let link = |port: &str, gesture: Option<&str>| (port.to_owned(), gesture.map(str::to_owned));
    assert_eq!(
        links,
        [
            link("open", Some("press")),
            link("close", Some("hold")),
            link("face", None)
        ]
    );
}

fn face(id: &str) -> ogm_plugin_sdk::actions::Attachment {
    screen(id, PortRef::new("face"), "1", ScreenCaps::new(72, 72))
}

const PNG: render::Encoding = render::Encoding {
    jpeg: false,
    grey: false,
};

/// What `now_playing` draws on [`face`] for a song that plays, without a cover.
fn song_face(title: &str) -> String {
    let strip = render::mark_height(72);
    let img = render::key(72, 72 - strip, "#000000", "", &format!("{title}\nBand"));
    let img = render::with_mark(&img, strip, true);
    render::to_data_uri(&img, PNG)
}

/// What `device_value` draws on [`face`] for a battery at `percent`.
fn battery_face(percent: u8) -> String {
    let (text, label) = (format!("{percent}%"), ["Battery".to_owned()]);
    let mut img = render::headline_graph(72, 72, "#000000", &text, &label, &[]);
    render::progress_bar(&mut img, percent);
    render::to_data_uri(&img, PNG)
}

fn press(id: &str, port: &str) -> ogm_plugin_sdk::actions::Attachment {
    input(id, PortRef::new(port), "1", Delivery::Pulse)
}

fn keys(k: &str) -> DesktopAction {
    DesktopAction::Keys(k.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn sequence_runs_in_order_waits_and_stops() {
    let w = World::new();
    let p = provider(&w).await;
    let steps = json!({"steps": [
        {"type": "keys", "keys": "ctrl+a", "wait_ms": 300},
        {"type": "none"},
        {"type": "session", "session": "lock"},
        {"type": "device_action", "device": dev().as_str(), "action": "beep"},
        {"type": "text", "text": "hi"},
    ]});
    let att = || {
        vec![
            press("r", "run"),
            press("x", "stop"),
            light("l", PortRef::new("status"), "1", LightCaps::Rgb),
        ]
    };
    p.attached(attached("m", "sequence", steps.clone(), att()))
        .await;
    let run = || pulse("m", PortRef::new("run"), "r", 1);
    // A press while it runs is ignored; it goes on when hidden.
    let start = std::time::Instant::now();
    p.pulse(run()).await;
    p.pulse(run()).await;
    assert!(start.elapsed() < Duration::from_millis(250));
    assert!(w.sink.lights("l").last().unwrap().is_some());
    p.detached("m").await;
    wait_for("all steps", || w.desktop.done.lock().unwrap().len() == 3).await;
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(
        *w.desktop.done.lock().unwrap(),
        [
            keys("ctrl+a"),
            DesktopAction::Session("lock".into()),
            DesktopAction::Text("hi".into())
        ]
    );
    assert_eq!(w.api.actions.lock().unwrap().len(), 1);
    settle().await;

    // Stopped during the pause.
    p.attached(attached("m", "sequence", steps.clone(), att()))
        .await;
    p.pulse(run()).await;
    wait_for("first step", || w.desktop.done.lock().unwrap().len() == 4).await;
    p.pulse(pulse("m", PortRef::new("stop"), "x", 1)).await;
    assert_eq!(w.sink.lights("l").last(), Some(&None));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.desktop.done.lock().unwrap().len(), 4);

    // A failing step ends it.
    w.desktop.fail.store(true, Ordering::SeqCst);
    p.pulse(run()).await;
    wait_for("failed step", || w.desktop.done.lock().unwrap().len() == 5).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.desktop.done.lock().unwrap().len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn sequence_changes_the_page_of_the_device_used() {
    let w = World::new();
    w.api.doc.lock().unwrap().pages.insert(
        dev(),
        DevicePages {
            pages: vec!["Main".into(), "Media".into()],
            current: None,
        },
    );
    let p = provider(&w).await;
    let steps = json!({"steps": [{"type": "page", "target": "Media"}]});
    p.attached(attached("m", "sequence", steps, vec![press("r", "run")]))
        .await;
    p.pulse(pulse("m", PortRef::new("run"), "r", 1)).await;
    wait_for("page", || {
        w.api.doc.lock().unwrap().current_page(&dev()) == Some("Media")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn toggle_alternates_and_stays_when_it_fails() {
    let w = World::new();
    let p = provider(&w).await;
    p.attached(attached(
        "t",
        "toggle",
        json!({
            "first": {"type": "keys", "keys": "f1", "label": "Off"},
            "second": {"type": "keys", "keys": "f2", "label": "On"},
        }),
        vec![
            press("p", "toggle"),
            press("h", "switch"),
            face("s"),
            light("l", PortRef::new("light"), "1", LightCaps::Rgb),
        ],
    ))
    .await;
    let on = Some(GREEN);
    let toggle = |port: &str| pulse("t", PortRef::new(port), "p", 1);
    wait_for("face", || w.sink.draws("s").len() == 1).await;
    p.pulse(toggle("toggle")).await;
    wait_for("second face", || w.sink.draws("s").len() == 2).await;
    p.pulse(toggle("toggle")).await;
    wait_for("first face", || w.sink.draws("s").len() == 3).await;
    let faces = w.sink.draws("s");
    assert_ne!(faces[0], faces[1]);
    assert_eq!(faces[0], faces[2]);
    assert_eq!(*w.desktop.done.lock().unwrap(), [keys("f1"), keys("f2")]);
    assert_eq!(w.sink.lights("l"), [None, on, None]);
    // Only the look changes.
    p.pulse(toggle("switch")).await;
    assert_eq!(w.desktop.done.lock().unwrap().len(), 2);
    assert_eq!(w.sink.lights("l").last(), Some(&on));
    // A failure flashes and the state stays.
    w.desktop.fail.store(true, Ordering::SeqCst);
    p.pulse(toggle("toggle")).await;
    wait_for("on again", || w.sink.lights("l").len() == 6).await;
    assert_eq!(w.sink.lights("l")[5], on);
}

#[tokio::test(flavor = "multi_thread")]
async fn counter_counts_survives_and_is_forgotten_when_deleted() {
    let w = World::new();
    let dir = std::env::temp_dir().join(format!("ogm-actions-counter-{}", std::process::id()));
    let init = ExtensionInit {
        init: PluginInit {
            data_dir: Some(dir.clone()),
            ..PluginInit::default()
        },
        desktop: w.desktop.clone(),
    };
    let file = dir.join("state.json");
    let saved = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(&file).unwrap_or_default()).unwrap_or_default()
    };
    let doc = |instances| -> ActionsDocument {
        serde_json::from_value(json!({ "instances": instances })).unwrap()
    };
    *w.api.doc.lock().unwrap() = doc(json!([{"id": "c", "action": "actions/counter"}]));
    let p = BuiltinActions::new(&init);
    p.start(w.host.clone()).await;
    let counter = || {
        let settings = json!({"start": 10, "step": 2});
        attached("c", "counter", settings, vec![press("p", "add"), face("s")])
    };
    p.attached(counter()).await;
    // Every step of a fast dial counts.
    p.pulse(pulse("c", PortRef::new("add"), "p", 25)).await;
    p.pulse(pulse("c", PortRef::new("subtract"), "p", 1)).await;
    w.api.emit(Event::ActionsChanged);
    settle().await;
    p.stop().await;
    assert_eq!(saved()["c"]["count"], 58);

    let p = BuiltinActions::new(&init);
    p.start(w.host.clone()).await;
    p.attached(counter()).await;
    p.pulse(pulse("c", PortRef::new("add"), "p", 1)).await;
    wait_for("saved", || saved()["c"]["count"] == 60).await;
    p.pulse(pulse("c", PortRef::new("reset"), "p", 1)).await;
    p.pulse(pulse("c", PortRef::new("add"), "p", 1)).await;
    wait_for("reset", || saved()["c"]["count"] == 12).await;

    *w.api.doc.lock().unwrap() = doc(json!([{"id": "c", "action": "actions/keys"}]));
    w.api.emit(Event::ActionsChanged);
    wait_for("forgotten", || saved() == json!({})).await;
    p.stop().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn timer_runs_out_blinks_and_resets() {
    let w = World::new();
    let p = provider(&w).await;
    let timer = || {
        attached(
            "t",
            "timer",
            json!({"minutes": 0, "seconds": 1}),
            vec![
                press("p", "start"),
                face("s"),
                light("l", PortRef::new("light"), "1", LightCaps::Rgb),
            ],
        )
    };
    let red = Some(LightValue::Color(Rgba::rgb(230, 20, 20)));
    let start = || pulse("t", PortRef::new("start"), "p", 1);
    p.attached(timer()).await;
    p.pulse(start()).await;
    // It goes on while hidden.
    p.detached("t").await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(!w.sink.lights("l").contains(&red));
    p.attached(timer()).await;
    wait_for("blinks", || {
        let l = w.sink.lights("l");
        let on = l.iter().position(|v| *v == red);
        on.is_some_and(|i| l[i..].contains(&None) && l[i + 1..].contains(&red))
    })
    .await;
    // A press ends it; nothing blinks any more.
    p.pulse(start()).await;
    settle().await;
    assert_eq!(w.sink.lights("l").last(), Some(&None));
    let n = w.sink.lights("l").len();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(w.sink.lights("l").len(), n);
}

#[tokio::test(flavor = "multi_thread")]
async fn now_playing_shows_and_controls_the_player() {
    let w = World::new();
    let p = provider(&w).await;
    let song = |title: &str, playing| {
        Some(NowPlaying {
            player: "tunes".into(),
            title: title.into(),
            artist: "Band".into(),
            playing,
            art: "file:///cover.png".into(),
        })
    };
    p.attached(attached(
        "n",
        "now_playing",
        json!({"player": "tunes"}),
        vec![
            press("p", "play_pause"),
            face("s"),
            light("l", PortRef::new("playing"), "1", LightCaps::Rgb),
        ],
    ))
    .await;
    wait_for("nothing plays", || w.sink.lights("l") == [None]).await;
    *w.desktop.playing.lock().unwrap() = song("One", true);
    wait_for("plays", || w.sink.lights("l").len() == 2).await;
    let shows = |title: &str| {
        let face = song_face(title);
        let sink = w.sink.clone();
        move || sink.draws("s").last() == Some(&face)
    };
    wait_for("title", shows("One")).await;
    *w.desktop.playing.lock().unwrap() = song("Two", true);
    wait_for("next title", shows("Two")).await;
    // The same cover is read once.
    assert_eq!(w.desktop.covers.load(Ordering::SeqCst), 1);
    p.pulse(pulse("n", PortRef::new("next"), "p", 5)).await;
    assert_eq!(
        *w.desktop.done.lock().unwrap(),
        [DesktopAction::Player(PlayerCommand {
            player: "tunes".into(),
            command: "next".into(),
        })]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn device_values_are_offered_shown_and_followed() {
    let w = World::new();
    *w.api.device.lock().unwrap() = Some(
        serde_json::from_value(json!({
            "id": dev().as_str(), "plugin": "dummy", "name": "Mouse", "model": "m", "vendor": "v", "connection": {"type": "virtual"}, "open": true,
        }))
        .unwrap(),
    );
    *w.api.descriptor.lock().unwrap() = serde_json::from_value(json!({"state": [
        {"key": "battery", "label": "Battery",
         "kind": {"type": "int", "min": 0, "max": 100, "unit": "percent"}},
    ]}))
    .unwrap();
    let values = |n: i64| {
        let mut v = ogm_plugin_api::Values::new();
        v.insert("battery".into(), n.into());
        v
    };
    *w.api.state.lock().unwrap() = values(80);
    let p = provider(&w).await;
    wait_for("offered", || w.sink.all().contains(&Out::TypesChanged)).await;
    let types = serde_json::to_value(p.types().await).unwrap();
    let ty = types
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "device_value")
        .unwrap();
    let offered = &ty["settings"]["fields"][0]["hints"]["suggestions"][0];
    assert_eq!(offered["label"], "Mouse: Battery");
    // Nothing is read until it is shown.
    assert_eq!(w.api.state_reads.load(Ordering::SeqCst), 0);
    let settings = json!({"reading": offered["value"]});
    p.attached(attached("v", "device_value", settings, vec![face("s")]))
        .await;
    // The face itself, not the number of draws: a face without the value may come first.
    let shows = |percent| {
        let face = battery_face(percent);
        let sink = w.sink.clone();
        move || sink.draws("s").last() == Some(&face)
    };
    wait_for("shown", shows(80)).await;
    *w.api.state.lock().unwrap() = values(20);
    w.api.emit(Event::StateChanged {
        device: dev(),
        values: values(20),
    });
    wait_for("followed", shows(20)).await;
    p.detached("v").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn system_monitor_draws_while_shown() {
    let w = World::new();
    let p = provider(&w).await;
    let settings = json!({"show": "memory"});
    p.attached(attached("m", "system_monitor", settings, vec![face("s")]))
        .await;
    // The graph moves with every look.
    wait_for("measured", || w.sink.draws("s").len() >= 3).await;
}
