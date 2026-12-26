// SPDX-License-Identifier: MIT
//! The changes the draft is made of. Checks, auto-link and proposals are the core's own
//! (`ogm_protocol::actions`); a document compares with `==`, as empty and default parts are
//! the same as missing ones there.

use std::collections::BTreeSet;

use ogm_plugin_api::DeviceId;
use ogm_protocol::actions::{
    ActionType, ActionsDocument, AutolinkProposal, Control, DevicePages, Instance, Link, Part,
    PartKind, Port, PortKind, ProviderTypes, find_type,
};

/// Whether `port` can be linked to the part of this kind: its kind, size and light.
pub fn fits(port: &Port, control: &Control, part: PartKind) -> bool {
    port.kind.takes(part)
        && match control.get(part) {
            None => false,
            Some(Part::Screen(caps)) => port.fits_screen(caps),
            Some(Part::Light(caps)) => port.takes_light(*caps),
            Some(_) => port.kind == PortKind::Input,
        }
}

/// The parts of `control` that `port` can be linked to.
pub fn compatible_parts(port: &Port, control: &Control) -> Vec<PartKind> {
    let parts = control.parts.iter().map(Part::kind);
    parts.filter(|part| fits(port, control, *part)).collect()
}

/// The links that count while `device` shows `page`: those of the page, and those of none.
pub fn shown_links<'a>(
    doc: &'a ActionsDocument,
    device: &'a DeviceId,
    page: Option<&'a str>,
) -> impl Iterator<Item = &'a Link> {
    let shown =
        move |l: &&Link| l.device == *device && (l.page.is_none() || l.page.as_deref() == page);
    doc.links.iter().filter(shown)
}

// ---- links

/// Adds a link; a screen or light it takes is taken from its other owner.
pub fn add_link(doc: &mut ActionsDocument, link: Link) {
    let gone = doc.displaced(std::slice::from_ref(&link));
    doc.links.retain(|l| !gone.contains(l));
    if !doc.links.contains(&link) {
        doc.links.push(link);
    }
}

pub fn remove_link(doc: &mut ActionsDocument, link: &Link) {
    doc.links.retain(|l| l != link);
}

/// The new link stands where the old one was.
pub fn replace_link(doc: &mut ActionsDocument, old: &Link, new: Link) {
    let Some(at) = doc.links.iter().position(|l| l == old) else {
        return add_link(doc, new);
    };
    if *old == new {
        return;
    }
    let twin = doc.links.contains(&new);
    let gone = doc.displaced(std::slice::from_ref(&new));
    doc.links[at] = new.clone();
    let mut index = 0;
    doc.links.retain(|l| {
        let here = index;
        index += 1;
        here == at || !(gone.contains(l) || twin && *l == new)
    });
}

/// Adds what auto-link proposes: the instance, new or with more slots, and its links in place
/// of those they displace.
pub fn apply_proposal(doc: &mut ActionsDocument, p: &AutolinkProposal) {
    match doc.instances.iter_mut().find(|i| i.id == p.instance.id) {
        Some(instance) => *instance = p.instance.clone(),
        None => doc.instances.push(p.instance.clone()),
    }
    let gone = doc.displaced(&p.links);
    doc.links
        .retain(|l| !gone.contains(l) && !p.displaced.contains(l));
    for link in &p.links {
        if !doc.links.contains(link) {
            doc.links.push(link.clone());
        }
    }
}

/// Moves what `page` shows on `from` to `to`, and what is there to `from`. Changes nothing if
/// a link does not fit on the other control; that one is the error.
pub fn swap_controls(
    doc: &mut ActionsDocument,
    types: &[ProviderTypes],
    device: &DeviceId,
    page: Option<&str>,
    from: &Control,
    to: &Control,
) -> Result<(), Box<Link>> {
    let fits_on = |l: &Link, control: &Control| {
        let instance = doc.instance(&l.instance);
        let ty = instance.and_then(|i| find_type(types, &i.action));
        match ty.and_then(|t| t.find_port(&l.port)) {
            Some(port) => fits(port, control, l.part),
            None => control.has(l.part),
        }
    };
    let other = |l: &Link| match l.control.as_str() {
        c if c == from.id => Some(to),
        c if c == to.id => Some(from),
        _ => None,
    };
    let stuck = shown_links(doc, device, page)
        .find(|l| other(l).is_some_and(|control| !fits_on(l, control)));
    if let Some(link) = stuck {
        return Err(Box::new(link.clone()));
    }
    for l in &mut doc.links {
        let shown = l.device == *device && (l.page.is_none() || l.page.as_deref() == page);
        if let Some(control) = other(l).filter(|_| shown) {
            l.control = control.id.clone();
        }
    }
    Ok(())
}

// ---- instances

pub fn instance_mut<'a>(doc: &'a mut ActionsDocument, id: &str) -> Option<&'a mut Instance> {
    doc.instances.iter_mut().find(|i| i.id == id)
}

/// A new instance without links; returns its id.
pub fn add_instance(doc: &mut ActionsDocument, action: &str, ty: Option<&ActionType>) -> String {
    let id = doc.new_instance_id(action);
    let mut instance = Instance::new(id.clone(), action);
    let groups = ty.into_iter().flat_map(|t| &t.slot_groups);
    instance.slots = groups
        .filter(|g| g.min > 0)
        .map(|g| (g.id.clone(), g.min))
        .collect();
    doc.instances.push(instance);
    id
}

/// Removes an instance and its links.
pub fn remove_instance(doc: &mut ActionsDocument, id: &str) {
    doc.instances.retain(|i| i.id != id);
    doc.links.retain(|l| l.instance != id);
}

/// Instances no link points at. They do nothing until one of their ports is linked.
pub fn unlinked(doc: &ActionsDocument) -> Vec<&Instance> {
    let linked: BTreeSet<&str> = doc.links.iter().map(|l| l.instance.as_str()).collect();
    let instances = doc.instances.iter();
    instances
        .filter(|i| !linked.contains(i.id.as_str()))
        .collect()
}

pub fn remove_unlinked(doc: &mut ActionsDocument) {
    let gone: BTreeSet<String> = unlinked(doc).iter().map(|i| i.id.clone()).collect();
    doc.instances.retain(|i| !gone.contains(&i.id));
}

// ---- slots

pub fn add_slot(doc: &mut ActionsDocument, id: &str, ty: &ActionType, group: &str) {
    let Some(instance) = instance_mut(doc, id) else {
        return;
    };
    let (Some(g), Some(n)) = (ty.group(group), instance.slot_count(ty, group)) else {
        return;
    };
    if g.max.is_none_or(|max| n < max) {
        instance.slots.insert(group.to_owned(), n + 1);
    }
}

/// Removes one slot and its links; later slots move down by one.
pub fn remove_slot(doc: &mut ActionsDocument, id: &str, ty: &ActionType, group: &str, index: u32) {
    let Some(instance) = instance_mut(doc, id) else {
        return;
    };
    let (Some(g), Some(n)) = (ty.group(group), instance.slot_count(ty, group)) else {
        return;
    };
    if n <= g.min || index >= n {
        return;
    }
    instance.slots.insert(group.to_owned(), n - 1);
    let in_group = |l: &Link| {
        let slot = l.port.slot.as_ref().filter(|s| s.group == group)?;
        (l.instance == id).then_some(slot.index)
    };
    doc.links.retain(|l| in_group(l) != Some(index));
    for l in &mut doc.links {
        if in_group(l).is_some_and(|i| i > index)
            && let Some(slot) = &mut l.port.slot
        {
            slot.index -= 1;
        }
    }
}

// ---- pages

pub fn pages_of<'a>(doc: &'a ActionsDocument, device: &DeviceId) -> &'a [String] {
    doc.pages.get(device).map_or(&[], |p| &p.pages)
}

/// Whether the page was added: it needs a name no other page of the device has.
pub fn add_page(doc: &mut ActionsDocument, device: &DeviceId, name: &str) -> bool {
    if name.is_empty() || pages_of(doc, device).iter().any(|p| p == name) {
        return false;
    }
    let pages = doc.pages.entry(device.clone()).or_default();
    pages.pages.push(name.to_owned());
    true
}

/// Renames a page and the page of its links.
pub fn rename_page(doc: &mut ActionsDocument, device: &DeviceId, from: &str, to: &str) -> bool {
    if to.is_empty() || pages_of(doc, device).iter().any(|p| p == to) {
        return false;
    }
    let Some(DevicePages { pages, current }) = doc.pages.get_mut(device) else {
        return false;
    };
    let Some(page) = pages.iter_mut().find(|p| *p == from) else {
        return false;
    };
    *page = to.to_owned();
    if current.as_deref() == Some(from) {
        *current = Some(to.to_owned());
    }
    for l in &mut doc.links {
        if l.device == *device && l.page.as_deref() == Some(from) {
            l.page = Some(to.to_owned());
        }
    }
    true
}

/// Up is -1.
pub fn move_page(doc: &mut ActionsDocument, device: &DeviceId, page: &str, by: isize) {
    let Some(DevicePages { pages, .. }) = doc.pages.get_mut(device) else {
        return;
    };
    let from = pages.iter().position(|p| p == page);
    let to = from.and_then(|i| i.checked_add_signed(by));
    if let (Some(from), Some(to)) = (from, to)
        && to < pages.len()
    {
        pages.swap(from, to);
    }
}

pub fn page_links<'a>(
    doc: &'a ActionsDocument,
    device: &'a DeviceId,
    page: &'a str,
) -> impl Iterator<Item = &'a Link> {
    let links = doc.links.iter();
    links.filter(move |l| l.device == *device && l.page.as_deref() == Some(page))
}

/// Removes a page and the links on it.
pub fn delete_page(doc: &mut ActionsDocument, device: &DeviceId, page: &str) {
    let Some(entry) = doc.pages.get_mut(device) else {
        return;
    };
    entry.pages.retain(|p| p != page);
    if entry.current.as_deref() == Some(page) {
        entry.current = None;
    }
    if entry.pages.is_empty() {
        doc.pages.remove(device);
    }
    doc.links
        .retain(|l| !(l.device == *device && l.page.as_deref() == Some(page)));
}
