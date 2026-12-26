// SPDX-License-Identifier: MIT
//! Which links are active now, and what each instance is attached to: a pure function of
//! the document, the loaded types and the open devices (plus the attachment ids handed out
//! so far, so they stay the same for the same link).

use std::collections::{BTreeMap, HashMap, HashSet};

use ogm_plugin_api::DeviceId;
use ogm_protocol::actions::{
    ActionType, ActionsDocument, Attachment, AttachmentCaps, Control, Delivery, Link, Part,
    PartKind, PortKind, PortRef, find_type,
};
use ogm_protocol::actions::{ProviderTypes, gestures};

/// A screen or light part: `(device, control, part)`.
pub(crate) type Target = (DeviceId, String, PartKind);

/// A control of a device.
pub(crate) type ControlKey = (DeviceId, String);

/// Attachment ids: one per link, unique within its instance, kept while the link is in the
/// document.
#[derive(Debug, Default)]
pub(crate) struct Ids {
    by_link: HashMap<Link, String>,
    /// Per instance, the number of the last id given out.
    last: HashMap<String, u64>,
}

impl Ids {
    fn get(&mut self, link: &Link) -> String {
        if let Some(id) = self.by_link.get(link) {
            return id.clone();
        }
        let n = self.last.entry(link.instance.clone()).or_default();
        *n += 1;
        let id = format!("a{n}");
        self.by_link.insert(link.clone(), id.clone());
        id
    }

    /// Forget the links that left the document, and the counters of instances that left it
    /// (an instance added again with the same id starts over).
    pub(crate) fn retain(&mut self, doc: &ActionsDocument) {
        let links: HashSet<&Link> = doc.links.iter().collect();
        self.by_link.retain(|l, _| links.contains(l));
        self.last.retain(|i, _| doc.instance(i).is_some());
    }

    /// Every `(instance, attachment id)` still known.
    pub(crate) fn known(&self) -> HashSet<(String, String)> {
        self.by_link
            .iter()
            .map(|(l, id)| (l.instance.clone(), id.clone()))
            .collect()
    }
}

/// An active link from an input part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputLink {
    pub instance: String,
    /// Index of the provider.
    pub provider: usize,
    pub port: PortRef,
    pub attachment: String,
    pub part: PartKind,
    /// The gesture in effect (`press` for a press part without one).
    pub gesture: String,
    pub delivery: Delivery,
    pub hold_ms: u32,
    pub double_ms: u32,
}

impl InputLink {
    pub(crate) fn is_pulse(&self, part: PartKind, gesture: &str) -> bool {
        self.part == part && self.delivery == Delivery::Pulse && self.gesture == gesture
    }
}

#[derive(Debug, Default)]
pub(crate) struct Resolution {
    /// Per instance with at least one active link: its attachments, in link order.
    pub attachments: BTreeMap<String, Vec<Attachment>>,
    /// The owner of each screen or light part of an open device: `(instance, attachment)`.
    pub owners: HashMap<Target, (String, String)>,
    /// The active input links of each control, in link order.
    pub inputs: HashMap<ControlKey, Vec<InputLink>>,
}

/// The type of `action` and the index of its provider.
pub(crate) fn lookup<'a>(
    providers: &'a [ProviderTypes],
    action: &str,
) -> Option<(usize, &'a ActionType)> {
    let ty = find_type(providers, action)?;
    let (provider, _) = ogm_protocol::actions::split_action_id(action)?;
    let index = providers.iter().position(|p| p.provider == provider)?;
    Some((index, ty))
}

/// A link that passed every check, before screen and light parts get their owner.
struct Candidate<'a> {
    link: &'a Link,
    provider: usize,
    caps: AttachmentCaps,
}

/// Resolve the document (see the crate docs for the rules).
pub(crate) fn resolve(
    doc: &ActionsDocument,
    providers: &[ProviderTypes],
    devices: &HashMap<DeviceId, Vec<Control>>,
    ids: &mut Ids,
) -> Resolution {
    let mut seen: HashSet<&Link> = HashSet::new();
    let mut candidates: Vec<Candidate> = Vec::new();
    // Screen and light parts: the index in `candidates` of the link that owns it.
    let mut owner_of: HashMap<Target, usize> = HashMap::new();

    for link in &doc.links {
        if !seen.insert(link) {
            continue;
        }
        let Some(caps) = active_caps(doc, providers, devices, link) else {
            continue;
        };
        let Some(inst) = doc.instance(&link.instance) else {
            continue;
        };
        let Some((provider, _)) = lookup(providers, &inst.action) else {
            continue;
        };
        let at = candidates.len();
        if matches!(caps, AttachmentCaps::Screen(_) | AttachmentCaps::Light(_)) {
            let target = (link.device.clone(), link.control.clone(), link.part);
            match owner_of.get(&target) {
                None => {
                    owner_of.insert(target, at);
                }
                // A link on the page shown wins over one that is always active.
                Some(&other) if candidates[other].link.page.is_none() && link.page.is_some() => {
                    owner_of.insert(target, at);
                }
                Some(_) => continue,
            }
        }
        candidates.push(Candidate {
            link,
            provider,
            caps,
        });
    }
    let winners: HashSet<usize> = owner_of.values().copied().collect();

    let mut out = Resolution::default();
    for (at, c) in candidates.iter().enumerate() {
        let is_output = matches!(c.caps, AttachmentCaps::Screen(_) | AttachmentCaps::Light(_));
        if is_output && !winners.contains(&at) {
            continue;
        }
        let link = c.link;
        let id = ids.get(link);
        if let AttachmentCaps::Input {
            delivery, gesture, ..
        } = &c.caps
        {
            out.inputs
                .entry((link.device.clone(), link.control.clone()))
                .or_default()
                .push(InputLink {
                    instance: link.instance.clone(),
                    provider: c.provider,
                    port: link.port.clone(),
                    attachment: id.clone(),
                    part: link.part,
                    gesture: gesture.clone().unwrap_or_else(|| gestures::PRESS.into()),
                    delivery: *delivery,
                    hold_ms: link.hold_ms.unwrap_or(doc.gestures.hold_ms).max(1),
                    double_ms: link.double_ms.unwrap_or(doc.gestures.double_ms).max(1),
                });
        } else {
            out.owners.insert(
                (link.device.clone(), link.control.clone(), link.part),
                (link.instance.clone(), id.clone()),
            );
        }
        out.attachments
            .entry(link.instance.clone())
            .or_default()
            .push(Attachment {
                id,
                port: link.port.clone(),
                device: link.device.clone(),
                control: link.control.clone(),
                caps: c.caps.clone(),
            });
    }
    out
}

/// What the attachment of `link` would be if the link is active now: its instance's type is
/// loaded and has the port (and slot), the port takes the part, the link's page is shown,
/// the device is open and its control has the part, and the port takes that part's caps.
fn active_caps(
    doc: &ActionsDocument,
    providers: &[ProviderTypes],
    devices: &HashMap<DeviceId, Vec<Control>>,
    link: &Link,
) -> Option<AttachmentCaps> {
    let inst = doc.instance(&link.instance)?;
    let (_, ty) = lookup(providers, &inst.action)?;
    if !inst.has_port(ty, &link.port) {
        return None;
    }
    let port = ty.find_port(&link.port)?;
    if !port.kind.takes(link.part) || !doc.is_active(link) {
        return None;
    }
    let control = devices
        .get(&link.device)?
        .iter()
        .find(|c| c.id == link.control)?;
    let part = control.get(link.part)?;
    match (port.kind, part) {
        (PortKind::Input, _) => {
            let gesture = link.effective_gesture()?;
            if !link.part.gestures().contains(&gesture) {
                return None;
            }
            let delivery = link
                .delivery
                .filter(|d| *d != Delivery::Unknown && port.accepts.contains(d))
                .or_else(|| port.delivery_for(gesture))?;
            Some(AttachmentCaps::Input {
                delivery,
                source: link.part,
                gesture: Some(gesture.to_owned()),
            })
        }
        (PortKind::Screen, Part::Screen(caps)) => port
            .fits_screen(caps)
            .then(|| AttachmentCaps::Screen(caps.clone())),
        (PortKind::Light, Part::Light(caps)) => port
            .takes_light(*caps)
            .then_some(AttachmentCaps::Light(*caps)),
        _ => None,
    }
}
