//! The system tray: StatusNotifierItem (what Waybar's tray module spoke), with its watcher, its host and DBusMenu
//! (`neodesk.bar.tray`).
//!
//! Apps register their tray items with the watcher (`org.kde.StatusNotifierWatcher`). NeoDesk is that watcher when
//! nothing else is, and takes the role over when the program holding it (Waybar) quits. Each item gives an icon (a
//! theme name or ARGB pixels), a title, a tooltip and a status; Waybar's behaviour is kept: 16 px icons 8 px apart,
//! passive items hidden, the attention icon while an item needs attention. A left click activates the item, a middle
//! click is its secondary action, and a right click opens its menu (`com.canonical.dbusmenu`) or asks it for its own.
//! The menu opens at the pointer and looks and behaves as Waybar's GTK 3 menu did (traymenu.rs).
//!
//! Bursts of change signals are read once, and only the icon that changed is updated.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use indexmap::IndexMap;
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};

use crate::dbus::{self, Subscription};
use crate::traymenu::{self, Entry, Hooks, Icon, Mark, Toggle, TrayMenu};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const DEFAULT_ITEM_PATH: &str = "/StatusNotifierItem";
/// What items without a DBusMenu put in their Menu property.
const NO_MENU: [&str; 3] = ["", "/", "/NO_DBUSMENU"];
const MENU: &str = "com.canonical.dbusmenu";
/// Waybar's default tray icon size.
pub const ICON_PX: i32 = 16;
/// `"tray": {"spacing": 8}`.
pub const SPACING_PX: i32 = 8;
const LEFT: u32 = 1;
const MIDDLE: u32 = 2;
const RIGHT: u32 = 3;
const ITEM_SIGNALS: [&str; 7] =
    ["NewIcon", "NewAttentionIcon", "NewToolTip", "NewTitle", "NewStatus", "NewOverlayIcon", "NewMenu"];
const MENU_SIGNALS: [&str; 2] = ["LayoutUpdated", "ItemsPropertiesUpdated"];
const NEEDS_ATTENTION: &str = "NeedsAttention";
const PASSIVE: &str = "Passive";
const BYTES_PER_PIXEL: usize = 4;
const CALL_TIMEOUT: Duration = Duration::from_secs(2);
/// DBusMenu toggle-state: 1 on, 0 off, -1 indeterminate.
const TOGGLED: i64 = 1;
const MIXED: i64 = -1;

// Reading items -----------------------------------------------------------------------------------------------------

/// One size of an icon: ARGB32 pixels in network byte order, as StatusNotifierItem sends them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixmap {
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
    /// The pixels.
    pub data: glib::Bytes,
}

impl Pixmap {
    /// Whether the pixels fill the stated size.
    #[must_use]
    pub fn usable(&self) -> bool {
        let (Ok(w), Ok(h)) = (usize::try_from(self.width), usize::try_from(self.height)) else { return false };
        w > 0 && h > 0 && self.data.len() >= w * h * BYTES_PER_PIXEL
    }

    fn area(&self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }
}

/// One tray item as last read: where it lives and what it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// "bus-name/object/path", as the watcher lists it.
    pub key: String,
    /// Its bus name.
    pub bus_name: String,
    /// Its object path.
    pub path: String,
    /// Its title.
    pub title: String,
    /// Its tooltip.
    pub tooltip: String,
    /// Active, Passive or NeedsAttention.
    pub status: String,
    /// Its icon's theme name.
    pub icon_name: String,
    /// A folder to look for that icon in.
    pub icon_theme_path: String,
    /// Its icon's pixels.
    pub pixmaps: Vec<Pixmap>,
    /// Its attention icon's theme name.
    pub attention_icon_name: String,
    /// Its attention icon's pixels.
    pub attention_pixmaps: Vec<Pixmap>,
    /// DBusMenu object path, "" when the item has none.
    pub menu: String,
    /// Whether a left click opens the menu.
    pub item_is_menu: bool,
}

impl Item {
    /// Waybar hides passive items.
    #[must_use]
    pub fn shown(&self) -> bool {
        self.status != PASSIVE
    }

    /// The icon to draw now: the attention icon while the item needs attention and has one.
    #[must_use]
    pub fn icon(&self) -> (&str, &[Pixmap]) {
        if self.status == NEEDS_ATTENTION
            && (!self.attention_icon_name.is_empty() || !self.attention_pixmaps.is_empty())
        {
            return (&self.attention_icon_name, &self.attention_pixmaps);
        }
        (&self.icon_name, &self.pixmaps)
    }
}

/// (bus name, object path) of an item registered as `key` (a bus name, a path, or "name/path").
#[must_use]
pub fn split_key(key: &str, sender: &str) -> (String, String) {
    if key.starts_with('/') {
        return (sender.to_owned(), key.to_owned());
    }
    match key.split_once('/') {
        Some((name, path)) if !path.is_empty() => (name.to_owned(), format!("/{path}")),
        Some((name, _)) => (name.to_owned(), DEFAULT_ITEM_PATH.to_owned()),
        None => (key.to_owned(), DEFAULT_ITEM_PATH.to_owned()),
    }
}

/// The pixmap closest to `size` (the smallest one at least that big, else the biggest).
#[must_use]
pub fn best_pixmap(pixmaps: &[Pixmap], size: i32) -> Option<&Pixmap> {
    let usable: Vec<&Pixmap> = pixmaps.iter().filter(|p| p.usable()).collect();
    let big_enough = usable.iter().filter(|p| p.width.min(p.height) >= size);
    // min()/max() keep the first of equals, as Python's do
    let mut best: Option<&Pixmap> = None;
    for pixmap in big_enough {
        if best.is_none_or(|b| pixmap.area() < b.area()) {
            best = Some(pixmap);
        }
    }
    if best.is_some() {
        return best;
    }
    for pixmap in usable {
        if best.is_none_or(|b| pixmap.area() > b.area()) {
            best = Some(pixmap);
        }
    }
    best
}

fn string_of(value: Option<&OwnedValue>) -> String {
    match value.map(|v| &**v) {
        Some(Value::Str(s)) => s.to_string(),
        Some(Value::ObjectPath(p)) => p.to_string(),
        _ => String::new(),
    }
}

fn pixmaps_of(value: Option<&OwnedValue>) -> Vec<Pixmap> {
    let Some(Value::Array(array)) = value.map(|v| &**v) else { return Vec::new() };
    if array.element_signature().to_string() != "(iiay)" {
        return Vec::new();
    }
    array
        .iter()
        .filter_map(|entry| {
            let Value::Structure(fields) = entry else { return None };
            let fields = fields.fields();
            let (Some(Value::I32(w)), Some(Value::I32(h)), Some(bytes)) =
                (fields.first(), fields.get(1), fields.get(2))
            else {
                return None;
            };
            let Value::Array(bytes) = bytes else { return None };
            let data: Vec<u8> =
                bytes.iter().filter_map(|b| if let Value::U8(b) = b { Some(*b) } else { None }).collect();
            Some(Pixmap { width: *w, height: *h, data: glib::Bytes::from_owned(data) })
        })
        .collect()
}

fn tooltip_of(value: Option<&OwnedValue>) -> String {
    let Some(Value::Structure(tooltip)) = value.map(|v| &**v) else { return String::new() };
    if tooltip.signature().to_string() != "(sa(iiay)ss)" {
        return String::new();
    }
    let text = |index: usize| match tooltip.fields().get(index) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    [text(2), text(3)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
}

/// `ToolTip`: (icon name, icon pixmaps, title, text).
type ToolTip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

/// The properties of a `GetAll` reply when they have the types the specification gives (read without copying
/// every pixel into a variant: the common case).
#[derive(serde::Deserialize, zbus::zvariant::Type, Default)]
#[zvariant(signature = "a{sv}")]
#[serde(default)]
struct Typed {
    #[serde(rename = "Title", with = "zbus::zvariant::as_value::optional")]
    title: Option<String>,
    #[serde(rename = "Id", with = "zbus::zvariant::as_value::optional")]
    id: Option<String>,
    #[serde(rename = "Status", with = "zbus::zvariant::as_value::optional")]
    status: Option<String>,
    #[serde(rename = "IconName", with = "zbus::zvariant::as_value::optional")]
    icon_name: Option<String>,
    #[serde(rename = "IconThemePath", with = "zbus::zvariant::as_value::optional")]
    icon_theme_path: Option<String>,
    #[serde(rename = "IconPixmap", with = "zbus::zvariant::as_value::optional")]
    icon_pixmap: Option<Vec<(i32, i32, Vec<u8>)>>,
    #[serde(rename = "AttentionIconName", with = "zbus::zvariant::as_value::optional")]
    attention_icon_name: Option<String>,
    #[serde(rename = "AttentionIconPixmap", with = "zbus::zvariant::as_value::optional")]
    attention_icon_pixmap: Option<Vec<(i32, i32, Vec<u8>)>>,
    #[serde(rename = "Menu", with = "zbus::zvariant::as_value::optional")]
    menu: Option<OwnedObjectPath>,
    #[serde(rename = "ItemIsMenu", with = "zbus::zvariant::as_value::optional")]
    item_is_menu: Option<bool>,
    #[serde(rename = "ToolTip", with = "zbus::zvariant::as_value::optional")]
    tool_tip: Option<ToolTip>,
}

fn pixmaps(list: Option<Vec<(i32, i32, Vec<u8>)>>) -> Vec<Pixmap> {
    list.unwrap_or_default()
        .into_iter()
        .map(|(width, height, data)| Pixmap { width, height, data: glib::Bytes::from_owned(data) })
        .collect()
}

/// An item from a `GetAll` reply's body (typed when the app kept to the specification, else read leniently).
fn item_from(key: &str, bus_name: &str, path: &str, reply: &zbus::Message) -> Option<Item> {
    let body = reply.body();
    if let Ok((typed,)) = body.deserialize::<(Typed,)>() {
        let title = typed.title.filter(|t| !t.is_empty()).or(typed.id).unwrap_or_default();
        let tooltip = typed
            .tool_tip
            .map(|(_, _, t, text)| [t, text].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n"))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| title.clone());
        let menu = typed.menu.map_or_default(|m| m.to_string());
        return Some(Item {
            key: key.to_owned(),
            bus_name: bus_name.to_owned(),
            path: path.to_owned(),
            title,
            tooltip,
            status: typed.status.filter(|s| !s.is_empty()).unwrap_or_else(|| "Active".to_owned()),
            icon_name: typed.icon_name.unwrap_or_default(),
            icon_theme_path: typed.icon_theme_path.unwrap_or_default(),
            pixmaps: pixmaps(typed.icon_pixmap),
            attention_icon_name: typed.attention_icon_name.unwrap_or_default(),
            attention_pixmaps: pixmaps(typed.attention_icon_pixmap),
            menu: if NO_MENU.contains(&menu.as_str()) { String::new() } else { menu },
            item_is_menu: typed.item_is_menu.unwrap_or(false),
        });
    }
    let (props,) = body.deserialize::<(HashMap<String, OwnedValue>,)>().ok()?;
    let title =
        Some(string_of(props.get("Title"))).filter(|t| !t.is_empty()).unwrap_or_else(|| string_of(props.get("Id")));
    let tooltip = Some(tooltip_of(props.get("ToolTip"))).filter(|t| !t.is_empty()).unwrap_or_else(|| title.clone());
    let menu = string_of(props.get("Menu"));
    Some(Item {
        key: key.to_owned(),
        bus_name: bus_name.to_owned(),
        path: path.to_owned(),
        tooltip,
        status: Some(string_of(props.get("Status"))).filter(|s| !s.is_empty()).unwrap_or_else(|| "Active".to_owned()),
        icon_name: string_of(props.get("IconName")),
        icon_theme_path: string_of(props.get("IconThemePath")),
        pixmaps: pixmaps_of(props.get("IconPixmap")),
        attention_icon_name: string_of(props.get("AttentionIconName")),
        attention_pixmaps: pixmaps_of(props.get("AttentionIconPixmap")),
        menu: if NO_MENU.contains(&menu.as_str()) { String::new() } else { menu },
        item_is_menu: matches!(props.get("ItemIsMenu").map(|v| &**v), Some(Value::Bool(true))),
        title,
    })
}

// The watcher -------------------------------------------------------------------------------------------------------

/// The watcher's items: key -> owning bus name (to drop the item when its app goes).
type Registered = Arc<Mutex<IndexMap<String, String>>>;

/// The watcher's D-Bus interface.
mod watcher_interface {
    // zbus::interface adds undocumented property-change helpers to the interface type.
    #![allow(missing_docs)] // code the zbus interface macro generates

    use futures_channel::mpsc;

    use super::{Registered, split_key};

    /// `org.kde.StatusNotifierWatcher`, served by the bar when no one else serves it (by zbus, on its own thread).
    pub struct WatcherInterface {
        pub items: Registered,
        pub changed: mpsc::UnboundedSender<()>,
    }

    // The method signatures are the StatusNotifierWatcher interface: arguments not used are still part of it.
    #[allow(clippy::unused_self, clippy::used_underscore_binding)] // the shape zbus's interface macro requires
    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl WatcherInterface {
        async fn register_status_notifier_item(
            &self,
            service: String,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) {
            let sender = header.sender().map_or_default(ToString::to_string);
            let (name, path) = split_key(&service, &sender);
            let key = format!("{name}{path}");
            let owner = if name.is_empty() { sender } else { name };
            if let Ok(mut items) = self.items.lock() {
                items.insert(key.clone(), owner);
            }
            let _ = Self::status_notifier_item_registered(&emitter, &key).await;
            let _ = self.changed.unbounded_send(());
        }

        async fn register_status_notifier_host(
            &self,
            service: String,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) {
            let _ = service; // every host is told the same: the bar shows the items
            let _ = Self::status_notifier_host_registered(&emitter).await;
        }

        #[zbus(property)]
        fn registered_status_notifier_items(&self) -> Vec<String> {
            self.items.lock().map_or_default(|items| items.keys().cloned().collect())
        }

        #[zbus(property)]
        fn is_status_notifier_host_registered(&self) -> bool {
            true
        }

        #[zbus(property)]
        fn protocol_version(&self) -> i32 {
            0
        }

        /// An item was registered.
        #[zbus(signal)]
        async fn status_notifier_item_registered(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            service: &str,
        ) -> zbus::Result<()>;

        /// An item went.
        #[zbus(signal)]
        async fn status_notifier_item_unregistered(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            service: &str,
        ) -> zbus::Result<()>;

        /// A host was registered.
        #[zbus(signal)]
        async fn status_notifier_host_registered(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
    }
}

use watcher_interface::WatcherInterface;

struct Watcher {
    items: Registered,
    _owners: Subscription,
    _changes: glib::JoinHandle<()>,
}

impl Watcher {
    /// Serve the watcher on `bus` with `known` items; `changed` runs whenever an item comes or goes.
    fn new(bus: &Connection, known: IndexMap<String, String>, changed: Rc<dyn Fn()>) -> Self {
        let items: Registered = Arc::new(Mutex::new(known));
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let interface = WatcherInterface { items: Arc::clone(&items), changed: tx };
        {
            let bus = bus.clone();
            dbus::spawn(async move {
                let _ = bus.object_server().at(WATCHER_PATH, interface).await;
                let _ = bus.request_name_with_flags(WATCHER, enumflags2::BitFlags::default()).await;
            });
        }
        let on_change = Rc::clone(&changed);
        let following = dbus::spawn(async move {
            while rx.next().await.is_some() {
                on_change();
            }
        });
        let (bus_owner, held) = (bus.clone(), Arc::clone(&items));
        let owners = dbus::subscribe(
            bus,
            dbus::rule(Some(dbus::DBUS), Some(dbus::DBUS), Some("NameOwnerChanged"), Some(dbus::DBUS_PATH)),
            move |message| {
                let Ok((name, _old, new)) = message.body().deserialize::<(String, String, String)>() else { return };
                if !new.is_empty() {
                    return; // a name was taken, not released
                }
                let gone: Vec<String> = held.lock().map_or_default(|mut items| {
                    let gone: Vec<String> = items.iter().filter(|(_, o)| **o == name).map(|(k, _)| k.clone()).collect();
                    for key in &gone {
                        items.shift_remove(key);
                    }
                    gone
                });
                for key in &gone {
                    let (bus, key) = (bus_owner.clone(), key.clone());
                    dbus::spawn(async move {
                        let _ = bus
                            .emit_signal(None::<&str>, WATCHER_PATH, WATCHER, "StatusNotifierItemUnregistered", &(key,))
                            .await;
                    });
                }
                if !gone.is_empty() {
                    changed();
                }
            },
            || {},
        );
        Self { items, _owners: owners, _changes: following }
    }

    fn keys(&self) -> Vec<String> {
        self.items.lock().map_or_default(|items| items.keys().cloned().collect())
    }
}

// The host ----------------------------------------------------------------------------------------------------------

/// What the tray holds for one item besides its properties: its signal subscriptions and a pending read.
#[derive(Default)]
struct Followed {
    subscriptions: RefCell<Vec<Subscription>>,
    reading: Cell<bool>,
    /// A change came in while a read was on its way: read again.
    stale: Cell<bool>,
}

type Changed = Rc<dyn Fn(&str)>;
type ChangedList = RefCell<Vec<(u64, Changed)>>;

struct TrayInner {
    bus: Option<Connection>,
    items: RefCell<IndexMap<String, Item>>,
    listeners: ChangedList,
    next_listener: Cell<u64>,
    watcher: RefCell<Option<Watcher>>,
    followed: RefCell<IndexMap<String, Rc<Followed>>>,
    subscriptions: RefCell<Vec<Subscription>>,
}

/// The items, kept current; [`Tray::widgets`] keeps a bar's icons in step with them.
#[derive(Clone)]
pub struct Tray(Rc<TrayInner>);

impl Tray {
    /// Find or become the watcher on the session `bus` (None: no tray).
    #[must_use]
    pub fn new(bus: Option<Connection>) -> Self {
        let tray = Self(Rc::new(TrayInner {
            bus: bus.clone(),
            items: RefCell::new(IndexMap::new()),
            listeners: RefCell::new(Vec::new()),
            next_listener: Cell::new(0),
            watcher: RefCell::new(None),
            followed: RefCell::new(IndexMap::new()),
            subscriptions: RefCell::new(Vec::new()),
        }));
        let Some(bus) = bus else { return tray };
        let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
        let has_owner = glib::MainContext::default().block_on(async {
            let _ = bus.request_name_with_flags(host.as_str(), enumflags2::BitFlags::default()).await;
            dbus::call_for::<_, (bool,)>(
                &bus,
                (dbus::DBUS, dbus::DBUS_PATH, dbus::DBUS, "NameHasOwner"),
                &(WATCHER,),
                CALL_TIMEOUT,
            )
            .await
            .map(|(owned,)| owned)
        });
        let mut subscriptions = Vec::new();
        if has_owner.is_ok_and(|owned| !owned) {
            tray.become_watcher(&bus, IndexMap::new());
        } else {
            // Waybar, while it runs; when it quits, the bar takes over (with the items it already knows)
            let weak = Rc::downgrade(&tray.0);
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule_arg0(dbus::DBUS, "NameOwnerChanged", dbus::DBUS_PATH, WATCHER),
                move |message| {
                    let Ok((_name, _old, new)) = message.body().deserialize::<(String, String, String)>() else {
                        return;
                    };
                    let Some(inner) = weak.upgrade() else { return };
                    let tray = Tray(inner);
                    if !new.is_empty() || tray.0.watcher.borrow().is_some() {
                        return;
                    }
                    let known: IndexMap<String, String> =
                        tray.0.items.borrow().iter().map(|(key, item)| (key.clone(), item.bus_name.clone())).collect();
                    if let Some(bus) = tray.0.bus.clone() {
                        tray.become_watcher(&bus, known);
                    }
                    tray.reload();
                },
                || {},
            ));
        }
        for member in ["StatusNotifierItemRegistered", "StatusNotifierItemUnregistered"] {
            let weak = Rc::downgrade(&tray.0);
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule(None, Some(WATCHER), Some(member), Some(WATCHER_PATH)),
                move |_| {
                    if let Some(inner) = weak.upgrade() {
                        Tray(inner).reload();
                    }
                },
                || {},
            ));
        }
        tray.0.subscriptions.replace(subscriptions);
        {
            let bus = bus.clone();
            dbus::spawn(async move {
                let register = (WATCHER, WATCHER_PATH, WATCHER, "RegisterStatusNotifierHost");
                let _ = dbus::call(&bus, register, &(host,), CALL_TIMEOUT).await;
            });
        }
        tray.reload();
        tray
    }

    fn become_watcher(&self, bus: &Connection, known: IndexMap<String, String>) {
        let weak = Rc::downgrade(&self.0);
        let watcher = Watcher::new(
            bus,
            known,
            Rc::new(move || {
                if let Some(inner) = weak.upgrade() {
                    Tray(inner).reload();
                }
            }),
        );
        self.0.watcher.replace(Some(watcher));
    }

    /// The items, in the order they came.
    #[must_use]
    pub fn items(&self) -> Vec<Item> {
        self.0.items.borrow().values().cloned().collect()
    }

    fn item(&self, key: &str) -> Option<Item> {
        self.0.items.borrow().get(key).cloned()
    }

    /// Re-read the list of items from the watcher; new items are read, gone ones dropped.
    pub fn reload(&self) {
        let Some(bus) = self.0.bus.clone() else { return };
        let own = self.0.watcher.borrow().as_ref().map(Watcher::keys);
        if let Some(keys) = own {
            self.listed(&bus, &keys);
            return;
        }
        let weak = Rc::downgrade(&self.0);
        dbus::spawn(async move {
            let reply: Result<(OwnedValue,), _> = dbus::call_for(
                &bus,
                (WATCHER, WATCHER_PATH, dbus::PROPERTIES, "Get"),
                &(WATCHER, "RegisteredStatusNotifierItems"),
                CALL_TIMEOUT,
            )
            .await;
            let keys: Vec<String> = match reply.as_ref().map(|(v,)| &**v) {
                Ok(Value::Array(array)) => array.iter().map(dbus::value_string).collect(),
                _ => Vec::new(),
            };
            if let Some(inner) = weak.upgrade() {
                Tray(inner).listed(&bus, &keys);
            }
        });
    }

    fn listed(&self, bus: &Connection, keys: &[String]) {
        let gone: Vec<String> = self.0.followed.borrow().keys().filter(|k| !keys.contains(k)).cloned().collect();
        for key in gone {
            self.forget(&key);
        }
        for key in keys {
            if !self.0.followed.borrow().contains_key(key) {
                self.follow(bus, key);
            }
        }
    }

    fn follow(&self, bus: &Connection, key: &str) {
        let followed = Rc::new(Followed::default());
        self.0.followed.borrow_mut().insert(key.to_owned(), Rc::clone(&followed));
        let (name, path) = split_key(key, "");
        let (bus_owned, weak, key_owned) = (bus.clone(), Rc::downgrade(&self.0), key.to_owned());
        // Signals carry the sender's unique name: a well-known item name is looked up first.
        dbus::spawn(async move {
            let unique = if name.starts_with(':') {
                Some(name.clone())
            } else {
                dbus::call_for::<_, (String,)>(
                    &bus_owned,
                    (dbus::DBUS, dbus::DBUS_PATH, dbus::DBUS, "GetNameOwner"),
                    &(name.as_str(),),
                    CALL_TIMEOUT,
                )
                .await
                .ok()
                .map(|(owner,)| owner)
            };
            let Some(inner) = weak.upgrade() else { return };
            let Some(followed) = inner.followed.borrow().get(&key_owned).cloned() else { return };
            if let Some(unique) = unique {
                let mut subscriptions = Vec::new();
                for member in ITEM_SIGNALS {
                    let (weak, key) = (Rc::downgrade(&inner), key_owned.clone());
                    subscriptions.push(dbus::subscribe(
                        &bus_owned,
                        dbus::rule(Some(&unique), Some(ITEM), Some(member), Some(&path)),
                        move |_| {
                            if let Some(inner) = weak.upgrade() {
                                Tray(inner).read(&key);
                            }
                        },
                        || {},
                    ));
                }
                followed.subscriptions.replace(subscriptions);
            }
            Tray(inner).read(&key_owned);
        });
    }

    fn forget(&self, key: &str) {
        self.0.followed.borrow_mut().shift_remove(key);
        if self.0.items.borrow_mut().shift_remove(key).is_some() {
            self.notify(key);
        }
    }

    /// Read the item's properties; signals that come while a read is on its way cost one more read, not one each.
    fn read(&self, key: &str) {
        let Some(bus) = self.0.bus.clone() else { return };
        let Some(followed) = self.0.followed.borrow().get(key).cloned() else { return };
        if followed.reading.get() {
            followed.stale.set(true);
            return;
        }
        followed.reading.set(true);
        followed.stale.set(false);
        let (name, path) = split_key(key, "");
        let (weak, key) = (Rc::downgrade(&self.0), key.to_owned());
        dbus::spawn(async move {
            let reply = dbus::call(&bus, (&name, &path, dbus::PROPERTIES, "GetAll"), &(ITEM,), CALL_TIMEOUT).await;
            let Some(inner) = weak.upgrade() else { return };
            let tray = Tray(inner);
            let Some(followed) = tray.0.followed.borrow().get(&key).cloned() else { return }; // forgotten meanwhile
            followed.reading.set(false);
            if let Some(item) = reply.ok().and_then(|reply| item_from(&key, &name, &path, &reply))
                && tray.item(&key).as_ref() != Some(&item)
            {
                tray.0.items.borrow_mut().insert(key.clone(), item);
                tray.notify(&key);
            }
            if followed.stale.get() {
                tray.read(&key);
            }
        });
    }

    fn notify(&self, key: &str) {
        let listeners: Vec<Changed> = self.0.listeners.borrow().iter().map(|(_, l)| Rc::clone(l)).collect();
        for listener in listeners {
            listener(key);
        }
    }

    /// Keep `tray_box` showing an icon per shown item, in the order the items came (one call per bar).
    pub fn widgets(&self, tray_box: &gtk4::Box) {
        let view =
            Rc::new(TrayView { tray: self.clone(), tray_box: tray_box.clone(), icons: RefCell::new(IndexMap::new()) });
        let key = self.0.next_listener.get();
        self.0.next_listener.set(key + 1);
        let held = Rc::clone(&view);
        self.0.listeners.borrow_mut().push((key, Rc::new(move |changed| held.changed(changed))));
        for item in self.0.items.borrow().keys().cloned().collect::<Vec<_>>() {
            view.changed(&item);
        }
        view.fit();
        // The bar went (its monitor was unplugged): its row stops following the tray.
        let weak = Rc::downgrade(&self.0);
        tray_box.connect_destroy(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.listeners.borrow_mut().retain(|(k, _)| *k != key);
            }
        });
    }

    /// React to a click on `item`'s icon as Waybar did.
    pub fn clicked(&self, item: &Item, widget: &gtk4::Widget, button: u32, x: f64, y: f64) {
        let Some(bus) = self.0.bus.clone() else { return };
        #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
        let at = (x.round_ties_even() as i32, y.round_ties_even() as i32);
        let call = |method: &'static str| {
            let (bus, name, path) = (bus.clone(), item.bus_name.clone(), item.path.clone());
            dbus::spawn(async move {
                let _ = dbus::call(&bus, (&name, &path, ITEM, method), &at, CALL_TIMEOUT).await;
            });
        };
        if button == MIDDLE {
            call("SecondaryActivate");
        } else if button == RIGHT || (button == LEFT && item.item_is_menu) {
            if item.menu.is_empty() {
                call("ContextMenu");
            } else {
                DBusMenu::popup(bus, item.bus_name.clone(), item.menu.clone(), widget.clone(), x, y);
            }
        } else if button == LEFT {
            call("Activate");
        }
    }
}

// The icons ---------------------------------------------------------------------------------------------------------

struct TrayIcon {
    image: gtk4::Image,
    item: RefCell<Item>,
    drawn: RefCell<Option<(String, Option<Pixmap>)>>,
}

impl TrayIcon {
    fn new(tray: &Tray, item: &Item) -> Rc<Self> {
        let image = gtk4::Image::builder().pixel_size(ICON_PX).build();
        let icon = Rc::new(Self { image: image.clone(), item: RefCell::new(item.clone()), drawn: RefCell::new(None) });
        let click = gtk4::GestureClick::new();
        click.set_button(0);
        let (weak, tray) = (Rc::downgrade(&icon), tray.clone());
        click.connect_pressed(move |gesture, _presses, x, y| {
            if let Some(icon) = weak.upgrade() {
                let item = icon.item.borrow().clone();
                tray.clicked(&item, icon.image.upcast_ref(), gesture.current_button(), x, y);
            }
        });
        image.add_controller(click);
        let weak = Rc::downgrade(&icon);
        image.connect_scale_factor_notify(move |_| {
            // sharp on a 2x screen
            if let Some(icon) = weak.upgrade() {
                let item = icon.item.borrow().clone();
                icon.show_item(&item);
            }
        });
        icon.show_item(item);
        icon
    }

    /// Show `item` as it is now (only what changed: the picture, the tooltip).
    fn show_item(&self, item: &Item) {
        self.item.replace(item.clone());
        let (name, pixmaps) = item.icon();
        let pixmap =
            if name.is_empty() { best_pixmap(pixmaps, ICON_PX * self.image.scale_factor()).cloned() } else { None };
        let wanted = (name.to_owned(), pixmap.clone());
        if self.drawn.borrow().as_ref() != Some(&wanted) {
            self.drawn.replace(Some(wanted));
            if !name.is_empty() {
                if !item.icon_theme_path.is_empty() {
                    add_search_path(&self.image.display(), &item.icon_theme_path);
                }
                self.image.set_icon_name(Some(name));
            } else if let Some(pixmap) = pixmap {
                let stride = usize::try_from(pixmap.width).unwrap_or(0) * BYTES_PER_PIXEL;
                let texture = gdk::MemoryTexture::new(
                    pixmap.width,
                    pixmap.height,
                    gdk::MemoryFormat::A8r8g8b8,
                    &pixmap.data,
                    stride,
                );
                self.image.set_paintable(Some(&texture));
            } else {
                self.image.clear();
            }
        }
        let tooltip = (!item.tooltip.is_empty()).then_some(item.tooltip.as_str());
        if self.image.tooltip_text().as_deref() != tooltip {
            self.image.set_tooltip_text(tooltip);
        }
    }
}

fn add_search_path(display: &gdk::Display, folder: &str) {
    let theme = gtk4::IconTheme::for_display(display);
    // adding it again makes GTK rescan every icon folder
    if !theme.search_path().iter().any(|p| p.to_string_lossy() == folder) {
        theme.add_search_path(folder);
    }
}

/// A bar's row of tray icons, following the tray item by item.
struct TrayView {
    tray: Tray,
    tray_box: gtk4::Box,
    icons: RefCell<IndexMap<String, Rc<TrayIcon>>>,
}

impl TrayView {
    /// The item `key` came, changed or went.
    fn changed(&self, key: &str) {
        let item = self.tray.item(key);
        let icon = self.icons.borrow().get(key).cloned();
        match (item, icon) {
            (Some(item), Some(icon)) if item.shown() => icon.show_item(&item),
            (Some(item), None) if item.shown() => {
                let icon = TrayIcon::new(&self.tray, &item);
                self.icons.borrow_mut().insert(key.to_owned(), icon);
                self.place(key);
            }
            (_, Some(icon)) => {
                self.tray_box.remove(&icon.image);
                self.icons.borrow_mut().shift_remove(key);
            }
            _ => {}
        }
        self.fit();
    }

    /// Keep the icons in the tray's order (the order the items registered), as Waybar did.
    fn place(&self, key: &str) {
        let icons = self.icons.borrow();
        let mut previous: Option<gtk4::Widget> = None;
        for other in self.tray.0.items.borrow().keys() {
            if other == key {
                break;
            }
            if let Some(icon) = icons.get(other) {
                previous = Some(icon.image.clone().upcast());
            }
        }
        if let Some(icon) = icons.get(key) {
            self.tray_box.insert_child_after(&icon.image, previous.as_ref());
        }
    }

    fn fit(&self) {
        self.tray_box.set_visible(!self.icons.borrow().is_empty());
    }
}

// Menus -------------------------------------------------------------------------------------------------------------

/// An item's menu (`com.canonical.dbusmenu`), shown where it was asked for and kept current while open.
struct DBusMenu {
    bus: Connection,
    bus_name: String,
    path: String,
    menu: RefCell<Option<TrayMenu>>,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl DBusMenu {
    /// Let the app prepare the menu (some fill it only now), read it, and show it at (x, y) in `under`.
    fn popup(bus: Connection, bus_name: String, path: String, under: gtk4::Widget, x: f64, y: f64) {
        let menu =
            Rc::new(Self { bus, bus_name, path, menu: RefCell::new(None), subscriptions: RefCell::new(Vec::new()) });
        dbus::spawn(async move {
            menu.about_to_show(0).await; // whatever the answer, read the layout after it
            let Some(lines) = menu.read().await else { return };
            let hooks = {
                let (chosen, opened, closed) = (Rc::downgrade(&menu), Rc::downgrade(&menu), Rc::downgrade(&menu));
                Rc::new(Hooks {
                    chosen: Box::new(move |id| {
                        if let Some(menu) = chosen.upgrade() {
                            menu.event(id, "clicked");
                        }
                    }),
                    opened: Box::new(move |id| {
                        if let Some(menu) = opened.upgrade() {
                            let about = Rc::clone(&menu);
                            dbus::spawn(async move { about.about_to_show(id).await });
                            menu.event(id, "opened");
                        }
                    }),
                    closed: Box::new(move |id| {
                        if let Some(menu) = closed.upgrade() {
                            menu.event(id, "closed");
                        }
                    }),
                })
            };
            let tray_menu = TrayMenu::new(&lines, hooks);
            tray_menu.popover().set_parent(&under);
            let held = Rc::clone(&menu);
            tray_menu.popover().connect_closed(move |popover| held.closed(popover));
            menu.menu.replace(Some(tray_menu.clone()));
            let unique = if menu.bus_name.starts_with(':') {
                Some(menu.bus_name.clone())
            } else {
                dbus::call_for::<_, (String,)>(
                    &menu.bus,
                    (dbus::DBUS, dbus::DBUS_PATH, dbus::DBUS, "GetNameOwner"),
                    &(menu.bus_name.as_str(),),
                    CALL_TIMEOUT,
                )
                .await
                .ok()
                .map(|(owner,)| owner)
            };
            if let Some(unique) = unique {
                let mut subscriptions = Vec::new();
                for member in MENU_SIGNALS {
                    let weak = Rc::downgrade(&menu);
                    subscriptions.push(dbus::subscribe(
                        &menu.bus,
                        dbus::rule(Some(&unique), Some(MENU), Some(member), Some(&menu.path)),
                        move |_| {
                            if let Some(menu) = weak.upgrade() {
                                dbus::spawn(async move {
                                    if let Some(lines) = menu.read().await
                                        && let Some(open) = menu.menu.borrow().as_ref()
                                    {
                                        open.show_entries(&lines);
                                    }
                                });
                            }
                        },
                        || {},
                    ));
                }
                menu.subscriptions.replace(subscriptions);
            }
            menu.event(0, "opened");
            tray_menu.popup_at(x, y);
        });
    }

    async fn about_to_show(&self, item_id: i32) {
        dbusmenu_about_to_show(&self.bus, &self.bus_name, &self.path, item_id).await;
    }

    async fn read(&self) -> Option<Vec<Entry>> {
        read_dbusmenu(&self.bus, &self.bus_name, &self.path).await
    }

    fn closed(&self, popover: &gtk4::Popover) {
        self.subscriptions.borrow_mut().clear();
        self.event(0, "closed");
        self.menu.replace(None);
        let popover = popover.clone();
        glib::idle_add_local_once(move || {
            if popover.parent().is_some() {
                popover.unparent(); // after GTK has finished closing it
            }
        });
    }

    /// Tell the app what happened to its menu item (clicked, opened, closed).
    fn event(&self, item_id: i32, kind: &str) {
        dbusmenu_event(&self.bus, &self.bus_name, &self.path, item_id, kind);
    }
}

/// Ask a `com.canonical.dbusmenu` service to populate `item_id` right before display.
pub(crate) async fn dbusmenu_about_to_show(bus: &Connection, bus_name: &str, path: &str, item_id: i32) {
    let target = (bus_name, path, MENU, "AboutToShow");
    let _ = dbus::call(bus, target, &(item_id,), CALL_TIMEOUT).await;
}

/// Read a full `com.canonical.dbusmenu` tree (`GetLayout(0, -1, [])`) into [`Entry`] rows.
pub(crate) async fn read_dbusmenu(bus: &Connection, bus_name: &str, path: &str) -> Option<Vec<Entry>> {
    let target = (bus_name, path, MENU, "GetLayout");
    let reply = dbus::call(bus, target, &(0_i32, -1_i32, Vec::<String>::new()), CALL_TIMEOUT).await;
    // The reply is (u(ia{sv}av)): a revision and the layout's structure, read as it comes (not as a variant).
    let body = reply.ok().map(|reply| reply.body());
    let reply = body.as_ref().and_then(|body| body.deserialize::<Structure<'_>>().ok());
    let entries = reply.as_ref().and_then(|reply| reply.fields().get(1)).map(entries);
    if entries.is_none() {
        crate::log::warn("the tray item's menu could not be read");
    }
    entries
}

/// Send a `com.canonical.dbusmenu` `Event` (`"clicked"`, `"opened"`, `"closed"`).
pub(crate) fn dbusmenu_event(bus: &Connection, bus_name: &str, path: &str, item_id: i32, kind: &str) {
    let (bus, name, path) = (bus.clone(), bus_name.to_owned(), path.to_owned());
    let body = (item_id, kind.to_owned(), Value::from(0_i32), 0_u32);
    dbus::spawn(async move {
        let _ = dbus::call(&bus, (&name, &path, MENU, "Event"), &body, CALL_TIMEOUT).await;
    });
}

fn props_of(value: &Value<'_>) -> HashMap<String, Value<'static>> {
    let mut found = HashMap::new();
    if let Value::Dict(dict) = value {
        for (key, value) in dict.iter() {
            let (Value::Str(key), value) = (key, value) else { continue };
            let value = if let Value::Value(inner) = value { &**inner } else { value };
            if let Ok(owned) = value.try_to_owned() {
                found.insert(key.to_string(), Value::from(owned));
            }
        }
    }
    found
}

fn bool_or(props: &HashMap<String, Value<'static>>, name: &str, default: bool) -> bool {
    match props.get(name) {
        Some(Value::Bool(b)) => *b,
        _ => default,
    }
}

fn text(props: &HashMap<String, Value<'static>>, name: &str) -> String {
    match props.get(name) {
        Some(Value::Str(s)) => s.to_string(),
        Some(Value::ObjectPath(p)) => p.to_string(),
        _ => String::new(),
    }
}

/// The visible entries of a DBusMenu layout `(ia{sv}av)`, separators included where the app put them.
#[must_use]
pub fn entries(layout: &Value<'_>) -> Vec<Entry> {
    let layout = if let Value::Value(inner) = layout { &**inner } else { layout };
    let Value::Structure(node) = layout else { return Vec::new() };
    let Some(Value::Array(children)) = node.fields().get(2) else { return Vec::new() };
    let mut found = Vec::new();
    for child in children.iter() {
        let child = if let Value::Value(inner) = child { &**inner } else { child };
        let Value::Structure(fields) = child else { continue };
        let fields = fields.fields();
        let Some(Value::I32(id)) = fields.first() else { continue };
        let props = fields.get(1).map_or_default(props_of);
        if !bool_or(&props, "visible", true) {
            continue;
        }
        if text(&props, "type") == "separator" {
            found.push(Entry::separator(*id));
            continue;
        }
        let has_children = matches!(fields.get(2), Some(Value::Array(a)) if !a.is_empty());
        let submenu = text(&props, "children-display") == "submenu" || has_children;
        let toggle_state = match props.get("toggle-state") {
            Some(Value::I32(n)) => i64::from(*n),
            _ => 0,
        };
        let icon_name = text(&props, "icon-name");
        let icon = if icon_name.is_empty() {
            match props.get("icon-data") {
                Some(Value::Array(bytes)) if !bytes.is_empty() && bytes.element_signature().to_string() == "y" => {
                    Some(Icon::Data(
                        bytes.iter().filter_map(|b| if let Value::U8(b) = b { Some(*b) } else { None }).collect(),
                    ))
                }
                _ => None,
            }
        } else {
            Some(Icon::Named(icon_name))
        };
        found.push(Entry {
            id: *id,
            label: plain_label(&text(&props, "label")),
            separator: false,
            enabled: bool_or(&props, "enabled", true),
            toggle: match text(&props, "toggle-type").as_str() {
                "checkmark" => Toggle::Check,
                "radio" => Toggle::Radio,
                _ => Toggle::None,
            },
            mark: match toggle_state {
                TOGGLED => Mark::On,
                MIXED => Mark::Mixed,
                _ => Mark::Off,
            },
            icon,
            accelerator: shortcut_label(props.get("shortcut")),
            children: submenu.then(|| entries(child)),
        });
    }
    found
}

/// A label without its mnemonic underscores ("_Open" shows "Open", "__" shows "_"), as GTK 3 drew it.
#[must_use]
pub fn plain_label(label: &str) -> String {
    let mut shown = String::new();
    let mut escaped = false;
    for ch in label.chars() {
        if ch == '_' && !escaped {
            escaped = true;
            continue;
        }
        shown.push(ch);
        escaped = false;
    }
    shown
}

/// A DBusMenu `shortcut` (`aas`, e.g. `[["Control", "q"]]`) as GTK labels it ("Ctrl+Q"); the first one only.
#[must_use]
pub fn shortcut_label(value: Option<&Value<'_>>) -> String {
    let Some(Value::Array(shortcuts)) = value else { return String::new() };
    if shortcuts.element_signature().to_string() != "as" {
        return String::new();
    }
    let Some(Value::Array(first)) = shortcuts.iter().next() else { return String::new() };
    let keys: Vec<String> = first.iter().map(dbus::value_string).collect();
    shortcut_text(&keys)
}

/// The keys of a shortcut (modifiers, then the key) as GTK labels them, "" when they are not one.
#[must_use]
pub fn shortcut_text(keys: &[String]) -> String {
    let modifier = |key: &str| match key {
        "Control" => Some("<Control>"),
        "Alt" => Some("<Alt>"),
        "Shift" => Some("<Shift>"),
        "Super" => Some("<Super>"),
        _ => None,
    };
    let Some((key, modifiers)) = keys.split_last() else { return String::new() };
    let Some(prefix) = modifiers.iter().map(|m| modifier(m)).collect::<Option<Vec<_>>>() else { return String::new() };
    let accelerator = format!("{}{key}", prefix.concat());
    match gtk4::accelerator_parse(&accelerator) {
        Some((keyval, mods)) if keyval.to_unicode().is_some() || keyval.name().is_some() => {
            gtk4::accelerator_get_label(keyval, mods).to_string()
        }
        _ => String::new(),
    }
}

/// The tray menus' look on `display` (once), in the bar's theme.
pub fn install_css(display: &gdk::Display) {
    traymenu::install_css(display);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixmap(size: i32) -> Pixmap {
        let len = usize::try_from(size * size * 4).unwrap();
        Pixmap { width: size, height: size, data: glib::Bytes::from_owned(vec![0_u8; len]) }
    }

    #[test]
    fn keys_split_as_watchers_write_them() {
        assert_eq!(
            split_key(":1.42/org/ayatana/NotificationItem/x", ""),
            (":1.42".into(), "/org/ayatana/NotificationItem/x".into())
        );
        assert_eq!(
            split_key("org.kde.StatusNotifierItem-1-1", ""),
            ("org.kde.StatusNotifierItem-1-1".into(), DEFAULT_ITEM_PATH.into())
        );
        assert_eq!(split_key("/StatusNotifierItem", ":1.9"), (":1.9".into(), "/StatusNotifierItem".into()));
    }

    #[test]
    fn the_closest_pixmap_is_drawn() {
        let sizes = [pixmap(16), pixmap(32), pixmap(64)];
        assert_eq!(best_pixmap(&sizes, 32).map(|p| p.width), Some(32));
        assert_eq!(best_pixmap(&sizes, 128).map(|p| p.width), Some(64));
        let broken = Pixmap { width: 16, height: 16, data: glib::Bytes::from_owned(vec![0_u8; 10]) };
        assert_eq!(best_pixmap(&[broken], 16), None);
    }

    #[test]
    fn labels_lose_their_mnemonics() {
        assert_eq!(plain_label("_Open"), "Open");
        assert_eq!(plain_label("Save__As"), "Save_As");
    }

    #[test]
    fn parses_real_dbusmenu_getlayout_body_structure() {
        use std::collections::HashMap;
        use zbus::zvariant::OwnedValue;

        type Node = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

        let mut item_props: HashMap<String, OwnedValue> = HashMap::new();
        item_props.insert("label".into(), OwnedValue::from(zbus::zvariant::Str::from("Save State")));
        item_props.insert("enabled".into(), OwnedValue::from(true));
        item_props.insert("visible".into(), OwnedValue::from(true));
        let item_node: Node = (101, item_props, Vec::new());
        let item_val: OwnedValue = Value::from(item_node).try_into().unwrap();

        let mut menu_props: HashMap<String, OwnedValue> = HashMap::new();
        menu_props.insert("label".into(), OwnedValue::from(zbus::zvariant::Str::from("Game")));
        menu_props.insert("children-display".into(), OwnedValue::from(zbus::zvariant::Str::from("submenu")));
        menu_props.insert("enabled".into(), OwnedValue::from(true));
        menu_props.insert("visible".into(), OwnedValue::from(true));
        let menu_node: Node = (10, menu_props, vec![item_val]);
        let menu_val: OwnedValue = Value::from(menu_node).try_into().unwrap();

        let mut root_props: HashMap<String, OwnedValue> = HashMap::new();
        root_props.insert("children-display".into(), OwnedValue::from(zbus::zvariant::Str::from("submenu")));
        root_props.insert("visible".into(), OwnedValue::from(true));
        let root_node: Node = (0, root_props, vec![menu_val]);

        let call = zbus::Message::method_call("/Menu", "GetLayout").unwrap().build(&()).unwrap();
        let reply = zbus::Message::method_return(&call.header()).unwrap().build(&(1_u32, root_node)).unwrap();
        let body = reply.body();
        let parsed = body.deserialize::<Structure<'_>>().expect("GetLayout body deserializes as Structure");
        let parsed_entries = entries(parsed.fields().get(1).expect("field 1 exists"));
        assert_eq!(parsed_entries.len(), 1, "expected 1 top-level submenu, got {parsed_entries:?}");
        assert_eq!(parsed_entries[0].label, "Game");
        assert!(parsed_entries[0].enabled);
        let sub = parsed_entries[0].children.as_ref().expect("submenu children");
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].label, "Save State");
    }
}
