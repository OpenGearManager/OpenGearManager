// SPDX-License-Identifier: MIT
//! Every program that plays or records with its channel and why, the rules in their order,
//! and where programs go that no rule matches.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, EventEmitter, KeyDownEvent, Role, ScrollHandle,
    SharedString, Subscription, Task, TestSupportExt as _, Window, div, px,
};
use ogm_mixer_model::model::{Direction, Document, Program, Rule, StreamStatus};

use super::parts::{Choice, card, field_error, labelled};
use super::program::letter;
use crate::model::mixer::{
    ProgramKey, Step, move_rule, placement_text, remove_rule, rule_text, set_rule, stream_name,
};
use crate::state::AppState;
use crate::ui::{cut, muted, scroll_area};

/// Which rule is in the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Editing {
    /// By its place in the list.
    Rule(usize),
    New,
}

pub struct ProgramsView {
    state: AppState,
    scroll: ScrollHandle,
    form: Option<(Editing, Entity<RuleForm>, Subscription)>,
}

impl ProgramsView {
    pub fn new(state: &AppState, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state.mixer, |_, _, cx| cx.notify()).detach();
        Self {
            state: state.clone(),
            scroll: ScrollHandle::default(),
            form: None,
        }
    }

    fn edit(&self, change: impl Fn(&mut Document) + 'static, cx: &mut App) -> Task<bool> {
        self.state.mixer.update(cx, |m, cx| m.edit(change, cx))
    }

    /// Channels to choose from; `None`: both directions.
    fn channels(&self, direction: Option<Direction>, cx: &App) -> Vec<(String, SharedString)> {
        let mixer = self.state.mixer.read(cx);
        let channels = mixer.document().into_iter().flat_map(|d| &d.channels);
        channels
            .filter(|c| direction.is_none_or(|d| c.direction == d))
            .map(|c| (c.id.clone(), c.name.clone().into()))
            .collect()
    }

    // ---- programs

    fn stream(&self, d: &Document, s: &StreamStatus, cx: &App) -> AnyElement {
        let name = SharedString::from(stream_name(s));
        let what = match s.direction {
            Direction::Input => "records",
            Direction::Output => "plays",
        };
        let program = s.program.flatpak.clone().or(s.program.binary.clone());
        let pid = s.pid.map(|pid| format!("pid {pid}"));
        let details = [Some(what.to_owned()), program, pid].into_iter().flatten();
        let details = details.collect::<Vec<_>>().join(" · ");
        let (mixer, stream) = (self.state.mixer.clone(), s.clone());
        let pick = move |id: String, _: &mut Window, cx: &mut App| {
            mixer.update(cx, |m, cx| m.move_program(&stream, &id, false, cx));
        };
        let always = s.channel.clone().filter(|_| s.rule.is_none()).map(|id| {
            let (mixer, stream) = (self.state.mixer.clone(), s.clone());
            Button::new(SharedString::from(format!("always-{}", s.id)))
                .outline()
                .small()
                .label("Always")
                .accessibility_label(format!("Always send {name} to this channel"))
                .tooltip("Add a rule for this program")
                .on_click(move |_, _, cx| {
                    mixer.update(cx, |m, cx| m.move_program(&stream, &id, true, cx));
                })
        });
        h_flex()
            .id(SharedString::from(format!("stream-{}", s.id)))
            .test_support()
            .role(Role::Group)
            .aria_label(name.clone())
            .items_start()
            .flex_wrap()
            .gap_x_3()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(h_flex().h_8().child(letter(s, cx).size_6()))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(110.))
                    .child(cut(name.clone()).text_sm().font_medium())
                    .child(
                        cut(details)
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(muted(placement_text(d, s), cx).text_xs()),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(h_flex().h_8().children(always))
                    .child(
                        div().w(px(148.)).flex_shrink_0().child(
                            Choice::new(
                                SharedString::from(format!("channel-{}", s.id)),
                                format!("Channel of {name}"),
                                s.channel.clone(),
                                self.channels(Some(s.direction), cx),
                                pick,
                            )
                            .placeholder("None"),
                        ),
                    ),
            )
            .into_any_element()
    }

    // ---- rules

    fn open(&mut self, what: Editing, window: &mut Window, cx: &mut Context<Self>) {
        let mixer = self.state.mixer.read(cx);
        let Some(d) = mixer.document() else { return };
        let old = match what {
            Editing::Rule(n) => d.rules.get(n).cloned(),
            Editing::New => None,
        };
        let first = d.channels.first().map(|c| c.id.clone());
        let rule = old.clone().unwrap_or_else(|| Rule {
            channel: first.unwrap_or_default(),
            program: Program::default(),
        });
        let form = cx.new(|cx| RuleForm::new(rule, &self.state, window, cx));
        let events = cx.subscribe(&form, move |this, form, event, cx| {
            let FormEvent::Save(next) = event else {
                this.form = None;
                return cx.notify();
            };
            let next = next.clone();
            let saved = match (what, old.clone()) {
                (Editing::Rule(n), Some(old)) => {
                    this.edit(move |d| set_rule(d, n, &old, next.clone()), cx)
                }
                _ => this.edit(move |d| d.rules.push(next.clone()), cx),
            };
            // The form stays with what was typed if the rule is refused.
            let form = form.downgrade();
            cx.spawn(async move |this, cx| {
                if !saved.await {
                    let _ = form.update(cx, |form, _| form.saving = false);
                } else {
                    let _ = this.update(cx, |this, cx| {
                        let own = |f: &Entity<RuleForm>| form.entity_id() == f.entity_id();
                        if this.form.as_ref().is_some_and(|(_, f, _)| own(f)) {
                            this.form = None;
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        });
        let field = form.read(cx).fields[0].clone();
        field.update(cx, |field, cx| field.focus(window, cx));
        self.form = Some((what, form, events));
        cx.notify();
    }

    fn form(&self, what: Editing) -> Option<Entity<RuleForm>> {
        let (open, form, _) = self.form.as_ref()?;
        (*open == what).then(|| form.clone())
    }

    fn rule(
        &self,
        d: &Document,
        n: usize,
        rule: &Rule,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let channel = (d.channel(&rule.channel)).map_or(&rule.channel, |c| &c.name);
        let text = rule_text(&rule.program);
        let number = n + 1;
        let button = |id: &str, icon, name: &'static str, off| {
            Button::new(SharedString::from(format!("{id}-{n}")))
                .ghost()
                .small()
                .icon(icon)
                .accessibility_label(format!("{name} rule {number}"))
                .tooltip(name)
                .disabled(off)
        };
        let step = |by: Step| {
            let rule = rule.clone();
            cx.listener(move |this, _, _, cx| {
                this.form = None;
                let rule = rule.clone();
                this.edit(move |d| move_rule(d, n, &rule, by), cx).detach();
            })
        };
        let removed = rule.clone();
        h_flex()
            .gap_2()
            .text_sm()
            .child(muted(number.to_string(), cx).text_xs().w_4())
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_x_1p5()
                    .child(div().min_w_0().child(text))
                    .child(muted("to", cx))
                    .child(div().font_medium().child(channel.clone())),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .child(
                        button("up", IconName::ArrowUp, "Move up", n == 0)
                            .on_click(step(Step::Earlier)),
                    )
                    .child(
                        button(
                            "down",
                            IconName::ArrowDown,
                            "Move down",
                            number == d.rules.len(),
                        )
                        .on_click(step(Step::Later)),
                    )
                    .child(
                        button("edit", IconName::Pencil, "Edit", false).on_click(cx.listener(
                            move |this, _, window, cx| this.open(Editing::Rule(n), window, cx),
                        )),
                    )
                    .child(button("delete", IconName::Trash, "Delete", false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.form = None;
                            let rule = removed.clone();
                            this.edit(move |d| remove_rule(d, n, &rule), cx).detach();
                        }),
                    )),
            )
    }

    fn rules(&self, d: &Document, cx: &mut Context<Self>) -> Div {
        let mut list: Vec<AnyElement> = Vec::new();
        for (n, rule) in d.rules.iter().enumerate() {
            let content = match self.form(Editing::Rule(n)) {
                Some(form) => form.into_any_element(),
                None => self.rule(d, n, rule, cx).into_any_element(),
            };
            let error = field_error(&format!("rules[{n}]"), self.state.mixer.read(cx), cx);
            let row = v_flex()
                .id(SharedString::from(format!("rule-{n}")))
                .test_support()
                .gap_1()
                .px_3()
                .py_1p5()
                .when(n > 0, |this| this.border_t_1())
                .border_color(cx.theme().border)
                .child(content)
                .children(error);
            list.push(row.into_any_element());
        }
        let about = "The first rule that matches a program decides. In a rule, * stands for any \
                     text.";
        let new = match self.form(Editing::New) {
            Some(form) => {
                let path = format!("rules[{}]", d.rules.len());
                let error = field_error(&path, self.state.mixer.read(cx), cx);
                v_flex()
                    .p_3()
                    .gap_2()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .child(form)
                    .children(error)
            }
            None => h_flex().child(
                Button::new("add-rule")
                    .outline()
                    .icon(IconName::Plus)
                    .label("Add rule")
                    .disabled(d.channels.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open(Editing::New, window, cx);
                    })),
            ),
        };
        card("Rules", Some(about), cx)
            .child(
                v_flex()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .when(list.is_empty(), |this| {
                        let text = "No rules: every program goes to the default channel.";
                        this.child(muted(text, cx).p_3())
                    })
                    .children(list),
            )
            .child(new)
    }

    // ---- without a rule

    fn default_channel(
        &self,
        d: &Document,
        direction: Direction,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (key, label, now) = match direction {
            Direction::Output => ("default_output", "Playing", &d.default_output),
            Direction::Input => ("default_input", "Recording", &d.default_input),
        };
        let mut options = vec![(String::new(), "Leave them alone".into())];
        options.extend(self.channels(Some(direction), cx));
        let this = cx.weak_entity();
        let pick = move |id: String, _: &mut Window, cx: &mut App| {
            let change = move |d: &mut Document| match direction {
                Direction::Output => d.default_output.clone_from(&id),
                Direction::Input => d.default_input.clone_from(&id),
            };
            let _ = this.update(cx, |this, cx| this.edit(change, cx).detach());
        };
        let name = format!(
            "Channel for programs {} without a rule",
            label.to_lowercase()
        );
        let error = field_error(key, self.state.mixer.read(cx), cx);
        let control = v_flex()
            .gap_1()
            .child(Choice::new(key, name, Some(now.clone()), options, pick))
            .children(error);
        labelled(label, control, cx)
    }

    fn defaults(&self, d: &Document, cx: &mut Context<Self>) -> Div {
        let title = "Make these channels the system's default output and microphone";
        let about = "Only while the mixer is on. New programs then start in them at once. A \
                     device whose channel is not chosen stays as it is.";
        card("Programs without a rule", None, cx)
            .child(self.default_channel(d, Direction::Output, cx))
            .child(self.default_channel(d, Direction::Input, cx))
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(
                        Switch::new("take-default")
                            .checked(d.take_default)
                            .disabled(d.default_output.is_empty() && d.default_input.is_empty())
                            .accessibility_label(title)
                            .on_change(cx.listener(|this, on: &bool, _, cx| {
                                let on = *on;
                                this.edit(move |d| d.take_default = on, cx).detach();
                            })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().text_sm().child(title))
                            .child(muted(about, cx).text_xs()),
                    ),
            )
    }
}

impl Render for ProgramsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mixer = self.state.mixer.read(cx);
        let Some(d) = mixer.document().cloned() else {
            return div().into_any_element();
        };
        let streams = mixer.streams().iter();
        let streams: Vec<_> = streams.map(|s| self.stream(&d, s, cx)).collect();
        let programs = card("Programs", Some("What plays or records now."), cx)
            .when(streams.is_empty(), |this| {
                this.child(muted("No program plays or records now.", cx))
            })
            .child(v_flex().children(streams));
        let column = || {
            v_flex()
                .flex_1()
                .flex_basis(px(420.))
                .min_w(px(420.))
                .gap_4()
        };
        v_flex()
            .size_full()
            .child(scroll_area(
                "mixer-programs",
                &self.scroll,
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_4()
                    .px_6()
                    .pb_6()
                    .child(column().child(programs))
                    .child(
                        column()
                            .child(self.rules(&d, cx))
                            .child(self.defaults(&d, cx)),
                    ),
            ))
            .into_any_element()
    }
}

// ---- the form

#[derive(Debug, Clone, PartialEq)]
enum FormEvent {
    Save(Rule),
    Cancel,
}

fn hint(key: ProgramKey) -> &'static str {
    match key {
        ProgramKey::Binary => "firefox, or game*.exe",
        ProgramKey::App => "as the program calls itself",
        ProgramKey::Flatpak => "com.spotify.Client",
        ProgramKey::SteamApp => "730",
    }
}

struct RuleForm {
    state: AppState,
    /// In the order of [`ProgramKey::ALL`].
    fields: [Entity<InputState>; 4],
    channel: String,
    /// Until the answer: a second Enter must not add the rule again.
    saving: bool,
}

impl EventEmitter<FormEvent> for RuleForm {}

impl RuleForm {
    fn new(rule: Rule, state: &AppState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = ProgramKey::ALL.map(|key| {
            let value = key.of(&rule.program).unwrap_or_default().to_owned();
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint(key))
                    .default_value(value)
            });
            cx.subscribe(&field, |this, _, event, cx| match event {
                InputEvent::PressEnter { .. } => this.save(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
            field
        });
        Self {
            saving: false,
            state: state.clone(),
            fields,
            channel: rule.channel,
        }
    }

    fn rule(&self, cx: &App) -> Rule {
        let mut program = Program::default();
        for (key, field) in ProgramKey::ALL.into_iter().zip(&self.fields) {
            key.set(&mut program, field.read(cx).value().trim());
        }
        Rule {
            channel: self.channel.clone(),
            program,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let rule = self.rule(cx);
        if !rule.program.is_empty() && !self.saving {
            self.saving = true;
            cx.emit(FormEvent::Save(rule));
        }
    }
}

impl Render for RuleForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mixer = self.state.mixer.read(cx);
        let channels = mixer.document().into_iter().flat_map(|d| &d.channels);
        let channels: Vec<(String, SharedString)> = channels
            .map(|c| (c.id.clone(), c.name.clone().into()))
            .collect();
        let this = cx.weak_entity();
        let pick = move |id: String, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.channel = id;
                cx.notify();
            });
        };
        let empty = self.rule(cx).program.is_empty();
        let fields = ProgramKey::ALL.into_iter().zip(&self.fields);
        let fields: Vec<_> = fields
            .map(|(key, field)| {
                let label = key.label();
                let id =
                    SharedString::from(format!("rule-{}", label.to_lowercase().replace(' ', "-")));
                let input = Input::new(field).id(id).aria_label(label);
                wide_label(label, input, cx)
            })
            .collect();
        v_flex()
            .id("rule-form")
            .test_support()
            .py_1()
            .gap_2()
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(FormEvent::Cancel);
                }
            }))
            .children(fields)
            .child(wide_label(
                "Channel",
                Choice::new(
                    "rule-channel",
                    "Channel",
                    Some(self.channel.clone()),
                    channels,
                    pick,
                ),
                cx,
            ))
            .child(muted("Everything filled in must match.", cx).text_xs())
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-rule")
                            .primary()
                            .label("Save rule")
                            .disabled(empty)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .child(
                        Button::new("cancel-rule")
                            .outline()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancel))),
                    ),
            )
    }
}

fn wide_label(label: &'static str, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_3()
        .child(muted(label, cx).w_20().flex_shrink_0())
        .child(div().flex_1().min_w_0().child(control))
}
