// SPDX-License-Identifier: MIT
//! What things are called: parts, gestures, ports, and the ends of a link.

use std::fmt::Write as _;

use ogm_plugin_api::DeviceId;
use ogm_protocol::actions::{
    ActionType, ActionsDocument, Delivery, Instance, LightCaps, Link, Part, PartKind, Port,
    PortKind, ProviderTypes, SlotGroup, attrs, find_type, gestures, split_action_id,
};
use ogm_protocol::api::DeviceSummary;

use super::Descriptors;

pub fn part_label(part: PartKind) -> &'static str {
    match part {
        PartKind::Press => "Press",
        PartKind::Turn => "Turn",
        PartKind::Touch => "Touch",
        PartKind::Screen => "Screen",
        PartKind::Light => "Light",
        PartKind::Unknown => "Unknown",
    }
}

pub fn gesture_label(gesture: &str) -> &str {
    match gesture {
        gestures::PRESS => "Press",
        gestures::RELEASE => "Release",
        gestures::HOLD => "Hold",
        gestures::DOUBLE => "Double press",
        gestures::DIAL_LEFT => "Turn left",
        gestures::DIAL_RIGHT => "Turn right",
        gestures::TOUCH_TAP => "Tap",
        gestures::TOUCH_HOLD => "Touch and hold",
        gestures::TOUCH_SWIPE_LEFT => "Swipe left",
        gestures::TOUCH_SWIPE_RIGHT => "Swipe right",
        other => other,
    }
}

pub fn delivery_label(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Button => "Down and up",
        Delivery::Pulse => "Once per use",
        Delivery::Unknown => "Unknown",
    }
}

/// "120 × 120, animated", "RGB", "4 levels"; empty if there is nothing to say.
pub fn part_caps(part: &Part) -> String {
    match part {
        Part::Screen(s) => {
            let mut text = format!("{} × {}", s.width, s.height);
            if !s.color {
                text += ", black and white";
            }
            if s.animated {
                text += ", animated";
            }
            text
        }
        Part::Light(LightCaps::Rgb) => "RGB".into(),
        Part::Light(LightCaps::Mono { levels }) => format!("{levels} levels"),
        Part::Light(LightCaps::OnOff) => "on or off".into(),
        Part::Touch { width, height } => format!("{width} × {height}"),
        Part::Turn {
            detents: Some(steps),
        } => format!("{steps} steps"),
        _ => String::new(),
    }
}

/// What a port can be linked to, in words.
pub fn port_takes(port: &Port) -> String {
    match port.kind {
        PortKind::Input => "Press, turn or touch".into(),
        PortKind::Screen => {
            let mut text = "Screen".to_owned();
            if let Some((w, h)) = port.min_size() {
                let _ = write!(text, ", at least {w} × {h}");
            }
            if let Some(aspect) = port.prefers() {
                let _ = write!(text, ", best {aspect}");
            }
            text
        }
        PortKind::Light if port.has_attr(attrs::RGB) && !port.has_attr(attrs::MONO) => {
            "RGB light".into()
        }
        PortKind::Light => "Light".into(),
        PortKind::Unknown => "Nothing this version knows".into(),
    }
}

/// The type's name, or its id if it is not loaded.
pub fn type_name(action: &str, ty: Option<&ActionType>) -> String {
    match ty {
        Some(ty) => ty.name.to_string(),
        None => split_action_id(action)
            .map_or(action, |(_, id)| id)
            .to_owned(),
    }
}

/// The user's name for it, or the type's.
pub fn instance_name(instance: &Instance, ty: Option<&ActionType>) -> String {
    let own = instance.name.as_deref().map(str::trim);
    match own.filter(|name| !name.is_empty()) {
        Some(name) => name.to_owned(),
        None => type_name(&instance.action, ty),
    }
}

/// "Key 2" for a slot of "Keys".
pub fn slot_label(group: &SlotGroup, index: u32) -> String {
    let label = group.label.to_string();
    let one = match label.strip_suffix('s') {
        Some(one) if one.len() > 1 && !one.ends_with('s') => one,
        _ => &label,
    };
    format!("{one} {}", index + 1)
}

/// Gives names from the draft and the devices. For a short time only.
pub struct Names<'a> {
    pub doc: &'a ActionsDocument,
    pub types: &'a [ProviderTypes],
    pub devices: &'a [DeviceSummary],
    pub descriptors: &'a Descriptors,
}

impl Names<'_> {
    pub fn device(&self, id: &DeviceId) -> String {
        match self.devices.iter().find(|d| d.info.id == *id) {
            Some(d) => d.info.name.clone(),
            None => id.to_string(),
        }
    }

    pub fn control(&self, device: &DeviceId, control: &str) -> String {
        let descriptor = self.descriptors.get(device);
        match descriptor.and_then(|d| d.control(control)) {
            Some(c) => c.label.to_string(),
            None => control.to_owned(),
        }
    }

    pub fn instance(&self, id: &str) -> String {
        match self.doc.instance(id) {
            Some(i) => instance_name(i, find_type(self.types, &i.action)),
            None => id.to_owned(),
        }
    }

    fn port_of(&self, l: &Link) -> Option<(&ActionType, &Port)> {
        let ty = find_type(self.types, &self.doc.instance(&l.instance)?.action)?;
        Some((ty, ty.find_port(&l.port)?))
    }

    /// "Run", "Key 2, Press".
    pub fn port(&self, l: &Link) -> String {
        let Some((ty, port)) = self.port_of(l) else {
            return l.port.to_string();
        };
        let slot = l.port.slot.as_ref();
        match slot.and_then(|s| Some((ty.group(&s.group)?, s.index))) {
            Some((group, index)) => format!("{}, {}", slot_label(group, index), port.label),
            None => port.label.to_string(),
        }
    }

    /// "Hold", "Turn right", "Screen".
    pub fn gesture(&self, l: &Link) -> String {
        match l.effective_gesture().filter(|_| l.part.is_input()) {
            Some(gesture) => gesture_label(gesture).to_owned(),
            None => part_label(l.part).to_owned(),
        }
    }

    /// "Stream Deck + XL, Key 1, Hold".
    pub fn target(&self, l: &Link) -> String {
        format!(
            "{}, {}, {}",
            self.device(&l.device),
            self.control(&l.device, &l.control),
            self.gesture(l)
        )
    }

    /// Why a link does nothing now. Such links are kept: the device may come back.
    pub fn problem(&self, l: &Link) -> Option<String> {
        let Some(device) = self.devices.iter().find(|d| d.info.id == l.device) else {
            return Some("The device is not connected".into());
        };
        let Some(descriptor) = self.descriptors.get(&l.device) else {
            return (!device.open).then(|| "The device is not in use now".into());
        };
        let Some(control) = descriptor.control(&l.control) else {
            return Some("The device has no such control".into());
        };
        if !control.has(l.part) {
            let part = part_label(l.part).to_lowercase();
            return Some(match l.part.is_input() {
                true => format!("The control has no “{part}”"),
                false => format!("The control has no {part}"),
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_named_after_their_group() {
        let label = |group: &str| slot_label(&SlotGroup::new("g", group), 1);
        assert_eq!(label("Keys"), "Key 2");
        assert_eq!(label("Pass"), "Pass 2");
        assert_eq!(label("Row"), "Row 2");
    }
}
