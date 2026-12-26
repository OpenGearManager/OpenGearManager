// SPDX-License-Identifier: MIT
//! `#page=gallery&tab=canvas`: curve, keys and meter in their states, to look at and to try,
//! with made-up values. Nothing in the app leads here.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Hsla, SharedString, Task, TestSupportExt as _, Window, div,
    px, rgb,
};
use ogm_mixer_model::model::{Band, BandKind, Eq};
use ogm_plugin_api::schema::{self, DeviceLayout, Kind, LayoutKey, Unit};
use serde_json::json;

use super::curve::{Axis, Curve, CurveEvent, CurveLine, CurvePoint};
use super::keys::{DragLabel, KeyFace, KeyShape, Keys, KeysEvent, KeysState, Selection};
use super::meter::Meter;
use crate::model::eq;
use crate::ui::{Page, muted};

/// How often the mixer page asks for levels.
const LEVELS: Duration = Duration::from_millis(66);
const COLORS: [u32; 4] = [0xff5500, 0x2563eb, 0x16a34a, 0xfacc15];

/// What the board's library gives.
#[derive(Clone)]
struct Action(SharedString);

pub struct Gallery {
    fan: Entity<Curve>,
    fan_disabled: Entity<Curve>,
    eq: Eq,
    eq_curve: Entity<Curve>,
    keyboard: Entity<KeysState>,
    colors: HashMap<String, Hsla>,
    board: Entity<KeysState>,
    placed: HashMap<String, SharedString>,
    armed: Option<SharedString>,
    meters: Vec<Entity<Meter>>,
    /// Pictures of this page, which are also those of the meters.
    frames: u32,
    rate: SharedString,
    playing: Option<Task<()>>,
}

impl Gallery {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let kind = Kind::Curve {
            x: schema::Axis::new("Temperature", 20., 100., Some(Unit::Celsius)),
            y: schema::Axis::new("Speed", 30., 100., Some(Unit::Percent)),
            min_points: 2,
            max_points: 8,
        };
        let value = json!([[40, 30], [60, 45], [70, 60], [80, 80], [85, 100]]);
        let mut fan = |disabled| {
            cx.new(|cx| {
                let mut curve = Curve::of_kind("Fan curve", &kind).expect("is a curve");
                curve.set_value(&value, cx);
                curve.set_disabled(disabled, cx);
                curve
            })
        };
        let (fan, fan_disabled) = (fan(false), fan(true));
        cx.observe(&fan, |_, _, cx| cx.notify()).detach();

        let eq_curve = cx.new(|_| eq_curve());
        cx.subscribe(&eq_curve, Self::eq_changed).detach();

        let keyboard = cx.new(|cx| KeysState::new(keyboard_layout(), Selection::Many, cx));
        cx.observe(&keyboard, |_, _, cx| cx.notify()).detach();
        let board = cx.new(|cx| {
            let mut board = KeysState::new(board_layout(), Selection::One, cx);
            board.set_inert(["16".to_owned()], cx);
            board
        });
        cx.subscribe(&board, |this, _, event: &KeysEvent, cx| {
            // Not taken for the selection, which comes before the press.
            if let KeysEvent::Press(key) = event
                && let Some(action) = this.armed.take()
            {
                this.placed.insert(key.clone(), action);
            }
            cx.notify();
        })
        .detach();

        let mut meters: Vec<_> = (0..16)
            .map(|_| cx.new(|cx| Meter::new(&["FL", "FR"], cx)))
            .collect();
        let surround = ["FL", "FR", "FC", "LFE", "RL", "RR", "SL", "SR"];
        meters.push(cx.new(|cx| Meter::new(&surround, cx)));

        let color = |key: &str, color: u32| (key.to_owned(), rgb(color).into());
        let place = |key: &str, title: &'static str| (key.to_owned(), title.into());
        let mut this = Self {
            fan,
            fan_disabled,
            eq: demo_eq(),
            eq_curve,
            keyboard,
            colors: HashMap::from([
                color("w", 0xff5500),
                color("a", 0xff5500),
                color("s", 0xff5500),
                color("d", 0xff5500),
                color("esc", 0xdc2626),
                color("space", 0x1e3a8a),
                color("enter", 0xffffff),
            ]),
            board,
            placed: HashMap::from([
                place("1", "Play / pause"),
                place("2", "Microphone"),
                place("3", "System monitor"),
                place("4", "Start the stream and open the chat"),
                place("5", "Tea"),
                place("9", "Now playing"),
                place("dial_1", "Volume"),
                place("dial_2", "Brightness of the key light"),
                place("strip", "Now playing"),
            ]),
            armed: None,
            meters,
            frames: 0,
            rate: "at rest".into(),
            playing: None,
        };
        this.show_eq(cx);
        this.eq_curve
            .update(cx, |curve, cx| curve.set_selected(Some(1), cx));
        this.show_eq(cx);
        this.keyboard.update(cx, |keys, cx| {
            keys.set_selected(["w".into(), "r".into()], cx)
        });
        for (i, meter) in this.meters.iter().enumerate() {
            let levels = levels(i, 0.);
            meter.update(cx, |meter, cx| meter.set(&levels, cx));
        }
        this
    }

    // ---- equalizer

    fn eq_changed(&mut self, curve: Entity<Curve>, event: &CurveEvent, cx: &mut Context<Self>) {
        let preamp = self.eq.preamp_db;
        let moved = |old: Band, p: &CurvePoint| {
            eq::clean_band(&Band {
                freq: p.x,
                gain_db: if p.fixed_y { old.gain_db } else { p.y - preamp },
                q: p.z,
                ..old
            })
        };
        match *event {
            CurveEvent::Change(i) => {
                self.eq.bands[i] = moved(self.eq.bands[i], &curve.read(cx).points()[i]);
            }
            CurveEvent::Add(i) => {
                let p = curve.read(cx).points()[i].clone().z(eq::NEW_BAND.q);
                self.eq.bands.insert(i, moved(eq::NEW_BAND, &p));
            }
            CurveEvent::Remove(i) => {
                self.eq.bands.remove(i);
            }
            CurveEvent::Select(_) | CurveEvent::Release => {}
        }
        self.show_eq(cx);
    }

    fn show_eq(&mut self, cx: &mut Context<Self>) {
        let points = self.eq.bands.iter().enumerate().map(|(i, band)| {
            let label = eq::kind_label(band.kind);
            CurvePoint::new(band.freq, eq::handle_db(&self.eq, band))
                .z(band.q)
                .fixed_y(!eq::has_gain(band.kind))
                .mark((i + 1).to_string())
                .name(format!("Band {}, {label}", i + 1))
                .text(format!("{label}: {}", eq::band_text(band)))
        });
        let points = points.collect();
        let bands = &self.eq.bands;
        let preamp = self.eq.preamp_db;
        self.eq_curve.update(cx, |curve, cx| {
            let line = |bands: &[Band], preamp| {
                let freqs = curve.x_axis().samples(240);
                let gains = eq::response_db(bands, preamp, &freqs, 48_000);
                CurveLine::new(freqs.into_iter().zip(gains))
            };
            let mut lines = vec![line(bands, preamp).fill_to(0.)];
            if let Some(band) = curve.selected().and_then(|i| bands.get(i)) {
                lines.push(line(&[*band], 0.).dashed());
            }
            curve.set_points(points, cx);
            curve.set_lines(lines, cx);
        });
        cx.notify();
    }

    // ---- meters

    /// Measures as the mixer page does, with made-up levels.
    fn play(&mut self, cx: &mut Context<Self>) {
        if self.playing.take().is_some() {
            self.rate = "at rest".into();
            cx.notify();
            return;
        }
        self.playing = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let start = executor.now();
            let (mut answers, mut counted) = (0u32, Duration::ZERO);
            loop {
                let now = executor.now() - start;
                // At a point in time, not after a pause, or it gets late.
                let next = LEVELS * (now.as_millis() / LEVELS.as_millis() + 1) as u32;
                executor.timer(next - now).await;
                let now = executor.now() - start;
                answers += 1;
                let went_on = this.update(cx, |this, cx| {
                    for (i, meter) in this.meters.iter().enumerate() {
                        let levels = levels(i, now.as_secs_f32());
                        meter.update(cx, |meter, cx| meter.set(&levels, cx));
                    }
                    if now - counted < Duration::from_secs(2) {
                        return;
                    }
                    let per_second = |n: u32| f64::from(n) / (now - counted).as_secs_f64();
                    let (levels, frames) = (per_second(answers), per_second(this.frames));
                    this.rate = format!("{levels:.1} levels, {frames:.1} pictures a second").into();
                    (answers, this.frames, counted) = (0, 0, now);
                });
                if went_on.is_err() {
                    break;
                }
            }
        }));
    }

    // ---- sections

    fn keyboard(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = self.keyboard.read(cx).selected().len();
        let paint = COLORS.iter().map(|color| {
            let color: Hsla = rgb(*color).into();
            Button::new(SharedString::from(format!("paint-{color}")))
                .small()
                .outline()
                .child(div().size_4().rounded_sm().bg(color))
                .accessibility_label("Color the selected keys")
                .on_click(cx.listener(move |this, _, _, cx| {
                    for key in this.keyboard.read(cx).selected() {
                        this.colors.insert(key.clone(), color);
                    }
                    cx.notify();
                }))
        });
        let colors = self.colors.clone();
        v_flex()
            .gap_2()
            .child(Keys::new(&self.keyboard, "Keyboard").face(move |key, _| {
                match colors.get(&key.id) {
                    Some(color) => KeyFace::new().fill(*color),
                    None => KeyFace::new(),
                }
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(muted(format!("{selected} selected"), cx))
                    .child(
                        Button::new("select-all")
                            .small()
                            .outline()
                            .label("Select all")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.keyboard.update(cx, KeysState::select_all);
                            })),
                    )
                    .children(paint),
            )
    }

    fn board(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let library = ["Mute", "Open the browser"].map(|name| {
            let armed = self.armed.as_ref().is_some_and(|a| a == name);
            Button::new(name)
                .small()
                .map(|b| if armed { b.primary() } else { b.outline() })
                .label(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.armed = (!armed).then(|| name.into());
                    cx.notify();
                }))
        });
        let source = div()
            .id("drag-source")
            .test_support()
            .px_2()
            .py_1()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .text_sm()
            .cursor_grab()
            .child("Drag me: Next track")
            .on_drag(Action("Next track".into()), |action, offset, _, cx| {
                let label = DragLabel::new(action.0.clone()).icon(IconName::Music);
                cx.new(|_| label.at(offset))
            });
        let (faces, dragged) = (self.placed.clone(), self.placed.clone());
        let this = cx.weak_entity();
        let keys = Keys::new(&self.board, "Stream Deck")
            .for_titles()
            .armed(self.armed.is_some())
            .face(move |key, cx| board_face(key, faces.get(&key.id), cx))
            .on_drag(move |key, _| {
                let title = dragged.get(&key.id)?;
                Some((Action(title.clone()), title.clone()))
            })
            .on_drop::<Action>(
                |key, _, _| key != "16",
                move |key, action, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.placed.insert(key.to_owned(), action.0.clone());
                        cx.notify();
                    });
                },
            );
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(muted("Pick and press a key:", cx))
                    .children(library)
                    .child(source),
            )
            .child(keys)
    }

    fn meters(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let playing = self.playing.is_some();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .h(px(140.))
                    .gap_4()
                    .items_end()
                    .children(self.meters.iter().cloned()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("play")
                            .small()
                            .outline()
                            .label(if playing { "Stop" } else { "Play" })
                            .on_click(cx.listener(|this, _, _, cx| this.play(cx))),
                    )
                    .child(
                        div()
                            .id("meter-rate")
                            .test_support()
                            .aria_label(self.rate.clone())
                            .child(muted(self.rate.clone(), cx)),
                    ),
            )
    }
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frames += 1;
        let fan = self.fan.read(cx).value().to_string();
        let sections: [(&'static str, &'static str, AnyElement); 6] = [
            (
                "curve",
                "Curve of a setting",
                v_flex()
                    .gap_2()
                    .child(self.fan.clone())
                    .child(muted(fan, cx).text_xs())
                    .into_any_element(),
            ),
            (
                "curve-eq",
                "Equalizer",
                self.eq_curve.clone().into_any_element(),
            ),
            (
                "keys-colors",
                "Colors of keys",
                self.keyboard(cx).into_any_element(),
            ),
            (
                "keys-board",
                "Board of actions",
                self.board(cx).into_any_element(),
            ),
            ("meters", "Meters", self.meters(cx).into_any_element()),
            (
                "curve-disabled",
                "Curve that cannot be changed",
                self.fan_disabled.clone().into_any_element(),
            ),
        ];
        let sections = sections.map(|(id, title, content)| {
            v_flex()
                .id(SharedString::from(format!("section-{id}")))
                .test_support()
                .gap_2()
                .child(div().font_semibold().child(title))
                .child(content)
        });
        Page::new("canvas-page", "Curve, keys and meter").children(sections)
    }
}

fn demo_eq() -> Eq {
    let band = |kind, freq, gain_db, q| Band {
        kind,
        freq,
        gain_db,
        q,
    };
    Eq {
        enabled: true,
        preamp_db: -6.2,
        bands: vec![
            band(BandKind::LowShelf, 105., 5.5, 0.7),
            band(BandKind::Peaking, 210., -3.2, 0.9),
            band(BandKind::Peaking, 1250., 2.4, 1.4),
            band(BandKind::Notch, 3600., 0., 2.5),
            band(BandKind::HighShelf, 10_000., 3., 0.7),
        ],
    }
}

fn eq_curve() -> Curve {
    let short = |f: f64| {
        if f >= 1000. {
            format!("{}k", f / 1000.)
        } else {
            f.to_string()
        }
    };
    let grid = [
        20., 50., 100., 200., 500., 1000., 2000., 5000., 10_000., 20_000.,
    ];
    let gains = [-20., -10., 0., 10., 20.];
    let x = Axis::log(20., 20_000.).ticks(grid.map(|f| (f, short(f))));
    let y = Axis::linear(-20., 20.)
        .ticks(gains.map(|g| (g, format!("{}{g}", if g > 0. { "+" } else { "" }))))
        .step(1., 0.1);
    Curve::new("Equalizer", x, y)
        .free()
        .third(Axis::log(0.1, 18.))
        .limits(0, eq::MAX_BANDS)
}

fn board_face(key: &LayoutKey, title: Option<&SharedString>, cx: &App) -> KeyFace {
    let shape = match key.id.as_str() {
        "strip" => KeyShape::Strip,
        id if id.starts_with("dial") => KeyShape::Dial,
        _ => KeyShape::Key,
    };
    let face = KeyFace::new().shape(shape);
    let Some(title) = title else {
        return face;
    };
    let face = face.title(title.clone());
    match key.id.as_str() {
        "1" => face.icon(IconName::Play).badge(IconName::MousePointerClick),
        "2" => face.icon(IconName::Mic).light(cx.theme().success),
        "3" => face.marked(true),
        "5" => face
            .icon(IconName::Timer)
            .problem(true)
            .tooltip("Tea: the program is not there"),
        "dial_1" => face.badge(IconName::RotateCw),
        "strip" => face.icon(IconName::Music),
        _ => face,
    }
}

/// Four rows as on a Stream Deck, with dials and a touch strip.
fn board_layout() -> DeviceLayout {
    let mut keys = Vec::new();
    for n in 0..16u8 {
        let (x, y) = (f32::from(n % 8) * 1.2, f32::from(n / 8) * 1.2);
        let label = (n + 1).to_string();
        keys.push(LayoutKey::new(label.clone(), x, y, 1., 1.).label(label));
    }
    keys.push(LayoutKey::new("strip", 0., 2.4, 9.4, 0.8).label("Touch strip"));
    for n in 0..4u8 {
        let label = format!("Dial {}", n + 1);
        let x = f32::from(n) * 2.4;
        keys.push(LayoutKey::new(format!("dial_{}", n + 1), x, 3.4, 2.2, 0.8).label(label));
    }
    DeviceLayout {
        id: "deck".into(),
        width: 9.4,
        height: 4.2,
        keys,
    }
}

/// As wide as the largest keyboard there is a plugin for (24 units).
fn keyboard_layout() -> DeviceLayout {
    let mut keys = Vec::new();
    let mut row = |x: f32, y: f32, labels: &str| {
        let mut x = x;
        for label in labels.split(' ') {
            // "Tab:1.5": wider than one; "_:0.5": nothing.
            let (label, width) = match label.split_once(':') {
                Some((label, width)) => (label, width.parse().unwrap_or(1.)),
                None => (label, 1.),
            };
            if label != "_" {
                let id = label.to_lowercase();
                let taken = keys.iter().any(|k: &LayoutKey| k.id == id);
                let id = if taken { format!("{id}-{x}-{y}") } else { id };
                keys.push(LayoutKey::new(id, x, y, width, 1.).label(label));
            }
            x += width;
        }
    };
    row(5.5, 0., "G6 G7 G8 G9");
    row(
        0.,
        1.25,
        "Logo _:0.5 Esc _ F1 F2 F3 F4 _:0.5 F5 F6 F7 F8 _:0.5 F9 F10 F11 F12 _:0.25 PrtSc ScrLk Pause",
    );
    row(
        0.,
        2.75,
        "G1 _:0.5 ` 1 2 3 4 5 6 7 8 9 0 - = Backspace:2 _:0.25 Ins Home PgUp _:0.25 Num / * -",
    );
    row(
        0.,
        3.75,
        "G2 _:0.5 Tab:1.5 Q W E R T Y U I O P [ ] \\:1.5 _:0.25 Del End PgDn _:0.25 7 8 9",
    );
    row(
        0.,
        4.75,
        "G3 _:0.5 Caps:1.75 A S D F G H J K L ; ' Enter:2.25 _:3.5 4 5 6 +",
    );
    row(
        0.,
        5.75,
        "G4 _:0.5 Shift:2.25 Z X C V B N M , . / Shift:2.75 _:1.25 ↑ _:1.25 1 2 3",
    );
    row(
        0.,
        6.75,
        "G5 _:0.5 Ctrl:1.25 Win:1.25 Alt:1.25 Space:6.25 Alt:1.25 Win:1.25 Menu:1.25 Ctrl:1.25 \
         _:0.25 ← ↓ → _:0.25 0:2 .",
    );
    DeviceLayout {
        id: "keyboard".into(),
        width: 24.,
        height: 7.75,
        keys,
    }
}

/// Music, more or less.
fn levels(meter: usize, time: f32) -> Vec<f32> {
    let phase = meter as f32 * 0.7;
    let wave = |speed: f32, shift: f32| 0.5 + 0.5 * (time * speed + phase + shift).sin();
    (0..8)
        .map(|channel| {
            let shift = channel as f32 * 0.4;
            // Up to a little over full scale.
            1.05 * wave(9., shift).powi(3) * (0.3 + 0.7 * wave(0.8, 0.))
        })
        .collect()
}
