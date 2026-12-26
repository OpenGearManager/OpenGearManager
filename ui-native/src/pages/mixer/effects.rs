// SPDX-License-Identifier: MIT
//! The effects of a device, or those of the whole channel beside its equalizer.

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Role, SharedString, Subscription, TestSupportExt as _,
    Window, div, px,
};
use ogm_mixer_model::backend::HrirKind;
use ogm_mixer_model::model::{Effect, Surround};

use super::eq::EqEditor;
use super::parts::{Choice, LiveEvent, LiveInput, LiveSlider, Place, ask};
use crate::mixer_store::MixerStore;
use crate::model::eq::{GAIN, format_gain};
use crate::model::mixer::{hrir_problem, is_eq, is_surround, update_effects};
use crate::ui::{cut, muted};

/// The rows of one place, by the kind of effect.
pub struct EffectRows {
    mixer: Entity<MixerStore>,
    place: Place,
    /// For the equalizer: "Equalizer of Game on Headset".
    label: String,
    rows: HashMap<String, Entity<EffectRow>>,
}

impl EffectRows {
    pub fn new(mixer: &Entity<MixerStore>, place: Place, label: String) -> Self {
        Self {
            mixer: mixer.clone(),
            place,
            label,
            rows: HashMap::new(),
        }
    }

    /// Rows for the effects that `fit`.
    pub fn show(
        &mut self,
        fits: impl Fn(&Effect) -> bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Entity<EffectRow>> {
        let document = self.mixer.read(cx).document().cloned();
        let effects = (document.as_ref()).and_then(|d| Some(self.place.effects(d)?.1));
        let effects = effects.unwrap_or_default();
        self.rows
            .retain(|kind, _| effects.iter().any(|e| e.kind() == kind));
        let mut list = Vec::new();
        for effect in effects.iter().filter(|e| fits(e)) {
            let row = self
                .rows
                .entry(effect.kind().to_owned())
                .or_insert_with(|| {
                    let (mixer, place) = (self.mixer.clone(), self.place.clone());
                    let label = self.label.clone();
                    cx.new(|cx| EffectRow::new(effect.kind(), label, place, mixer, window, cx))
                });
            list.push(row.clone());
        }
        list
    }
}

pub struct EffectRow {
    mixer: Entity<MixerStore>,
    place: Place,
    kind: String,
    label: String,
    /// The equalizer, while it is open.
    editor: Option<Entity<EqEditor>>,
    loudness: LiveSlider,
    file: Entity<LiveInput>,
    /// The user wants another file than those listed.
    typing: bool,
    _file_events: Subscription,
}

impl EffectRow {
    fn new(
        kind: &str,
        label: String,
        place: Place,
        mixer: Entity<MixerStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&mixer, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        })
        .detach();
        let loudness = LiveSlider::new(
            (GAIN.min as f32, GAIN.max as f32),
            |this: &mut Self, gain_db, cx| {
                this.surround(cx, |s| s.gain_db = gain_db);
            },
            cx,
        );
        let file = cx.new(|cx| {
            LiveInput::new(
                "Surround file",
                "/usr/share/libmysofa/default.sofa",
                window,
                cx,
            )
            .mono()
        });
        let events = cx.subscribe(&file, |this, _, event, cx| {
            if let LiveEvent::Commit(path) = event {
                this.set_file(path.trim(), cx);
            }
        });
        let mut this = Self {
            mixer,
            place,
            kind: kind.to_owned(),
            label,
            editor: None,
            loudness,
            file,
            typing: false,
            _file_events: events,
        };
        this.sync(window, cx);
        this
    }

    fn found(&self, cx: &App) -> Option<(Option<usize>, usize, Effect)> {
        let mixer = self.mixer.read(cx);
        let (route, effects) = self.place.effects(mixer.document()?)?;
        let index = effects.iter().position(|e| e.kind() == self.kind)?;
        Some((route, index, effects[index].clone()))
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, _, Effect::Surround(s))) = self.found(cx) {
            self.loudness.show(s.gain_db, window, cx);
            (self.file).update(cx, |file, cx| file.show(s.hrir, None, window, cx));
        }
    }

    fn surround(&self, cx: &mut Context<Self>, change: impl FnOnce(&mut Surround)) {
        let Some((route, index, Effect::Surround(mut s))) = self.found(cx) else {
            return;
        };
        change(&mut s);
        let channel = self.place.channel.clone();
        self.mixer.update(cx, |mixer, cx| {
            mixer.set_effect(&channel, route, index, Effect::Surround(s), cx);
        });
    }

    fn set_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.typing = false;
        if !path.is_empty() {
            let path = path.to_owned();
            self.surround(cx, |s| s.hrir = path);
        }
        cx.notify();
    }

    fn remove(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (place, kind) = (self.place.clone(), self.kind.clone());
        let mixer = self.mixer.clone();
        let remove = move |_: &mut Window, cx: &mut App| {
            let (place, kind) = (place.clone(), kind.clone());
            let edit = move |d: &mut _| {
                update_effects(d, &place.channel, place.device.as_deref(), |list| {
                    list.retain(|e| e.kind() != kind);
                });
            };
            mixer.update(cx, |m, cx| m.edit(edit, cx)).detach();
        };
        let title = "Remove this effect?".to_owned();
        let text = "Its settings are lost. Switch it off to keep them.".to_owned();
        ask(title, text, "Remove", true, remove, window, cx);
    }

    fn toggle_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor = match self.editor {
            Some(_) => None,
            None => {
                let (label, place, mixer) = (&self.label, &self.place, &self.mixer);
                let editor =
                    cx.new(|cx| EqEditor::new(label.clone(), place.clone(), mixer, window, cx));
                Some(editor)
            }
        };
        cx.notify();
    }

    fn file(&self, s: &Surround, cx: &mut Context<Self>) -> AnyElement {
        let mixer = self.mixer.read(cx);
        let Some(files) = mixer.hrirs().filter(|_| !self.typing) else {
            return v_flex()
                .gap_1()
                .child(self.file.clone())
                .child(
                    muted(
                        "The full path of a .sofa or HeSuVi .wav file, then Enter.",
                        cx,
                    )
                    .text_xs(),
                )
                .into_any_element();
        };
        // What does not work is explained below, not offered. `None`: another file.
        let mut options: Vec<(Option<String>, SharedString)> = files
            .iter()
            .filter(|f| f.error.is_none())
            .map(|f| {
                let kind = match f.kind {
                    HrirKind::Sofa => "SOFA",
                    HrirKind::HeSuVi => "HeSuVi",
                };
                (Some(f.path.clone()), format!("{} ({kind})", f.name).into())
            })
            .collect();
        let current = Some(s.hrir.clone());
        if options.iter().all(|(path, _)| *path != current) {
            options.insert(0, (current.clone(), file_name(&s.hrir).to_owned().into()));
        }
        options.push((None, "Another file…".into()));
        let this = cx.weak_entity();
        let pick = move |path: Option<String>, window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| match path {
                Some(path) => this.set_file(&path, cx),
                None => {
                    this.typing = true;
                    cx.notify();
                    let file = this.file.clone();
                    // The menu gives the focus back when it closes.
                    window.defer(cx, move |window, cx| {
                        file.update(cx, |file, cx| file.focus(window, cx));
                    });
                }
            });
        };
        Choice::new(
            "surround-file",
            "Surround file",
            Some(current),
            options,
            pick,
        )
        .into_any_element()
    }

    fn surround_settings(&self, s: &Surround, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mixer = self.mixer.read(cx);
        let problem = mixer.probe().and_then(|p| hrir_problem(p, &s.hrir));
        let broken = mixer.hrirs().unwrap_or_default().iter();
        let broken: Vec<String> = broken
            .filter_map(|f| {
                let error = f.error.as_ref()?;
                Some(format!("{} cannot be used: {error}", file_name(&f.path)))
            })
            .collect();
        let mut list = vec![self.file(s, cx)];
        list.extend(problem.map(|text| {
            div()
                .text_sm()
                .text_color(cx.theme().warning)
                .child(text)
                .into_any_element()
        }));
        let slider = self.loudness.slider("Loudness of virtual surround in dB");
        list.push(
            h_flex()
                .gap_3()
                .child(muted("Loudness", cx))
                .child(div().flex_1().min_w(px(96.)).px_2().child(slider))
                .child(
                    div()
                        .w_12()
                        .text_right()
                        .text_sm()
                        .child(format_gain(s.gain_db)),
                )
                .into_any_element(),
        );
        if s.gain_db > 0. {
            let text = "Louder than 0 dB, loud scenes may distort.";
            list.push(muted(text, cx).text_xs().into_any_element());
        }
        let broken = broken.into_iter();
        list.extend(broken.map(|text| muted(text, cx).text_xs().into_any_element()));
        list
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').find(|p| !p.is_empty()).unwrap_or(path)
}

impl Render for EffectRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((route, index, effect)) = self.found(cx) else {
            return div().into_any_element();
        };
        let known = is_eq(&effect) || is_surround(&effect);
        let name: SharedString = match &effect {
            Effect::Eq(_) => "Equalizer".into(),
            Effect::Surround(_) => "Virtual surround".into(),
            Effect::Unknown(_) => self.kind.clone().into(),
        };
        let enabled = match &effect {
            Effect::Eq(eq) => eq.enabled,
            Effect::Surround(s) => s.enabled,
            Effect::Unknown(map) => map.get("enabled").and_then(|v| v.as_bool()) != Some(false),
        };
        let open = self.editor.is_some();
        let settings = match &effect {
            Effect::Surround(s) => self.surround_settings(s, cx),
            _ => Vec::new(),
        };
        v_flex()
            .id(SharedString::from(format!("effect-{}", self.kind)))
            .test_support()
            .role(Role::Group)
            .aria_label(name.clone())
            .gap_2()
            .p_2()
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted.opacity(0.5))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Switch::new("effect-on")
                            .small()
                            .checked(enabled)
                            .disabled(!known)
                            .accessibility_label(format!("{name} on"))
                            .on_change(cx.listener(move |this, on: &bool, _, cx| {
                                let (on, channel) = (*on, this.place.channel.clone());
                                this.mixer.update(cx, |m, cx| {
                                    m.set_effect_enabled(&channel, route, index, on, cx);
                                });
                            })),
                    )
                    .child(cut(name.clone()).flex_1().text_sm())
                    .when(!known, |this| {
                        this.child(muted("not known to this version", cx).text_xs())
                    })
                    .when(is_eq(&effect), |this| {
                        let text = if open { "Hide" } else { "Edit" };
                        this.child(
                            Button::new("edit-effect")
                                .outline()
                                .small()
                                .label(text)
                                .aria_expanded(open)
                                .accessibility_label(format!("{text} the equalizer"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_editor(window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("remove-effect")
                            .ghost()
                            .small()
                            .icon(IconName::Trash)
                            .accessibility_label(format!("Remove {name}"))
                            .tooltip("Remove")
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    ),
            )
            .children(settings)
            .children(self.editor.clone())
            .into_any_element()
    }
}
