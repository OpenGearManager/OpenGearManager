// SPDX-License-Identifier: MIT
//! The equalizer: the response with bands to drag, their numbers, presets, and the import of
//! AutoEQ files. Every change is heard at once.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Entity, SharedString, Subscription, Task, TestSupportExt as _, WeakEntity,
    Window, div, px,
};
use ogm_mixer_model::model::{Band, BandKind, Effect, Eq, MAX_BANDS};

use super::parts::{Choice, LiveEvent, LiveInput, Place, error_line, number};
use crate::mixer_store::MixerStore;
use crate::model::autoeq::{ParsedEq, parse_parametric_eq};
use crate::model::eq::{
    BAND_KINDS, FREQ, GAIN, NEW_BAND, PRESETS, Q, RATE, add_band, apply_preset, band_text,
    clean_preamp, format_freq, format_gain, handle_db, has_gain, kind_label, preset_of,
    response_db, set_band,
};
use crate::model::mixer::is_eq;
use crate::platform::{self, FileFilter};
use crate::ui::{Notice, muted, notify};
use crate::widgets::curve::{Axis, Curve, CurveEvent, CurveLine, CurvePoint};

const HEIGHT: f32 = 240.;
/// The response is calculated at this many frequencies.
const SAMPLES: usize = 240;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Number {
    Freq,
    Gain,
    Q,
}

impl Number {
    const ALL: [Self; 3] = [Self::Freq, Self::Gain, Self::Q];

    fn of(self, band: &Band) -> f64 {
        match self {
            Self::Freq => band.freq,
            Self::Gain => band.gain_db,
            Self::Q => band.q,
        }
    }

    fn with(self, band: Band, value: f64) -> Band {
        match self {
            Self::Freq => Band {
                freq: value,
                ..band
            },
            Self::Gain => Band {
                gain_db: value,
                ..band
            },
            Self::Q => Band { q: value, ..band },
        }
    }

    /// For the arrow keys.
    fn step(self, now: f64) -> f64 {
        match self {
            Self::Freq => now * 0.05,
            Self::Gain => 0.5,
            Self::Q => 0.1,
        }
    }
}

struct Cell {
    input: Entity<LiveInput>,
    _events: Subscription,
}

pub struct EqEditor {
    mixer: Entity<MixerStore>,
    place: Place,
    curve: Entity<Curve>,
    /// The numbers of each band.
    cells: Vec<[Cell; 3]>,
    preamp: Cell,
    /// As shown now.
    eq: Eq,
}

impl EqEditor {
    pub fn new(
        label: String,
        place: Place,
        mixer: &Entity<MixerStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let frequencies = [
            (20., "20"),
            (50., "50"),
            (100., "100"),
            (200., "200"),
            (500., "500"),
            (1000., "1k"),
            (2000., "2k"),
            (5000., "5k"),
            (10_000., "10k"),
            (20_000., "20k"),
        ];
        let gains = [
            (-20., "-20"),
            (-10., "-10"),
            (0., "0"),
            (10., "+10"),
            (20., "+20"),
        ];
        let x = Axis::log(FREQ.min, FREQ.max)
            .ticks(frequencies)
            .format(|v| format_freq(v).into());
        let y = Axis::linear(GAIN.min, GAIN.max)
            .step(1., 0.1)
            .ticks(gains)
            .format(|v| format_gain(v).into());
        let curve = cx.new(|_| {
            Curve::new(label, x, y)
                .free()
                .third(Axis::log(Q.min, Q.max))
                .limits(0, MAX_BANDS)
                .height(px(HEIGHT))
        });
        cx.subscribe(&curve, |this, _, event, cx| this.dragged(*event, cx))
            .detach();
        cx.observe_in(mixer, window, |this, _, window, cx| this.sync(window, cx))
            .detach();
        let input = cx.new(|cx| {
            LiveInput::new("Preamp (dB)", "", window, cx)
                .numeric()
                .unit("dB")
        });
        let events = cx.subscribe(&input, |this, _, event, cx| {
            let event = event.clone();
            this.change(cx, |eq| {
                let next = clean_preamp(match event {
                    LiveEvent::Focus => return false,
                    LiveEvent::Commit(text) => number(&text).unwrap_or(eq.preamp_db),
                    LiveEvent::Step(by) => eq.preamp_db + by * 0.5,
                });
                std::mem::replace(&mut eq.preamp_db, next) != next
            });
        });
        let mut this = Self {
            mixer: mixer.clone(),
            place,
            curve,
            cells: Vec::new(),
            preamp: Cell {
                input,
                _events: events,
            },
            eq: crate::model::eq::flat_eq(),
        };
        this.sync(window, cx);
        this
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.place.find(self.mixer.read(cx), is_eq);
        let Some((_, _, Effect::Eq(eq))) = found else {
            return;
        };
        self.eq = eq;
        self.cells.truncate(self.eq.bands.len());
        while self.cells.len() < self.eq.bands.len() {
            let i = self.cells.len();
            let cells = Number::ALL.map(|n| Self::cell(i, n, window, cx));
            self.cells.push(cells);
        }
        let preamp = self.eq.preamp_db.to_string();
        (self.preamp.input).update(cx, |input, cx| input.show(preamp, None, window, cx));
        for (band, cells) in self.eq.bands.iter().zip(&self.cells) {
            for (n, cell) in Number::ALL.into_iter().zip(cells) {
                let text = n.of(band).to_string();
                (cell.input).update(cx, |input, cx| input.show(text, None, window, cx));
            }
        }
        self.draw(cx);
        cx.notify();
    }

    fn cell(i: usize, n: Number, window: &mut Window, cx: &mut Context<Self>) -> Cell {
        let (name, unit) = match n {
            Number::Freq => (format!("Frequency of band {} (Hz)", i + 1), Some("Hz")),
            Number::Gain => (format!("Gain of band {} (dB)", i + 1), Some("dB")),
            Number::Q => (format!("Q of band {}", i + 1), None),
        };
        let input = cx.new(|cx| {
            let input = LiveInput::new(name, "", window, cx).numeric();
            match unit {
                Some(unit) => input.unit(unit),
                None => input,
            }
        });
        let events = cx.subscribe(&input, move |this, _, event, cx| {
            if *event == LiveEvent::Focus {
                return this.select(Some(i), cx);
            }
            let event = event.clone();
            this.change(cx, |eq| {
                let Some(band) = eq.bands.get(i).copied() else {
                    return false;
                };
                let now = n.of(&band);
                let next = match event {
                    LiveEvent::Step(by) => now + by * n.step(now),
                    LiveEvent::Commit(text) => number(&text).unwrap_or(now),
                    LiveEvent::Focus => now,
                };
                set_band(eq, i, &n.with(band, next))
            });
        });
        Cell {
            input,
            _events: events,
        }
    }

    /// Points and lines, from the equalizer as it is now.
    fn draw(&self, cx: &mut Context<Self>) {
        let eq = &self.eq;
        let points = eq.bands.iter().enumerate().map(|(i, b)| {
            CurvePoint::new(b.freq, handle_db(eq, b))
                .z(b.q)
                .fixed_y(!has_gain(b.kind))
                .mark((i + 1).to_string())
                .name(format!("Band {}, {}", i + 1, kind_label(b.kind)))
                .text(band_text(b))
        });
        let points: Vec<_> = points.collect();
        self.curve.update(cx, |curve, cx| {
            let freqs = curve.x_axis().samples(SAMPLES);
            let line = |bands: &[Band], preamp| {
                let response = response_db(bands, preamp, &freqs, RATE);
                CurveLine::new(freqs.iter().copied().zip(response))
            };
            let one = curve.selected().and_then(|i| eq.bands.get(i));
            let mut lines: Vec<_> = one.map(|b| line(&[*b], 0.).dashed()).into_iter().collect();
            lines.push(line(&eq.bands, eq.preamp_db).fill_to(0.));
            curve.set_points(points, cx);
            curve.set_lines(lines, cx);
        });
    }

    /// `change` says if there is something to send.
    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Eq) -> bool) {
        let found = self.place.find(self.mixer.read(cx), is_eq);
        let Some((route, index, Effect::Eq(mut eq))) = found else {
            return;
        };
        if change(&mut eq) {
            let channel = self.place.channel.clone();
            self.mixer.update(cx, |mixer, cx| {
                mixer.set_effect(&channel, route, index, Effect::Eq(eq), cx);
            });
        } else {
            // What was typed may have been rounded to what it was.
            cx.notify();
        }
    }

    fn dragged(&mut self, event: CurveEvent, cx: &mut Context<Self>) {
        let point = |i: usize| self.curve.read(cx).points().get(i).cloned();
        match event {
            CurveEvent::Change(i) => {
                let Some(p) = point(i) else { return };
                self.change(cx, |eq| {
                    let Some(band) = eq.bands.get(i).copied() else {
                        return false;
                    };
                    let next = Band {
                        freq: p.x,
                        q: p.z,
                        gain_db: if has_gain(band.kind) {
                            p.y - eq.preamp_db
                        } else {
                            band.gain_db
                        },
                        ..band
                    };
                    set_band(eq, i, &next)
                });
                // Back to rounded values, also if they are the same as before.
                self.draw(cx);
            }
            CurveEvent::Add(i) => {
                let Some(p) = point(i) else { return };
                self.change(cx, |eq| {
                    let band = Band {
                        freq: p.x,
                        gain_db: p.y - eq.preamp_db,
                        ..NEW_BAND
                    };
                    add_band(eq, &band).is_some()
                });
            }
            CurveEvent::Remove(i) => self.change(cx, |eq| {
                let there = i < eq.bands.len();
                if there {
                    eq.bands.remove(i);
                }
                there
            }),
            CurveEvent::Select(_) => {
                self.draw(cx);
                cx.notify();
            }
            CurveEvent::Release => {}
        }
    }

    fn select(&mut self, band: Option<usize>, cx: &mut Context<Self>) {
        self.curve
            .update(cx, |curve, cx| curve.set_selected(band, cx));
        self.draw(cx);
        cx.notify();
    }

    fn head(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let preset = preset_of(&self.eq).map(|p| p.id);
        let presets = PRESETS.iter().map(|p| (p.id, p.label.into())).collect();
        let this = cx.weak_entity();
        let pick = move |id: &'static str, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.select(None, cx);
                this.change(cx, |eq| {
                    let Some(preset) = PRESETS.iter().find(|p| p.id == id) else {
                        return false;
                    };
                    apply_preset(eq, preset);
                    true
                });
            });
        };
        let this = cx.weak_entity();
        h_flex()
            .flex_wrap()
            .gap_x_4()
            .gap_y_2()
            .child(
                Switch::new("eq-on")
                    .checked(self.eq.enabled)
                    .label("On")
                    .accessibility_label("Equalizer on")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.change(cx, |eq| std::mem::replace(&mut eq.enabled, on) != on);
                    })),
            )
            .child(div().w(px(148.)).child(
                Choice::new("eq-preset", "Preset", preset, presets, pick).placeholder("Custom"),
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(muted("Preamp", cx))
                    .child(div().w(px(88.)).child(self.preamp.input.clone())),
            )
            .child(
                Button::new("import-eq")
                    .outline()
                    .icon(IconName::FileText)
                    .label("Import AutoEQ…")
                    .on_click(move |_, window, cx| import_dialog(this.clone(), window, cx)),
            )
    }

    fn row(&self, i: usize, band: Band, cx: &mut Context<Self>) -> Div {
        let selected = self.curve.read(cx).selected() == Some(i);
        let kinds = BAND_KINDS.map(|k| (k, kind_label(k).into())).to_vec();
        let this = cx.weak_entity();
        let pick = move |kind: BandKind, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.select(Some(i), cx);
                this.change(cx, |eq| {
                    let Some(band) = eq.bands.get(i).copied() else {
                        return false;
                    };
                    set_band(eq, i, &Band { kind, ..band })
                });
            });
        };
        let [freq, gain, q] = &self.cells[i];
        let no_gain = h_flex().h_8().px_3().child(muted("–", cx));
        columns(
            h_flex()
                .h_8()
                .child(muted((i + 1).to_string(), cx).text_xs()),
            Choice::new(
                SharedString::from(format!("kind-{i}")),
                format!("Type of band {}", i + 1),
                Some(band.kind),
                kinds,
                pick,
            ),
            freq.input.clone(),
            div().map(|this| {
                if has_gain(band.kind) {
                    this.child(gain.input.clone())
                } else {
                    this.child(no_gain)
                }
            }),
            q.input.clone(),
            Button::new(SharedString::from(format!("remove-band-{i}")))
                .ghost()
                .icon(IconName::Trash)
                .accessibility_label(format!("Remove band {}", i + 1))
                .tooltip("Remove this band")
                .on_click(cx.listener(move |this, _, window, cx| {
                    (this.curve).update(cx, |curve, cx| curve.remove(i, window, cx));
                })),
        )
        .rounded(cx.theme().radius)
        .when(selected, |this| this.bg(cx.theme().muted))
    }

    fn table(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.eq.bands.is_empty() {
            return None;
        }
        let bands = self.eq.bands.iter().copied().enumerate();
        let rows: Vec<_> = bands.map(|(i, band)| self.row(i, band, cx)).collect();
        let head = |text| muted(text, cx).text_xs();
        Some(
            v_flex()
                .gap_1()
                .child(columns(
                    head("#"),
                    head("Type"),
                    head("Frequency"),
                    head("Gain"),
                    head("Q"),
                    div().w_8(),
                ))
                .children(rows),
        )
    }
}

/// One line of the table of bands.
fn columns(
    number: impl IntoElement,
    kind: impl IntoElement,
    freq: impl IntoElement,
    gain: impl IntoElement,
    q: impl IntoElement,
    remove: impl IntoElement,
) -> Div {
    let wide =
        |part: gpui_kit::AnyElement| div().flex_1().flex_basis(px(90.)).min_w_0().child(part);
    h_flex()
        .w_full()
        .items_start()
        .gap_1p5()
        .px_1()
        .child(div().w_4().flex_shrink_0().child(number))
        .child(wide(kind.into_any_element()).flex_basis(px(118.)))
        .child(wide(freq.into_any_element()))
        .child(wide(gain.into_any_element()))
        .child(wide(q.into_any_element()).flex_basis(px(56.)))
        .child(div().flex_shrink_0().child(remove))
}

impl Render for EqEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.eq.bands.len();
        v_flex()
            .id("eq-editor")
            .test_support()
            .w_full()
            .min_w_0()
            .gap_3()
            .child(self.head(cx))
            .child(
                div()
                    .when(!self.eq.enabled, |this| this.opacity(0.6))
                    .child(self.curve.clone()),
            )
            .children(self.table(cx))
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(
                        Button::new("add-band")
                            .outline()
                            .icon(IconName::Plus)
                            .label("Add band")
                            .disabled(count >= MAX_BANDS)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let y = this.eq.preamp_db;
                                (this.curve).update(cx, |curve, cx| {
                                    curve.add_at(NEW_BAND.freq, y, window, cx);
                                });
                            })),
                    )
                    .child(
                        muted(
                            format!(
                                "{count} of {MAX_BANDS}. Drag a point for frequency and gain; the \
                                 wheel, or Shift and dragging, changes its Q. Double-click the \
                                 graph to add one."
                            ),
                            cx,
                        )
                        .text_xs()
                        .flex_1()
                        .min_w_0(),
                    ),
            )
    }
}

// ---- AutoEQ

fn import_dialog(editor: WeakEntity<EqEditor>, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| ImportEq::new(editor, window, cx));
    let text = form.read(cx).text.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Import from AutoEQ")
            .w(px(520.))
            // Only its buttons close it.
            .on_ok(|_, _, _| false)
            .child(form.clone())
    });
    text.update(cx, |text, cx| text.focus(window, cx));
}

struct ImportEq {
    editor: WeakEntity<EqEditor>,
    text: Entity<TextareaState>,
    error: Option<SharedString>,
    picking: Option<Task<()>>,
}

impl ImportEq {
    fn new(editor: WeakEntity<EqEditor>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let example = "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.2 dB Q 0.70";
        let text = cx.new(|cx| TextareaState::new(window, cx).placeholder(example));
        cx.subscribe(&text, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.error = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            editor,
            text,
            error: None,
            picking: None,
        }
    }

    fn import(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ParsedEq {
            preamp_db,
            bands,
            notes,
        } = match parse_parametric_eq(text) {
            Ok(parsed) => parsed,
            Err(e) => {
                self.error = Some(e.into());
                return cx.notify();
            }
        };
        let count = bands.len();
        let _ = self.editor.update(cx, |editor, cx| {
            editor.select(None, cx);
            editor.change(cx, |eq| {
                eq.preamp_db = preamp_db;
                eq.bands = bands;
                true
            });
        });
        let done = format!(
            "Imported {count} band{}.",
            if count == 1 { "" } else { "s" }
        );
        let note = if notes.is_empty() {
            Notice::success(done)
        } else {
            Notice::info(format!("{done} {}.", notes.join(". ")))
        };
        window.close_dialog(cx);
        notify(note, cx);
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.picking = Some(cx.spawn_in(window, async move |this, cx| {
            let filter = FileFilter::new("Open a ParametricEQ.txt file", &["txt"]);
            let picked = platform::pick_file(filter, cx).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.picking = None;
                match picked {
                    Ok(Some(file)) => {
                        let text = String::from_utf8_lossy(&file.bytes).into_owned();
                        this.import(&text, window, cx);
                    }
                    Ok(None) => {}
                    Err(e) => this.error = Some(e.into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for ImportEq {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.text.read(cx).value().trim().is_empty();
        let mono = cx.theme().mono_font_family.clone();
        v_flex()
            .id("import-eq-form")
            .test_support()
            .gap_3()
            .child(muted(
                "Paste the “ParametricEQ.txt” of your headphones from AutoEQ, or open the file. \
                 It replaces the bands there are now.",
                cx,
            ))
            .child(
                Textarea::new(&self.text)
                    .h(px(150.))
                    .font_family(mono)
                    .text_xs()
                    .aria_label("AutoEQ text"),
            )
            .children(
                self.error
                    .clone()
                    .map(|text| error_line("import-error", text, cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-eq-file")
                            .outline()
                            .icon(IconName::FolderOpen)
                            .label("Open a file…")
                            .loading(self.picking.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.open(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel-import")
                            .outline()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("import")
                            .primary()
                            .label("Import")
                            .disabled(empty)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let text = this.text.read(cx).value();
                                this.import(&text, window, cx);
                            })),
                    ),
            )
    }
}
