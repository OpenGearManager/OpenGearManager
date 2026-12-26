// SPDX-License-Identifier: MIT
//! The controls of a device as it looks, and what is on them.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{StyledExt as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Image, Rgba, SharedString, Subscription, Window, div, px};
use ogm_plugin_api::DeviceDescriptor;
use ogm_plugin_api::schema::{DeviceLayout, LayoutKey};
use ogm_protocol::actions::{ActionType, Control, Instance, Link, PartKind, SlotRef, find_type};

use super::{ActionsPage, Placing};
use crate::actions::edit::shown_links;
use crate::assets::named_icon;
use crate::widgets::keys::{KeyFace, KeyShape, Keys, KeysEvent, KeysState, Selection};
use crate::widgets::value::image_of_data_url;

/// Pictures of instances and types, by their `data:` URL.
pub(super) type Pictures = BTreeMap<String, Option<Arc<Image>>>;

pub(super) struct Board {
    /// `None` for the only one.
    pub title: Option<&'static str>,
    pub keys: Entity<KeysState>,
    _events: Subscription,
}

/// A drawn control has its own id as key; the other keys of a layout have one no control has.
fn undrawn(layout: &str, key: &str) -> String {
    format!("{layout}/{key}")
}

/// The layouts that draw controls, and one for the controls that none draws.
pub(super) fn layouts(descriptor: &DeviceDescriptor) -> Vec<(Option<&'static str>, DeviceLayout)> {
    let controls = &descriptor.controls;
    let mut drawn: Vec<&str> = Vec::new();
    let mut boards = Vec::new();
    for layout in &descriptor.layouts {
        let of = |key: &LayoutKey| {
            controls
                .iter()
                .find(|c| c.layout.as_ref() == Some(&layout.id) && c.key.as_ref() == Some(&key.id))
        };
        if !layout.keys.iter().any(|key| of(key).is_some()) {
            continue;
        }
        let mut board = layout.clone();
        for key in &mut board.keys {
            match of(key) {
                Some(control) => {
                    drawn.push(&control.id);
                    key.id.clone_from(&control.id);
                    key.label.get_or_insert_with(|| control.label.clone());
                }
                None => key.id = undrawn(&layout.id, &key.id),
            }
        }
        boards.push((None, board));
    }
    let others: Vec<&Control> = controls
        .iter()
        .filter(|c| !drawn.contains(&c.id.as_str()))
        .collect();
    if !others.is_empty() {
        let title = (!boards.is_empty()).then_some("Other controls");
        boards.push((title, grid(&others)));
    }
    boards
}

/// Rows of controls in their order, twice as wide as high: they have names, not positions.
fn grid(controls: &[&Control]) -> DeviceLayout {
    let columns = controls.len().min(4);
    let place = |(i, control): (usize, &&Control)| {
        let (column, row) = ((i % columns) as f32, (i / columns) as f32);
        LayoutKey::new(control.id.clone(), column * 2., row, 1.9, 0.9).label(control.label.clone())
    };
    DeviceLayout {
        id: "controls".into(),
        width: 2. * columns as f32,
        height: controls.len().div_ceil(columns) as f32,
        keys: controls.iter().enumerate().map(place).collect(),
    }
}

pub(super) fn part_icon(part: PartKind) -> IconName {
    match part {
        PartKind::Press => IconName::MousePointerClick,
        PartKind::Turn => IconName::RotateCw,
        PartKind::Touch => IconName::Crosshair,
        PartKind::Screen => IconName::Monitor,
        PartKind::Light => IconName::Lightbulb,
        PartKind::Unknown => IconName::Asterisk,
    }
}

fn shape(control: &Control) -> KeyShape {
    if control.has(PartKind::Turn) {
        KeyShape::Dial
    } else if control.has(PartKind::Touch) && !control.has(PartKind::Press) {
        KeyShape::Strip
    } else {
        KeyShape::Key
    }
}

/// How a slot, or the whole instance, looks: its `label`, `color` and `image`, as far as its
/// settings have some. The built-in actions draw them on the key.
pub(super) fn look<'a>(
    instance: &'a Instance,
    slot: Option<&SlotRef>,
    key: &str,
) -> Option<&'a str> {
    let slot = slot.and_then(|slot| {
        let slots = instance.settings.get(&slot.group)?;
        slots.get(slot.index as usize)
    });
    let of = |v: &'a serde_json::Value| v.get(key)?.as_str().filter(|s| !s.is_empty());
    match slot {
        Some(slot) => of(slot),
        None => of(&instance.settings),
    }
}

impl ActionsPage {
    /// Makes the boards of the device again if it, or what it can do, is another.
    pub(super) fn sync_boards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.state.actions.read(cx);
        let descriptor = self
            .device
            .as_ref()
            .and_then(|d| store.descriptors().get(d))
            .cloned();
        let same = match (&descriptor, &self.descriptor) {
            (Some(new), Some(old)) => new == old,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        let layouts = descriptor.as_ref().map(|d| layouts(d)).unwrap_or_default();
        self.descriptor = descriptor;
        self.boards = layouts
            .into_iter()
            .map(|(title, layout)| {
                let inert: Vec<String> = layout
                    .keys
                    .iter()
                    .filter(|key| self.control(&key.id).is_none())
                    .map(|key| key.id.clone())
                    .collect();
                let selected = self.selected_control.clone();
                let selected = selected.filter(|id| layout.keys.iter().any(|key| key.id == *id));
                let keys = cx.new(|cx| {
                    let mut keys = KeysState::new(layout, Selection::One, cx);
                    keys.set_inert(inert, cx);
                    keys.set_selected(selected, cx);
                    keys
                });
                let events = cx.subscribe_in(&keys, window, {
                    move |this: &mut Self, keys, event: &KeysEvent, window, cx| match event {
                        KeysEvent::Select => {
                            let selected = keys.read(cx).selected().first().cloned();
                            this.control_selected(selected, cx);
                        }
                        KeysEvent::Press(control) => this.control_pressed(control, window, cx),
                    }
                });
                Board {
                    title,
                    keys,
                    _events: events,
                }
            })
            .collect();
        if self
            .selected_control
            .as_ref()
            .is_some_and(|c| self.control(c).is_none())
        {
            self.selected_control = None;
        }
    }

    pub(super) fn control(&self, id: &str) -> Option<&Control> {
        self.descriptor.as_ref()?.control(id)
    }

    /// The links on a control that count on the page shown, those of its screen first.
    pub(super) fn links_on(&self, control: &str, cx: &App) -> Vec<Link> {
        let Some(device) = &self.device else {
            return Vec::new();
        };
        let page = self.page();
        let doc = self.state.actions.read(cx).draft();
        let mut links: Vec<Link> = shown_links(doc, device, page.as_deref())
            .filter(|l| l.control == control)
            .cloned()
            .collect();
        links.sort_by_key(|l| l.part != PartKind::Screen);
        links
    }

    /// The picture behind a `data:` URL, decoded once.
    pub(super) fn picture(&mut self, url: &str) -> Option<Arc<Image>> {
        if !url.starts_with("data:") {
            return None;
        }
        if let Some(picture) = self.pictures.get(url) {
            return picture.clone();
        }
        let picture = image_of_data_url(url);
        self.pictures.insert(url.to_owned(), picture.clone());
        picture
    }

    fn face(&mut self, control: &Control, cx: &App) -> KeyFace {
        let links = self.links_on(&control.id, cx);
        let actions = self.state.actions.clone();
        let store = actions.read(cx);
        let names = store.names(cx);
        let face = KeyFace::new().shape(shape(control));
        let label = control.label.to_string();
        let Some(main) = links.first() else {
            return face.name(format!("{label}: empty"));
        };
        let mut lines = vec![label.clone()];
        let mut problem = false;
        for link in &links {
            let mut line = format!(
                "{}: {} → {}",
                names.gesture(link),
                names.instance(&link.instance),
                names.port(link)
            );
            let gone = store.type_of_instance(&link.instance).is_none();
            if gone {
                line += " (its plugin is not loaded)";
            }
            problem |= gone;
            if link.page.is_none() && self.has_pages(cx) {
                line += " (every page)";
            }
            lines.push(line);
        }
        let mut titles: Vec<String> = Vec::new();
        for link in &links {
            let name = names.instance(&link.instance);
            if !titles.contains(&name) {
                titles.push(name);
            }
        }
        let instance = names.doc.instance(&main.instance);
        let ty = instance.and_then(|i| find_type(names.types, &i.action));
        // A name of its own, or what it writes on the key. The name of a key group is on all
        // its keys; what is on this one says more.
        let slot = main.port.slot.as_ref();
        let title = match (instance, slot) {
            (Some(i), slot) if slot.is_some() || i.name.is_none() => {
                look(i, slot, "label").map(str::to_owned)
            }
            _ => None,
        };
        let mut title = title.unwrap_or_else(|| titles[0].clone());
        if titles.len() > 1 {
            title += &format!(" +{}", titles.len() - 1);
        }
        let marked = links
            .iter()
            .any(|l| Some(&l.instance) == self.selected.as_ref());
        let mut face = face
            .title(title)
            .marked(marked)
            .problem(problem)
            .name(format!("{label}: {}", titles.join(", ")))
            .tooltip(lines.join("\n"));
        let mut parts: Vec<PartKind> = links.iter().map(|l| l.part).collect();
        parts.sort();
        parts.dedup();
        for part in parts {
            face = face.badge(part_icon(part));
        }
        let on_screen = main.part == PartKind::Screen;
        let color = instance.and_then(|i| look(i, slot, "color"));
        // Black is what a screen has without one.
        let color = color.filter(|c| on_screen && *c != "#000000");
        if let Some(color) = color.and_then(|c| Rgba::try_from(c).ok()) {
            face = face.fill(color);
        }
        let image = instance
            .and_then(|i| look(i, slot, "image"))
            .map(str::to_owned);
        let icon = ty.map(icon_of);
        if let Some(image) = image.as_deref().and_then(|url| self.picture(url)) {
            return face.image(image);
        }
        match icon {
            Some(Ok(icon)) => face.icon(icon),
            Some(Err(url)) => match self.picture(&url) {
                Some(image) => face.image(image),
                None => face.icon(IconName::Puzzle),
            },
            None => face.icon(IconName::TriangleAlert),
        }
    }

    /// The boards with what is on them.
    pub(super) fn render_boards(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let descriptor = self.descriptor.clone();
        let controls = descriptor.iter().flat_map(|d| &d.controls);
        let faces: HashMap<String, KeyFace> =
            controls.map(|c| (c.id.clone(), self.face(c, cx))).collect();
        let faces = std::rc::Rc::new(faces);
        let device: SharedString = match &self.device {
            Some(device) => self.state.actions.read(cx).names(cx).device(device).into(),
            None => SharedString::default(),
        };
        let dragged: std::rc::Rc<HashMap<String, SharedString>> = {
            let store = self.state.actions.read(cx);
            let names = store.names(cx);
            let controls = descriptor.iter().flat_map(|d| &d.controls);
            let text = |c: &Control| {
                let link = self.links_on(&c.id, cx).into_iter().next()?;
                Some((c.id.clone(), names.instance(&link.instance).into()))
            };
            std::rc::Rc::new(controls.filter_map(text).collect())
        };
        let armed = self.placing.is_some();
        let boards: Vec<_> = self
            .boards
            .iter()
            .map(|board| {
                let (faces, dragged) = (faces.clone(), dragged.clone());
                let this = cx.weak_entity();
                let controls = faces.clone();
                let label = match board.title {
                    Some(title) => format!("{device}, {title}").into(),
                    None => device.clone(),
                };
                let keys = Keys::new(&board.keys, label)
                    .unit(px(50.), px(100.))
                    .armed(armed)
                    .face(move |key, _| faces.get(&key.id).cloned().unwrap_or_default())
                    .on_drag(move |key, _| {
                        let text = dragged.get(&key.id)?.clone();
                        let control = key.id.clone();
                        Some((Placing::Move { control }, text))
                    })
                    .on_drop::<Placing>(
                        move |control, placing, _| {
                            controls.contains_key(control)
                                && !matches!(placing, Placing::Move { control: c } if c == control)
                        },
                        move |control, placing, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.put(placing.clone(), control, window, cx);
                            });
                        },
                    );
                v_flex()
                    .gap_1()
                    .children(
                        board
                            .title
                            .map(|title| div().text_sm().font_medium().child(title)),
                    )
                    .child(keys)
            })
            .collect();
        v_flex().gap_3().children(boards)
    }
}

/// The icon of an action type; the error is the URL of a picture.
pub(super) fn icon_of(ty: &ActionType) -> Result<IconName, String> {
    match ty.icon.as_deref() {
        Some(url) if url.starts_with("data:") => Err(url.to_owned()),
        Some(name) => Ok(named_icon(name).unwrap_or(IconName::Puzzle)),
        None => Ok(IconName::Puzzle),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(id: &str, layout: Option<&str>) -> Control {
        let mut control = Control::new(id, format!("Key {id}"));
        control.layout = layout.map(str::to_owned);
        control.key = layout.map(|_| format!("k{id}"));
        control
    }

    #[test]
    fn keys_have_the_ids_of_their_controls() {
        let layout = |id: &str, keys: &[&str]| DeviceLayout {
            id: id.into(),
            width: 3.,
            height: 1.,
            keys: (keys.iter().enumerate())
                .map(|(i, key)| LayoutKey::new(*key, i as f32, 0., 1., 1.))
                .collect(),
        };
        let descriptor = DeviceDescriptor {
            layouts: vec![layout("colors", &["a"]), layout("pad", &["k1", "k2", "3"])],
            controls: vec![
                control("1", Some("pad")),
                control("2", Some("pad")),
                control("3", None),
            ],
            ..Default::default()
        };
        let boards = layouts(&descriptor);
        let ids = |i: usize| -> Vec<&str> {
            let keys = boards[i].1.keys.iter();
            keys.map(|key| key.id.as_str()).collect()
        };
        assert_eq!(boards.len(), 2);
        // The key `3` is not the control `3`, which nothing draws.
        assert_eq!(ids(0), ["1", "2", "pad/3"]);
        assert_eq!(boards[0].1.keys[0].label, Some("Key 1".into()));
        assert_eq!(boards[1].0, Some("Other controls"));
        assert_eq!(ids(1), ["3"]);
    }

    #[test]
    fn controls_that_nothing_draws_are_in_rows() {
        let controls: Vec<_> = (0..6).map(|i| control(&i.to_string(), None)).collect();
        let descriptor = DeviceDescriptor {
            controls,
            ..Default::default()
        };
        let boards = layouts(&descriptor);
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].0, None);
        assert_eq!((boards[0].1.width, boards[0].1.height), (8., 2.));
        assert_eq!((boards[0].1.keys[5].x, boards[0].1.keys[5].y), (2., 1.));
    }
}
