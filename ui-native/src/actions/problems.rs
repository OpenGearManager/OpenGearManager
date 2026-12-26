// SPDX-License-Identifier: MIT
//! Says in plain words why the daemon refused the draft. Its texts
//! (`ActionsDocument::check` of ogm-protocol) are written for
//! the file, with indexes and ids. One that is not known here is shown as it is.

use ogm_plugin_api::DeviceId;
use ogm_plugin_api::schema::Field;
use ogm_protocol::actions::{Instance, Link, find_type};
use ogm_protocol::rpc::RpcError;

use super::names::{Names, delivery_label, gesture_label, part_label};
use crate::backend::errors_by_path;
use crate::widgets::value::check;

/// Something the daemon refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyError {
    /// What it is about: an action, a link, the pages of a device. Empty for all.
    pub subject: String,
    /// What is wrong and what to do.
    pub reason: String,
    /// The action to look at.
    pub instance: Option<String>,
}

/// What an apply of `names.doc` failed with. Not empty.
pub fn of_apply(names: &Names, e: &RpcError) -> Vec<ApplyError> {
    let errors = errors_by_path(e);
    if errors.is_empty() {
        let reason = match e.code {
            RpcError::PERMISSION_DENIED => {
                "This connection may look at the actions, but not change them.".into()
            }
            _ => sentence(&e.message),
        };
        return vec![ApplyError {
            subject: String::new(),
            reason,
            instance: None,
        }];
    }
    let errors = errors.iter();
    errors
        .map(|(path, reason)| one(names, path, reason))
        .collect()
}

/// The index in `links[4]` and what comes after it.
fn index<'a>(path: &'a str, list: &str) -> Option<(usize, &'a str)> {
    let rest = path.strip_prefix(list)?.strip_prefix('[')?;
    let (index, rest) = rest.split_once(']')?;
    Some((index.parse().ok()?, rest))
}

fn one(names: &Names, path: &str, reason: &str) -> ApplyError {
    let about = |subject: String, reason: String, instance: Option<&String>| ApplyError {
        subject,
        reason,
        instance: instance.cloned(),
    };
    if let Some((i, rest)) = index(path, "instances")
        && let Some(instance) = names.doc.instances.get(i)
    {
        let text = of_instance(names, instance, rest, reason);
        return about(names.instance(&instance.id), text, Some(&instance.id));
    }
    if let Some((i, _)) = index(path, "links")
        && let Some(link) = names.doc.links.get(i)
    {
        let subject = format!(
            "{}: {} from {}",
            names.instance(&link.instance),
            names.port(link),
            names.target(link)
        );
        let instance = names.doc.instance(&link.instance).map(|i| &i.id);
        return about(subject, of_link(names, link, reason), instance);
    }
    if let Some(device) = path.strip_prefix("pages.") {
        let device = names.device(&DeviceId::from_raw(device));
        let text = match reason {
            r if r.starts_with("empty or duplicate page") => {
                "Every page needs a name of its own.".into()
            }
            r if r.starts_with("current page") => {
                "The page to show first does not exist any more.".into()
            }
            r => sentence(r),
        };
        return about(format!("Pages of {device}"), text, None);
    }
    if path == "gestures" {
        let text = "The times must be more than 0 ms.".into();
        return about("Timing of presses".into(), text, None);
    }
    about(path.to_owned(), sentence(reason), None)
}

fn of_instance(names: &Names, instance: &Instance, rest: &str, reason: &str) -> String {
    let ty = find_type(names.types, &instance.action);
    if rest.starts_with(".settings") {
        let kind = ty.and_then(|t| t.settings.clone());
        let field = kind.map(|kind| Field::new("settings", "Settings", kind));
        let problems = field.map(|f| check(&f, &instance.settings, &[]));
        let texts = problems.iter().flatten().map(ToString::to_string);
        let text = texts.collect::<Vec<_>>().join(" ");
        return if text.is_empty() {
            sentence(reason)
        } else {
            text
        };
    }
    if let Some(id) = rest.strip_prefix(".slots.") {
        let Some(group) = ty.and_then(|t| t.group(id)) else {
            return "It has parts that this action does not know. Delete it and add it again."
                .into();
        };
        let n = instance.slots.get(id).copied().unwrap_or_default();
        return match group.max {
            Some(max) if n > max => format!("“{}”: at most {max}, not {n}.", group.label),
            _ => format!("“{}”: at least {}, not {n}.", group.label, group.min),
        };
    }
    if reason.contains("is not `<provider>/<type>`") {
        return "It has no known kind of action. Delete it.".into();
    }
    sentence(reason)
}

fn of_link(names: &Names, link: &Link, reason: &str) -> String {
    let part = part_label(link.part).to_lowercase();
    let is = |text: &str| reason.contains(text);
    if is("has no page") {
        return format!(
            "There is no page “{}” any more. Choose another page for the link.",
            link.page.as_deref().unwrap_or_default()
        );
    }
    if is("is not a gesture of") {
        let gesture = gesture_label(link.gesture.as_deref().unwrap_or_default());
        return format!("“{gesture}” does not go with “{part}”. Change “When” of the link.");
    }
    if is("needs a gesture") {
        return "Choose whether it is for turning left or right.".into();
    }
    if is("has another link on this page") {
        return format!(
            "Another action uses this {part} on the same page. Remove one of the two links."
        );
    }
    if is("unknown instance") {
        return "The action it belongs to was deleted. Remove the link.".into();
    }
    if is("has no port") || is("has no slot for") {
        return "The action does not have this part any more. Remove the link.".into();
    }
    if is("cannot link to") {
        return format!(
            "A {part} does not go with “{}”. Remove the link.",
            names.port(link)
        );
    }
    if is("does not take") {
        let delivery = link.delivery.map_or("this", delivery_label);
        return format!(
            "“{}” cannot be told “{}”. Choose “Automatic”.",
            names.port(link),
            delivery.to_lowercase()
        );
    }
    sentence(reason)
}

/// Why auto-link proposed nothing (`ogm_protocol::actions::propose`).
pub fn of_placing(reason: &str) -> String {
    if let Some((_, rest)) = reason.split_once(" has at most ") {
        return format!("It already has all it can have: {rest}.");
    }
    if reason.starts_with("no instance") {
        return "This action was deleted.".into();
    }
    sentence(reason)
}

/// A capital at the start and a full stop at the end.
fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let Some(first) = chars.next() else {
        return "Something went wrong, and the daemon did not say what.".into();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}
