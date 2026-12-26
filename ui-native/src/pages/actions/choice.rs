// SPDX-License-Identifier: MIT
//! One of many, in a list to open with a search. For a few,
//! [`parts::choice`](crate::pages::plugins::parts::choice) is enough.

use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, EventEmitter, SharedString, Window, div};

/// Before this many a search is only in the way.
const SEARCH_FROM: usize = 12;

/// The user chose this value.
pub struct Chosen(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub value: String,
    pub label: SharedString,
}

impl Entry {
    pub fn new(value: impl Into<String>, label: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
        }
    }
}

impl SearchableListItem for Entry {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }

    fn matches(&self, query: &str) -> bool {
        let text = format!("{} {}", self.label, self.value).to_lowercase();
        let query = query.to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    }
}

pub struct Choice {
    label: SharedString,
    placeholder: SharedString,
    entries: Vec<Entry>,
    current: String,
    disabled: bool,
    state: Entity<SelectState<SearchableVec<Entry>>>,
}

impl EventEmitter<Chosen> for Choice {}

impl Choice {
    /// `label` is for screen readers.
    pub fn new(
        label: impl Into<SharedString>,
        entries: Vec<Entry>,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = Self::state(&entries, current, window, cx);
        Self {
            label: label.into(),
            placeholder: "Choose…".into(),
            entries,
            current: current.to_owned(),
            disabled: false,
            state,
        }
    }

    fn state(
        entries: &[Entry],
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SelectState<SearchableVec<Entry>>> {
        let at = entries.iter().position(|e| e.value == current);
        let (items, long) = (entries.to_vec(), entries.len() >= SEARCH_FROM);
        let state = cx.new(|cx| {
            let at = at.map(|i| IndexPath::default().row(i));
            SelectState::new(SearchableVec::new(items), at, window, cx).searchable(long)
        });
        cx.subscribe(&state, |this, _, event, cx| {
            let SelectEvent::Confirm(value) = event;
            if let Some(value) = value.clone().filter(|v| *v != this.current) {
                this.current.clone_from(&value);
                cx.emit(Chosen(value));
            }
        })
        .detach();
        state
    }

    /// What is offered and chosen now; reports nothing. Cheap if nothing is new, so it can be
    /// called for every render of the owner.
    pub fn set(
        &mut self,
        entries: Vec<Entry>,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entries != self.entries {
            self.state = Self::state(&entries, current, window, cx);
            self.entries = entries;
        } else if current != self.current {
            let value = current.to_owned();
            self.state.update(cx, |state, cx| {
                state.set_selected_value(&value, window, cx);
            });
        } else {
            return;
        }
        self.current = current.to_owned();
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    pub fn set_placeholder(&mut self, text: impl Into<SharedString>) {
        self.placeholder = text.into();
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            cx.notify();
        }
    }
}

impl Render for Choice {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let select = Select::new(&self.state)
            .id("choice")
            .small()
            .placeholder(self.placeholder.clone())
            .search_placeholder("Search…")
            .accessibility_label(self.label.clone())
            .disabled(self.disabled || self.entries.is_empty());
        div().w_full().child(select)
    }
}
