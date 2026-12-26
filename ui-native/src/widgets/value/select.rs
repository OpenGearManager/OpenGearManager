// SPDX-License-Identifier: MIT
//! One of several: buttons side by side for a few short ones, else a list to open, with a
//! search when it is long.

use std::rc::Rc;

use gpui_kit::component::button::{Toggle, ToggleGroup, ToggleVariants as _};
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, SharedString, Subscription, Window, div, px};
use ogm_plugin_api::schema::{EnumOption, Field, Kind, Widget};
use serde_json::{Value, json};

use super::ValueEditor;

/// More than this and the list gets a search field.
const SEARCH_FROM: usize = 12;

/// Buttons that together would be wider than this many letters break the line.
const SEGMENT_LETTERS: usize = 40;

/// Whether an enum is drawn without a list to open.
pub(super) fn fits_segments(widget: Option<Widget>, options: &[EnumOption]) -> bool {
    match widget {
        Some(Widget::Segmented | Widget::Radio) => true,
        Some(Widget::Dropdown) => false,
        _ => {
            let letters: usize = (options.iter())
                .map(|o| o.label.as_str().chars().count())
                .sum();
            options.len() <= 4 && letters <= SEGMENT_LETTERS
        }
    }
}

pub(super) fn segments(
    editor: &ValueEditor,
    options: &[EnumOption],
    current: Option<usize>,
    cx: &mut Context<ValueEditor>,
) -> AnyElement {
    let values: Vec<_> = options.iter().map(|o| o.value.clone()).collect();
    let (chosen, on_chosen) = (cx.theme().primary, cx.theme().primary_foreground);
    let toggles = options.iter().enumerate().map(|(i, option)| {
        let toggle = Toggle::new(("option", i))
            .label(option.label.as_str().to_owned())
            // Four of them fit the narrowest column with this.
            .when(options.len() > 3, |t| t.px_1());
        let hint = option.description.as_ref();
        toggle
            .checked(current == Some(i))
            // The kit's own mark is hardly to be seen in the light theme.
            .when(current == Some(i), |t| t.bg(chosen).text_color(on_chosen))
            .when_some(hint, |t, hint| t.tooltip(hint.as_str().to_owned()))
    });
    let group = ToggleGroup::new("control")
        .segmented()
        .single()
        .outline()
        .disabled(editor.disabled)
        .accessibility_label(editor.label())
        .children(toggles)
        .on_click(cx.listener(move |editor, on: &Vec<bool>, _, cx| {
            // A click on the chosen one would leave none.
            if let Some(i) = on.iter().position(|on| *on) {
                editor.edit(json!(values[i]), cx);
            }
        }));
    let faded = editor.disabled;
    let row = div().flex().when(faded, |row| row.opacity(0.5));
    row.child(group).into_any_element()
}

#[derive(Clone)]
struct Choice {
    value: String,
    label: SharedString,
}

impl SearchableListItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }

    /// Every word, in any order: "new york" finds "America/New_York".
    fn matches(&self, query: &str) -> bool {
        let text = format!("{} {}", self.label, self.value);
        let text = text.to_lowercase().replace('_', " ");
        let query = query.to_lowercase().replace('_', " ");
        query.split_whitespace().all(|word| text.contains(word))
    }
}

pub(super) struct SelectInput {
    state: Entity<SelectState<SearchableVec<Choice>>>,
    _events: Subscription,
}

impl SelectInput {
    pub fn new(
        field: &Rc<Field>,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<ValueEditor>,
    ) -> Self {
        let choices = choices(field, value);
        let current = choices.iter().position(|c| *value == *c.value);
        let long = choices.len() > SEARCH_FROM;
        let state = cx.new(|cx| {
            let current = current.map(|i| IndexPath::default().row(i));
            SelectState::new(SearchableVec::new(choices), current, window, cx).searchable(long)
        });
        let events = cx.subscribe(&state, |editor, _, event, cx| {
            let SelectEvent::Confirm(value) = event;
            if let Some(value) = value {
                editor.edit(json!(value), cx);
            }
        });
        Self {
            state,
            _events: events,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    pub fn show(&mut self, editor: &ValueEditor, window: &mut Window, cx: &mut App) {
        let choices = choices(&editor.field, &editor.value);
        let value = editor.value.as_str().unwrap_or_default().to_owned();
        self.state.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(choices), window, cx);
            state.set_selected_value(&value, window, cx);
        });
    }

    pub fn render(&self, editor: &ValueEditor) -> AnyElement {
        let select = Select::new(&self.state)
            .id("control")
            .placeholder("Choose…")
            .search_placeholder("Search…")
            .accessibility_label(editor.label())
            .disabled(editor.disabled);
        div()
            .w_full()
            .max_w(px(280.))
            .child(select)
            .into_any_element()
    }
}

/// What is offered; first the present value, if it is not among them.
fn choices(field: &Field, value: &Value) -> Vec<Choice> {
    let options = match &field.kind {
        Kind::Enum { options } => options,
        _ => &field.hints.suggestions,
    };
    let offered = options.iter().map(|o| Choice {
        value: o.value.clone(),
        label: o.label.as_str().to_owned().into(),
    });
    let other =
        (value.as_str()).filter(|v| !v.is_empty() && !options.iter().any(|o| o.value == *v));
    let other = other.map(|v| Choice {
        value: v.to_owned(),
        label: format!("{v} (not in the list)").into(),
    });
    other.into_iter().chain(offered).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_word() {
        let choice = Choice {
            value: "America/New_York".into(),
            label: "America/New_York".into(),
        };
        for query in ["", "new york", "york new", "New_Y", "AMERICA"] {
            assert!(choice.matches(query), "{query}");
        }
        assert!(!choice.matches("new jersey"));
    }

    #[test]
    fn few_and_short_ones_are_buttons() {
        let options = |labels: &[&str]| -> Vec<_> {
            let option = |l: &&str| EnumOption::new(*l, *l);
            labels.iter().map(option).collect()
        };
        let short = options(&["125 Hz", "250 Hz", "500 Hz", "1000 Hz"]);
        assert!(fits_segments(None, &short));
        assert!(!fits_segments(Some(Widget::Dropdown), &short));
        assert!(!fits_segments(None, &options(&["a", "b", "c", "d", "e"])));
        let long = options(&["The profile on the device", "This computer decides"]);
        assert!(!fits_segments(None, &long));
        assert!(fits_segments(Some(Widget::Segmented), &long));
    }
}
