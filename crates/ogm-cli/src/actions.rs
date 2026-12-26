// SPDX-License-Identifier: MIT
//! `ogm actions ...`: action types, instances, links and pages (docs/ACTIONS.md). Changes
//! read the whole document, edit it and write it back (`actions.set`, validated by the
//! daemon).

use clap::{Subcommand, ValueEnum};
use ogm_plugin_api::{DeviceId, Value};
use ogm_protocol::actions::{
    ActionType, ActionsDocument, AutolinkRequest, Delivery, Instance, Link, PartKind, PortKind,
    PortRef, ProviderTypes, find_type,
};
use ogm_protocol::api::Api;
use ogm_protocol::rpc::RpcError;
use serde_json::json;

type Result<T = ()> = std::result::Result<T, RpcError>;

#[derive(Subcommand)]
pub enum ActionsCmd {
    /// Action types of the loaded providers.
    Types,
    /// Instances, their links, and the pages of devices.
    List,
    /// One instance: its settings, slots and links.
    Show { instance: String },
    /// Create an instance of ACTION (`<provider>/<type>`). With --on, link it to a control
    /// the way dropping it there in the app does (auto-link).
    Add {
        action: String,
        /// A name for the instance.
        #[arg(long)]
        name: Option<String>,
        /// The device (id, number from `ogm devices`, or part of its name) and control.
        #[arg(long, num_args = 2, value_names = ["DEVICE", "CONTROL"])]
        on: Option<Vec<String>>,
        /// Only while this page of the device is shown (with --on); a new page name adds
        /// the page to the device.
        #[arg(long)]
        page: Option<String>,
    },
    /// Link a port of an instance (`send`, `keys[0].press`) to a part of a control
    /// (press, turn, touch, screen, light).
    Link {
        instance: String,
        port: String,
        device: String,
        control: String,
        part: String,
        /// Input links: the gesture (press, release, hold, double, dial:left, dial:right,
        /// touch:tap, ...). Default: press / touch:tap.
        #[arg(long)]
        gesture: Option<String>,
        /// Input links: down/up (`button`) or "it happened" (`pulse`). Default: what the
        /// port prefers.
        #[arg(long, value_enum)]
        delivery: Option<DeliveryArg>,
        /// Only while this page of the device is shown; a new page name adds the page.
        #[arg(long)]
        page: Option<String>,
        /// Hold time of this link (ms).
        #[arg(long)]
        hold_ms: Option<u32>,
        /// Double-press time of this link (ms).
        #[arg(long)]
        double_ms: Option<u32>,
    },
    /// Remove links of an instance: all of them, or those matching what is given.
    Unlink {
        instance: String,
        port: Option<String>,
        device: Option<String>,
        control: Option<String>,
        part: Option<String>,
        #[arg(long)]
        gesture: Option<String>,
        #[arg(long)]
        page: Option<String>,
    },
    /// Remove an instance and its links.
    Rm { instance: String },
    /// Change settings of an instance: `ogm actions set keys_1 keys=ctrl+c`. Dotted keys
    /// reach into objects. Values are JSON; anything that is not valid JSON is a string.
    Set {
        instance: String,
        #[arg(required = true)]
        assignments: Vec<String>,
    },
    /// Set how many slots of a slot group an instance has; links of removed slots go too.
    Slots {
        instance: String,
        group: String,
        count: u32,
    },
    /// Show a page of a device: its name, `next`, `previous`, or a number from 1.
    Page { device: String, page: String },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum DeliveryArg {
    Button,
    Pulse,
}

impl From<DeliveryArg> for Delivery {
    fn from(d: DeliveryArg) -> Self {
        match d {
            DeliveryArg::Button => Delivery::Button,
            DeliveryArg::Pulse => Delivery::Pulse,
        }
    }
}

fn invalid(msg: impl Into<String>) -> RpcError {
    RpcError::invalid_params(msg.into())
}

/// `send` or `keys[0].press`.
pub fn parse_port(s: &str) -> Result<PortRef> {
    let Some((group, rest)) = s.split_once('[') else {
        return Ok(PortRef::new(s));
    };
    let (index, port) = rest
        .split_once("].")
        .ok_or_else(|| invalid(format!("`{s}`: expected <port> or <group>[<n>].<port>")))?;
    let index = index
        .parse()
        .map_err(|_| invalid(format!("`{s}`: slot `{index}` is not a number")))?;
    Ok(PortRef::slot(group, index, port))
}

fn parse_part(s: &str) -> Result<PartKind> {
    match serde_json::from_value(Value::String(s.to_owned())) {
        Ok(PartKind::Unknown) | Err(_) => Err(invalid(format!(
            "unknown part `{s}` (press, turn, touch, screen, light)"
        ))),
        Ok(p) => Ok(p),
    }
}

/// A device selector as `ogm` takes it; an id of a device that is not there now is taken
/// as it is (links may name devices that are unplugged).
async fn device(api: &dyn Api, selector: &str) -> Result<DeviceId> {
    match crate::resolve(api, selector).await {
        Ok(id) => Ok(id),
        Err(_) if selector.contains(':') => Ok(DeviceId::from_raw(selector)),
        Err(e) => Err(e),
    }
}

fn instance_mut<'a>(doc: &'a mut ActionsDocument, id: &str) -> Result<&'a mut Instance> {
    doc.instances
        .iter_mut()
        .find(|i| i.id == id)
        .ok_or_else(|| invalid(format!("no instance `{id}` (ogm actions list)")))
}

/// `key=value` into an object; dotted keys make nested objects.
fn assign(settings: &mut Value, key: &str, value: Value) -> Result {
    if !settings.is_object() {
        *settings = json!({});
    }
    let mut at = settings;
    let mut parts = key.split('.').peekable();
    while let Some(k) = parts.next() {
        let obj = at.as_object_mut().ok_or_else(|| {
            invalid(format!(
                "`{key}`: `{k}` is inside a value that is no object"
            ))
        })?;
        if parts.peek().is_none() {
            obj.insert(k.to_owned(), value);
            return Ok(());
        }
        at = obj.entry(k).or_insert_with(|| json!({}));
        if !at.is_object() {
            *at = json!({});
        }
    }
    Ok(())
}

pub async fn run(api: &dyn Api, cmd: &ActionsCmd, json: bool) -> Result {
    match cmd {
        ActionsCmd::Types => {
            let types = api.actions_types().await?;
            if json {
                crate::print_json(&types);
            } else {
                print_types(&types);
            }
        }
        ActionsCmd::List => {
            let doc = api.actions_get().await?;
            if json {
                crate::print_json(&doc);
            } else {
                let types = api.actions_types().await?;
                print_list(&doc, &types);
            }
        }
        ActionsCmd::Show { instance } => {
            let doc = api.actions_get().await?;
            let inst = doc
                .instance(instance)
                .ok_or_else(|| invalid(format!("no instance `{instance}` (ogm actions list)")))?;
            if json {
                let links: Vec<&Link> = doc.links_of(instance).collect();
                crate::print_json(&json!({"instance": inst, "links": links}));
            } else {
                let types = api.actions_types().await?;
                print_instance(&doc, &types, inst);
            }
        }
        ActionsCmd::Add {
            action,
            name,
            on,
            page,
        } => {
            let mut doc = api.actions_get().await?;
            let types = api.actions_types().await?;
            if find_type(&types, action).is_none() {
                return Err(invalid(format!(
                    "no action type `{action}` is loaded (ogm actions types)"
                )));
            }
            let (mut inst, links, displaced) = match on.as_deref() {
                Some([dev, control]) => {
                    let req = AutolinkRequest {
                        action: action.clone(),
                        device: device(api, dev).await?,
                        control: control.clone(),
                        instance: None,
                        slot: None,
                        page: page.clone(),
                    };
                    let p = api.actions_autolink(&req).await?;
                    (p.instance, p.links, p.displaced)
                }
                _ => {
                    if page.is_some() {
                        return Err(invalid("--page needs --on"));
                    }
                    let id = doc.new_instance_id(action);
                    (Instance::new(id, action.clone()), Vec::new(), Vec::new())
                }
            };
            inst.name = name.clone();
            if let (Some(p), Some([dev, _])) = (page, on.as_deref()) {
                let id = device(api, dev).await?;
                if add_page(&mut doc, &id, p) && !json {
                    out!("added page `{p}` to {id}");
                }
            }
            doc.links.retain(|l| !displaced.contains(l));
            doc.instances.push(inst.clone());
            doc.links.extend(links.iter().cloned());
            api.actions_set(&doc).await?;
            if json {
                crate::print_json(&json!({"instance": inst, "links": links, "removed": displaced}));
            } else {
                println_added(&inst, &links, &displaced);
            }
        }
        ActionsCmd::Link {
            instance,
            port,
            device: dev,
            control,
            part,
            gesture,
            delivery,
            page,
            hold_ms,
            double_ms,
        } => {
            let mut doc = api.actions_get().await?;
            instance_mut(&mut doc, instance)?;
            let link = Link {
                gesture: gesture.clone(),
                delivery: delivery.map(Delivery::from),
                page: page.clone(),
                hold_ms: *hold_ms,
                double_ms: *double_ms,
                ..Link::new(
                    instance,
                    parse_port(port)?,
                    device(api, dev).await?,
                    control,
                    parse_part(part)?,
                )
            };
            if let Some(p) = &link.page
                && add_page(&mut doc, &link.device, p)
                && !json
            {
                out!("added page `{p}` to {}", link.device);
            }
            let displaced = doc.displaced(std::slice::from_ref(&link));
            doc.links.retain(|l| !displaced.contains(l));
            doc.links.push(link.clone());
            api.actions_set(&doc).await?;
            if json {
                crate::print_json(&json!({"link": link, "removed": displaced}));
            } else {
                out!("linked {}", link_text(&link));
                for l in &displaced {
                    out!("removed {} (the part has one owner)", link_text(l));
                }
            }
        }
        ActionsCmd::Unlink {
            instance,
            port,
            device: dev,
            control,
            part,
            gesture,
            page,
        } => {
            let mut doc = api.actions_get().await?;
            instance_mut(&mut doc, instance)?;
            let port = port.as_deref().map(parse_port).transpose()?;
            let dev = match dev {
                Some(d) => Some(device(api, d).await?),
                None => None,
            };
            let part = part.as_deref().map(parse_part).transpose()?;
            let matches = |l: &Link| {
                l.instance == *instance
                    && port.as_ref().is_none_or(|p| l.port == *p)
                    && dev.as_ref().is_none_or(|d| l.device == *d)
                    && control.as_ref().is_none_or(|c| l.control == *c)
                    && part.is_none_or(|p| l.part == p)
                    && gesture
                        .as_ref()
                        .is_none_or(|g| l.gesture.as_ref() == Some(g))
                    && page.as_ref().is_none_or(|p| l.page.as_ref() == Some(p))
            };
            let removed: Vec<Link> = doc.links.iter().filter(|l| matches(l)).cloned().collect();
            if removed.is_empty() {
                return Err(invalid("no link matches"));
            }
            doc.links.retain(|l| !matches(l));
            api.actions_set(&doc).await?;
            if json {
                crate::print_json(&json!({"removed": removed}));
            } else {
                for l in &removed {
                    out!("removed {}", link_text(l));
                }
            }
        }
        ActionsCmd::Rm { instance } => {
            let mut doc = api.actions_get().await?;
            instance_mut(&mut doc, instance)?;
            doc.instances.retain(|i| i.id != *instance);
            let links = doc.links_of(instance).count();
            doc.links.retain(|l| l.instance != *instance);
            api.actions_set(&doc).await?;
            if !json {
                out!("removed {instance} and {links} link(s)");
            }
        }
        ActionsCmd::Set {
            instance,
            assignments,
        } => {
            let mut doc = api.actions_get().await?;
            let inst = instance_mut(&mut doc, instance)?;
            for a in assignments {
                let (key, raw) = a
                    .split_once('=')
                    .ok_or_else(|| invalid(format!("expected key=value, got `{a}`")))?;
                assign(&mut inst.settings, key.trim(), crate::parse_value(raw))?;
            }
            let settings = inst.settings.clone();
            api.actions_set(&doc).await?;
            if json {
                crate::print_json(&settings);
            } else {
                out!("{instance}: {settings}");
            }
        }
        ActionsCmd::Slots {
            instance,
            group,
            count,
        } => {
            let mut doc = api.actions_get().await?;
            let inst = instance_mut(&mut doc, instance)?;
            inst.slots.insert(group.clone(), *count);
            let gone = |l: &Link| {
                l.instance == *instance
                    && l.port
                        .slot
                        .as_ref()
                        .is_some_and(|s| s.group == *group && s.index >= *count)
            };
            let removed = doc.links.iter().filter(|l| gone(l)).count();
            doc.links.retain(|l| !gone(l));
            api.actions_set(&doc).await?;
            if !json {
                out!("{instance}: {count} slot(s) of `{group}`; {removed} link(s) removed");
            }
        }
        ActionsCmd::Page { device: dev, page } => {
            let id = device(api, dev).await?;
            api.actions_page(&id, page).await?;
            if !json {
                let doc = api.actions_get().await?;
                out!("{id}: page {}", doc.current_page(&id).unwrap_or(page));
            }
        }
    }
    Ok(())
}

/// A link names a page the device does not have yet: add it (the first page of a device
/// becomes the one shown). Returns whether it was added.
fn add_page(doc: &mut ActionsDocument, device: &DeviceId, page: &str) -> bool {
    let pages = doc.pages.entry(device.clone()).or_default();
    if pages.pages.iter().any(|p| p == page) {
        return false;
    }
    pages.pages.push(page.to_owned());
    true
}

fn port_text(p: &ogm_protocol::actions::Port) -> String {
    let kind = match p.kind {
        PortKind::Input => {
            let d: Vec<String> = p
                .accepts
                .iter()
                .map(|d| format!("{d:?}").to_lowercase())
                .collect();
            format!("input {}", d.join("/"))
        }
        PortKind::Screen => "screen".into(),
        PortKind::Light => "light".into(),
        PortKind::Unknown => "?".into(),
    };
    let mut s = format!("{} ({kind}", p.id);
    if !p.attrs.is_empty() {
        s.push_str(&format!("; {}", p.attrs.join(", ")));
    }
    if p.optional {
        s.push_str("; optional");
    }
    s.push(')');
    s
}

fn print_types(types: &[ProviderTypes]) {
    if types.is_empty() {
        out!("no action providers loaded");
    }
    for p in types {
        out!("{}  {}", p.provider, p.name);
        for t in &p.types {
            out!("  {:<28} {}", format!("{}/{}", p.provider, t.id), t.name);
            if !t.ports.is_empty() {
                let ports: Vec<String> = t.ports.iter().map(port_text).collect();
                out!("  {:<28} ports: {}", "", ports.join(", "));
            }
            for g in &t.slot_groups {
                let ports: Vec<String> = g.ports.iter().map(port_text).collect();
                let max = g.max.map_or("…".into(), |m| m.to_string());
                out!(
                    "  {:<28} slots `{}` ({}..{max}): {}",
                    "",
                    g.id,
                    g.min,
                    ports.join(", ")
                );
            }
        }
    }
}

/// `send ⇄ streamdeck:20:AL1 / 3 / press (hold, pulse) [page Main]`.
pub fn link_text(l: &Link) -> String {
    let mut extra: Vec<String> = Vec::new();
    if let Some(g) = &l.gesture {
        extra.push(g.clone());
    }
    if let Some(d) = l.delivery {
        extra.push(format!("{d:?}").to_lowercase());
    }
    if let Some(ms) = l.hold_ms {
        extra.push(format!("hold {ms} ms"));
    }
    if let Some(ms) = l.double_ms {
        extra.push(format!("double {ms} ms"));
    }
    let mut s = format!(
        "{}.{} ⇄ {} / {} / {}",
        l.instance, l.port, l.device, l.control, l.part
    );
    if !extra.is_empty() {
        s.push_str(&format!(" ({})", extra.join(", ")));
    }
    if let Some(p) = &l.page {
        s.push_str(&format!(" [page {p}]"));
    }
    s
}

fn type_name(types: &[ProviderTypes], action: &str) -> String {
    match find_type(types, action) {
        Some(t) => serde_json::to_value(&t.name)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| t.id.clone()),
        None => "(not loaded)".into(),
    }
}

fn print_list(doc: &ActionsDocument, types: &[ProviderTypes]) {
    if doc.instances.is_empty() {
        out!("no actions (ogm actions add <action> --on <device> <control>)");
    }
    for i in &doc.instances {
        let links = doc.links_of(&i.id).count();
        let name = i
            .name
            .as_deref()
            .map(|n| format!("\"{n}\"  "))
            .unwrap_or_default();
        out!(
            "{:<20} {:<28} {name}{}  {links} link(s)",
            i.id,
            i.action,
            type_name(types, &i.action)
        );
        for l in doc.links_of(&i.id) {
            out!("    {}", link_text(l));
        }
    }
    for (device, pages) in &doc.pages {
        let current = pages.current();
        let list: Vec<String> = pages
            .pages
            .iter()
            .map(|p| {
                if Some(p.as_str()) == current {
                    format!("{p}*")
                } else {
                    p.clone()
                }
            })
            .collect();
        out!("pages of {device}: {}", list.join(", "));
    }
}

fn print_instance(doc: &ActionsDocument, types: &[ProviderTypes], inst: &Instance) {
    out!(
        "{}  {}  {}",
        inst.id,
        inst.action,
        type_name(types, &inst.action)
    );
    if let Some(n) = &inst.name {
        out!("name:     {n}");
    }
    out!("settings: {}", inst.settings);
    let ty: Option<&ActionType> = find_type(types, &inst.action);
    if let Some(ty) = ty {
        for g in &ty.slot_groups {
            out!(
                "slots:    {} = {}",
                g.id,
                inst.slot_count(ty, &g.id).unwrap_or(0)
            );
        }
        let linked = |p: &PortRef| doc.links_of(&inst.id).any(|l| l.port == *p);
        let unlinked: Vec<&str> = ty
            .ports
            .iter()
            .filter(|p| !linked(&PortRef::new(p.id.clone())))
            .map(|p| p.id.as_str())
            .collect();
        if !unlinked.is_empty() {
            out!("unlinked: {}", unlinked.join(", "));
        }
    }
    out!("links:");
    for l in doc.links_of(&inst.id) {
        out!("  {}", link_text(l));
    }
}

fn println_added(inst: &Instance, links: &[Link], displaced: &[Link]) {
    out!("added {} ({})", inst.id, inst.action);
    for l in links {
        out!("linked {}", link_text(l));
    }
    for l in displaced {
        out!("removed {} (the part has one owner)", link_text(l));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_settings() {
        assert_eq!(parse_port("send").unwrap(), PortRef::new("send"));
        assert_eq!(
            parse_port("keys[2].press").unwrap(),
            PortRef::slot("keys", 2, "press")
        );
        assert!(parse_port("keys[x].press").is_err());
        assert!(parse_port("keys[1]").is_err());
        assert_eq!(parse_part("screen").unwrap(), PartKind::Screen);
        assert!(parse_part("smell").is_err());

        let mut v = Value::Null;
        assign(&mut v, "keys", json!("ctrl+c")).unwrap();
        assign(&mut v, "style.color", json!("#ff0000")).unwrap();
        assign(&mut v, "style.size", json!(3)).unwrap();
        assert_eq!(
            v,
            json!({"keys": "ctrl+c", "style": {"color": "#ff0000", "size": 3}})
        );
        assert!(assign(&mut v, "keys.inner", json!(1)).is_ok());
        assert_eq!(v["keys"], json!({"inner": 1}));
    }

    #[test]
    fn links_read_well() {
        let l = Link::new(
            "keys_1",
            PortRef::slot("keys", 0, "press"),
            DeviceId::from_raw("sd:x:1"),
            "3",
            PartKind::Press,
        )
        .gesture("hold")
        .page("Main");
        assert_eq!(
            link_text(&l),
            "keys_1.keys[0].press ⇄ sd:x:1 / 3 / press (hold) [page Main]"
        );
    }
}
