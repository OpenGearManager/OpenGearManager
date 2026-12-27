// SPDX-License-Identifier: MIT
//! A StatusNotifierItem and its menu, on the session bus.
//!
//! Written from <https://www.freedesktop.org/wiki/Specifications/StatusNotifierItem/> and the
//! interface `com.canonical.dbusmenu`. The crate `ksni` does the same, but its licence (the
//! Unlicense) is not on the project's list (`deny.toml`).
//!
//! zbus without its `tokio` feature, as GPUI uses it: see [`super::super::agent`].

use std::collections::HashMap;
use std::sync::Mutex;

use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use zbus::fdo::{DBusProxy, RequestNameFlags};
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Type;
use zbus::{Connection, ObjectPath, OwnedVariant, Structure, Variant, interface, proxy};

use super::Tray;
use crate::desktop::instance::Show;
use crate::desktop::{APP_ID, Event, TITLE};

const ITEM: &str = "/StatusNotifierItem";
const MENU: &str = "/MenuBar";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

pub(super) fn start(tray: Tray, events: UnboundedSender<Event>) {
    let run = move || {
        if let Err(e) = futures::executor::block_on(run(&tray, events)) {
            tracing::warn!("no tray icon: {e}");
        }
        tray.set_shown(false);
    };
    let thread = std::thread::Builder::new().name("ogm-tray".into());
    if let Err(e) = thread.spawn(run) {
        tracing::warn!("no tray icon: {e}");
    }
}

/// Tells the trays the user logs in to or restarts of the icon. Ends with the bus.
async fn run(tray: &Tray, events: UnboundedSender<Event>) -> zbus::Result<()> {
    let item = Item {
        events: events.clone(),
        token: Mutex::default(),
    };
    let connection = zbus::connection::Builder::session()
        .serve_at(ITEM, item)
        .serve_at(MENU, Menu { events })
        .build()
        .await?;
    // A name of the item's own, as the specification asks for.
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    connection
        .request_name_with_flags(name.as_str(), RequestNameFlags::DO_NOT_QUEUE)
        .await?;

    let bus = DBusProxy::new(&connection).await?;
    let mut trays = bus.receive_name_owner_changed().await?;
    let present = bus.name_has_owner(BusName::try_from(WATCHER)?).await?;
    tray.set_shown(present && register(&connection, &name).await);
    if !present {
        tracing::info!("this desktop has no tray (yet)");
    }
    while let Some(change) = trays.next().await {
        let change = change.args()?;
        if change.name() == WATCHER {
            let present = change.new_owner().is_some();
            tray.set_shown(present && register(&connection, &name).await);
        }
    }
    Ok(())
}

async fn register(connection: &Connection, name: &str) -> bool {
    let done = async {
        let watcher = WatcherProxy::new(connection).await?;
        watcher.register_status_notifier_item(name).await
    };
    match done.await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("the tray does not take the icon: {e}");
            false
        }
    }
}

#[proxy(
    interface = "org.kde.StatusNotifierWatcher",
    default_service = "org.kde.StatusNotifierWatcher",
    default_path = "/StatusNotifierWatcher"
)]
trait Watcher {
    fn register_status_notifier_item(&self, service: &str) -> zbus::Result<()>;
}

/// Width, height, and the pixels as ARGB from the top left, big-endian.
type Pixmap = (i32, i32, Vec<u8>);
/// Icon name, icon, title, text.
type ToolTip = (String, Vec<Pixmap>, String, String);

/// The app's icon, in the sizes trays want. As pictures and not by name, so that it is there
/// without the package's files.
fn icon() -> Vec<Pixmap> {
    let files: [&[u8]; 2] = [include_bytes!("32.png"), include_bytes!("128.png")];
    let pixmap = |file| {
        let image = image::load_from_memory(file).ok()?.into_rgba8();
        let (width, height) = image.dimensions();
        let argb = (image.pixels()).flat_map(|p| [p.0[3], p.0[0], p.0[1], p.0[2]]);
        Some((
            width.try_into().ok()?,
            height.try_into().ok()?,
            argb.collect(),
        ))
    };
    files.into_iter().filter_map(pixmap).collect()
}

struct Item {
    events: UnboundedSender<Event>,
    /// Lets the window take the focus; the tray gives it just before the click.
    token: Mutex<Option<String>>,
}

impl Item {
    fn show(&self) {
        let token = (self.token.lock().unwrap_or_else(|e| e.into_inner())).take();
        let _ = self
            .events
            .unbounded_send(Event::Show(Show { route: None, token }));
    }
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    fn activate(&self, _x: i32, _y: i32) {
        self.show();
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        self.show();
    }

    /// The tray shows the menu itself.
    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    fn provide_xdg_activation_token(&self, token: String) {
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = Some(token);
    }

    #[zbus(property)]
    fn category(&self) -> &str {
        "Hardware"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        APP_ID
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        TITLE
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<Pixmap> {
        icon()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> ToolTip {
        (String::new(), Vec::new(), TITLE.into(), String::new())
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'_> {
        ObjectPath::from_static_str_unchecked(MENU)
    }
}

/// The entries, by their ids; 0 is the menu itself.
const ENTRIES: [(i32, &str); 2] = [(1, "Show"), (2, "Quit")];

type Properties = HashMap<String, OwnedVariant>;

/// An entry as it is sent: id, properties, and the entries below it.
#[derive(Debug, serde::Serialize, Type)]
struct Layout(i32, Properties, Vec<OwnedVariant>);

struct Menu {
    events: UnboundedSender<Event>,
}

/// `None`: there is no such entry. All properties, whatever the tray asks for: it ignores
/// what it does not know, and there are few.
fn properties(id: i32) -> Option<Properties> {
    let (name, value) = if id == 0 {
        ("children-display", "submenu")
    } else {
        ("label", ENTRIES.iter().find(|(i, _)| *i == id)?.1)
    };
    let value = OwnedVariant::try_from(Variant::from(value)).ok()?;
    Some(HashMap::from([(name.to_owned(), value)]))
}

#[interface(name = "com.canonical.dbusmenu")]
impl Menu {
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, Layout)> {
        let unknown = || zbus::fdo::Error::InvalidArgs(format!("no menu entry {parent_id}"));
        let own = properties(parent_id).ok_or_else(unknown)?;
        let mut children = Vec::new();
        if parent_id == 0 && recursion_depth != 0 {
            for (id, _) in ENTRIES {
                let entry = Structure::builder()
                    .add_field(id)
                    .add_field(properties(id).unwrap_or_default())
                    .add_field(Vec::<Variant<'_>>::new())
                    .build()
                    .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
                let entry = OwnedVariant::try_from(Variant::from(entry));
                children.push(entry.map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?);
            }
        }
        Ok((1, Layout(parent_id, own, children)))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, Properties)> {
        // None named: all of them.
        let ids = if ids.is_empty() { vec![0, 1, 2] } else { ids };
        let all = ids.into_iter().filter_map(|id| Some((id, properties(id)?)));
        all.collect()
    }

    fn get_property(&self, id: i32, name: &str) -> zbus::fdo::Result<OwnedVariant> {
        let property = properties(id).and_then(|mut p| p.remove(name));
        property.ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no `{name}` of {id}")))
    }

    fn event(&self, id: i32, event_id: &str, _data: Variant<'_>, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        let event = match id {
            1 => Event::Show(Show::default()),
            2 => Event::Quit,
            _ => return,
        };
        let _ = self.events.unbounded_send(event);
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedVariant, u32)>) -> Vec<i32> {
        for (id, event, data, time) in events {
            self.event(id, &event, data.into(), time);
        }
        Vec::new()
    }

    /// The menu never changes.
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_in_two_sizes() {
        let sizes: Vec<_> = (icon().into_iter())
            .map(|(w, h, data)| (w, h, data.len()))
            .collect();
        assert_eq!(sizes, [(32, 32, 32 * 32 * 4), (128, 128, 128 * 128 * 4)]);
    }

    #[test]
    fn the_menu_in_the_form_of_the_interface() {
        assert_eq!(<(u32, Layout)>::SIGNATURE.to_string(), "(u(ia{sv}av))");
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let menu = Menu { events: tx };
        let (_, Layout(id, _, children)) = menu.get_layout(0, -1, Vec::new()).unwrap();
        assert_eq!((id, children.len()), (0, 2));
        assert_eq!(children[0].value_signature().to_string(), "(ia{sv}av)");
        assert!(menu.get_layout(7, -1, Vec::new()).is_err());
        assert_eq!(menu.get_group_properties(Vec::new(), Vec::new()).len(), 3);

        menu.event(2, "hovered", Variant::from(0), 0);
        menu.event(2, "clicked", Variant::from(0), 0);
        menu.event(1, "clicked", Variant::from(0), 0);
        assert_eq!(rx.try_recv().unwrap(), Event::Quit);
        assert_eq!(rx.try_recv().unwrap(), Event::Show(Show::default()));
        assert!(rx.try_recv().is_err());
    }
}
