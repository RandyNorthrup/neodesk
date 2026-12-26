// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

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
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, graphene};
use indexmap::IndexMap;
use neodesk_core::paths::{self, XdgDirs};
use neodesk_services::{onedrive, tray_prefs};
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};

use crate::dbus::{self, Subscription};
use crate::flyouts::frame;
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
/// Spillover grid icon size inside the chevron flyout (`H252`).
const OVERFLOW_ICON_PX: i32 = 20;
/// Maximum columns per row in the icon-only spillover grid (`H252`).
const OVERFLOW_COLS: i32 = 4;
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
/// Sentinel key passed to listeners when every bar view should recompute visible/hidden icons.
const RELOAD_ALL: &str = "";
/// DBusMenu toggle-state: 1 on, 0 off, -1 indeterminate.
const TOGGLED: i64 = 1;
const MIXED: i64 = -1;
/// Synthetic DBusMenu IDs appended to SNI right-click menus for quick Pin/Unpin without colliding with app IDs.
const PIN_MENU_SEP_ID: i32 = i32::MIN + 1;
const PIN_MENU_ITEM_ID: i32 = i32::MIN;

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
    /// Stable application identifier (`StatusNotifierItem.Id` or built-in ID such as `neodesk.onedrive`).
    pub id: String,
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

    /// Stable identifier used to persist bar visibility in `tray-visibility.toml`.
    ///
    /// Wine's Wayland SNI bridge uses generic Win32 window-class IDs (e.g.
    /// `wine-Qt6113TrayIconMessageWindowClass-0`) that collide across unrelated Windows apps, so
    /// Wine items with a title are keyed by `wine:<title>`.
    #[must_use]
    pub fn canonical_id(&self) -> String {
        let id = self.id.trim();
        let title = self.title.trim();
        if id.starts_with("wine-") && !title.is_empty() {
            return format!("wine:{title}");
        }
        if !id.is_empty() {
            id.to_owned()
        } else if !title.is_empty() {
            title.to_owned()
        } else {
            self.key.clone()
        }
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
        let id = typed.id.clone().unwrap_or_default();
        let title = typed.title.filter(|t| !t.is_empty()).or(typed.id).unwrap_or_default();
        let tooltip = typed
            .tool_tip
            .map(|(_, _, t, text)| [t, text].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n"))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| title.clone());
        let menu = typed.menu.map_or_default(|m| m.to_string());
        return Some(Item {
            key: key.to_owned(),
            id,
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
    let id = string_of(props.get("Id"));
    let title = Some(string_of(props.get("Title"))).filter(|t| !t.is_empty()).unwrap_or_else(|| id.clone());
    let tooltip = Some(tooltip_of(props.get("ToolTip"))).filter(|t| !t.is_empty()).unwrap_or_else(|| title.clone());
    let menu = string_of(props.get("Menu"));
    Some(Item {
        key: key.to_owned(),
        id,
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
    dirs: Option<XdgDirs>,
    items: RefCell<IndexMap<String, Item>>,
    builtin_onedrive: RefCell<Option<Item>>,
    pinned: RefCell<Vec<String>>,
    listeners: ChangedList,
    next_listener: Cell<u64>,
    watcher: RefCell<Option<Watcher>>,
    followed: RefCell<IndexMap<String, Rc<Followed>>>,
    subscriptions: RefCell<Vec<Subscription>>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
}

/// The items, kept current; [`Tray::widgets`] keeps a bar's icons in step with them.
#[derive(Clone)]
pub struct Tray(Rc<TrayInner>);

impl Tray {
    /// Find or become the watcher on the session `bus` (None: no tray).
    #[must_use]
    pub fn new(bus: Option<Connection>) -> Self {
        let dirs = paths::resolve().ok();
        let pinned = dirs.as_ref().map_or_else(Vec::new, tray_prefs::load_pinned);
        let builtin_onedrive = dirs.as_ref().and_then(builtin_onedrive_item);
        let tray = Self(Rc::new(TrayInner {
            bus: bus.clone(),
            dirs,
            items: RefCell::new(IndexMap::new()),
            builtin_onedrive: RefCell::new(builtin_onedrive),
            pinned: RefCell::new(pinned),
            listeners: RefCell::new(Vec::new()),
            next_listener: Cell::new(0),
            watcher: RefCell::new(None),
            followed: RefCell::new(IndexMap::new()),
            subscriptions: RefCell::new(Vec::new()),
            monitors: RefCell::new(Vec::new()),
        }));
        tray.watch_local_state();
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

    fn watch_local_state(&self) {
        let Some(dirs) = self.0.dirs.as_ref() else { return };
        let mut monitors = Vec::new();
        for dir in [dirs.config_home.join("neodesk"), dirs.state_home.join("neodesk")] {
            let file = gio::File::for_path(&dir);
            if let Ok(mon) = file.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
                let weak = Rc::downgrade(&self.0);
                mon.connect_changed(move |_, changed, _, _| {
                    let relevant = changed.basename().is_some_and(|name| {
                        matches!(name.to_str(), Some("tray-visibility.toml" | "onedrive.toml" | "onedrive-status.json"))
                    });
                    if relevant && let Some(inner) = weak.upgrade() {
                        Tray(inner).reload_local_state();
                    }
                });
                monitors.push(mon);
            }
        }
        self.0.monitors.replace(monitors);
    }

    /// Re-read persisted tray pin prefs and built-in `OneDrive` status from disk (`H137` / `H251`).
    pub fn reload_local_state(&self) {
        let Some(dirs) = self.0.dirs.as_ref() else { return };
        let new_pinned = tray_prefs::load_pinned(dirs);
        let new_onedrive = builtin_onedrive_item(dirs);
        let mut changed = false;
        if *self.0.pinned.borrow() != new_pinned {
            self.0.pinned.replace(new_pinned);
            changed = true;
        }
        if *self.0.builtin_onedrive.borrow() != new_onedrive {
            self.0.builtin_onedrive.replace(new_onedrive);
            changed = true;
        }
        if changed {
            self.notify(RELOAD_ALL);
        }
    }

    /// Whether `item` is pinned directly visible in the top bar (unpinned apps tuck into the chevron drawer).
    #[must_use]
    pub fn is_pinned(&self, item: &Item) -> bool {
        let canonical = item.canonical_id();
        let pinned = self.0.pinned.borrow();
        tray_prefs::is_pinned(&pinned, &canonical, &item.title) || tray_prefs::is_pinned(&pinned, &item.id, "")
    }

    /// Whether `item` is tucked into the bar's collapsible chevron hidden-icons overflow (`H251`).
    #[must_use]
    pub fn is_hidden(&self, item: &Item) -> bool {
        !self.is_pinned(item)
    }

    /// Pin `item` directly visible on the top bar or unpin it back into the hidden chevron drawer (`H251`).
    pub fn set_pinned(&self, item: &Item, pin: bool) {
        let canonical = item.canonical_id();
        let updated = if let Some(dirs) = self.0.dirs.as_ref() {
            match tray_prefs::set_pinned_aliases(dirs, &canonical, &item.title, &[item.id.as_str()], pin) {
                Ok(list) => list,
                Err(err) => {
                    crate::log::warn(&format!("tray-visibility.toml could not be saved: {err}"));
                    return;
                }
            }
        } else {
            let mut list = self.0.pinned.borrow().clone();
            list.retain(|e| {
                !e.eq_ignore_ascii_case(&canonical)
                    && !e.eq_ignore_ascii_case(&item.title)
                    && !e.eq_ignore_ascii_case(&item.id)
            });
            if pin && !canonical.is_empty() {
                list.push(canonical);
            }
            list
        };
        self.0.pinned.replace(updated);
        self.notify(RELOAD_ALL);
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

    /// The items, in display order (built-in `OneDrive` backup indicator first when active, then SNI items).
    #[must_use]
    pub fn items(&self) -> Vec<Item> {
        let mut out = Vec::new();
        if let Some(od) = self.0.builtin_onedrive.borrow().clone() {
            out.push(od);
        }
        out.extend(self.0.items.borrow().values().cloned());
        out
    }

    /// Active (non-passive) items currently pinned directly onto the bar.
    #[must_use]
    pub fn visible_items(&self) -> Vec<Item> {
        self.items().into_iter().filter(|item| item.shown() && !self.is_hidden(item)).collect()
    }

    /// Active (non-passive) items currently tucked into the bar's `▾` hidden-icons overflow (`H137`).
    #[must_use]
    pub fn hidden_items(&self) -> Vec<Item> {
        self.items().into_iter().filter(|item| item.shown() && self.is_hidden(item)).collect()
    }

    fn item(&self, key: &str) -> Option<Item> {
        if key == tray_prefs::ONEDRIVE_TRAY_ID {
            return self.0.builtin_onedrive.borrow().clone();
        }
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
            let Ok((val,)) = reply else {
                // Keep the existing tray icon list intact if the external watcher briefly times out (`L17`).
                return;
            };
            let keys: Vec<String> = match &*val {
                Value::Array(array) => array.iter().map(dbus::value_string).collect(),
                _ => return,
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

    /// Keep `tray_box` showing an icon per shown item, plus a collapsible `▾` hidden-icons overflow popout (`H137`).
    pub fn widgets(&self, tray_box: &gtk4::Box) {
        let view = TrayView::new(self.clone(), tray_box.clone());
        let key = self.0.next_listener.get();
        self.0.next_listener.set(key + 1);
        let held = Rc::clone(&view);
        self.0.listeners.borrow_mut().push((key, Rc::new(move |changed| held.changed(changed))));
        view.sync_all();
        // The bar went (its monitor was unplugged): its row stops following the tray.
        let weak = Rc::downgrade(&self.0);
        tray_box.connect_destroy(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.listeners.borrow_mut().retain(|(k, _)| *k != key);
            }
        });
    }

    /// React to a click on `item`'s icon as Waybar did, with built-in `OneDrive` & fallback menu support (`H137`/`H138`).
    pub fn clicked(&self, item: &Item, widget: &gtk4::Widget, button: u32, x: f64, y: f64) {
        if item.key == tray_prefs::ONEDRIVE_TRAY_ID {
            if button == MIDDLE {
                spawn_detached(&["neodesk-shell", "onedrive", "sync"]);
            } else if let Some(dirs) = self.0.dirs.as_ref() {
                popup_onedrive_menu(self, dirs, item, widget, x, y);
            }
            return;
        }
        let Some(bus) = self.0.bus.clone() else { return };
        let at = widget_root_point(widget, x, y);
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
                let (tray, item, widget) = (self.clone(), item.clone(), widget.clone());
                let (name, path) = (item.bus_name.clone(), item.path.clone());
                dbus::spawn(async move {
                    if dbus::call(&bus, (&name, &path, ITEM, "ContextMenu"), &at, CALL_TIMEOUT).await.is_err() {
                        popup_fallback_sni_menu(&tray, &item, &widget, x, y);
                    }
                });
            } else {
                DBusMenu::popup(bus, self.clone(), item.clone(), widget.clone(), x, y);
            }
        } else if button == LEFT {
            call("Activate");
        }
    }
}

// Built-in resident cloud & background services tray indicator (`H137` / `H138`) ------------------------------------

fn spawn_detached(argv: &[&str]) {
    let owned: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
    let no_env: Option<&HashMap<String, String>> = None;
    if let Err(err) = neodesk_core::launching::spawn(&owned, no_env) {
        crate::log::warn(&format!("tray action `{}` failed: {err}", argv.join(" ")));
    }
}

fn user_unit_active(unit: &str) -> bool {
    Command::new("systemctl").args(["--user", "is-active", "--quiet", unit]).status().is_ok_and(|s| s.success())
}

fn builtin_onedrive_item(dirs: &XdgDirs) -> Option<Item> {
    let cfg = onedrive::load_config(dirs);
    let status = onedrive::read_status(dirs);
    let local_root = cfg.resolved_root(dirs);
    if !cfg.enabled && !status.connected && !local_root.is_dir() {
        return None;
    }
    let label = cfg.display_label().to_owned();
    let summary = onedrive_summary(&cfg, &status);
    Some(Item {
        key: tray_prefs::ONEDRIVE_TRAY_ID.to_owned(),
        id: tray_prefs::ONEDRIVE_TRAY_ID.to_owned(),
        bus_name: String::new(),
        path: String::new(),
        title: label.clone(),
        tooltip: format!("{label} — {summary}\n{}", local_root.display()),
        status: if status.state == onedrive::SyncState::Error {
            NEEDS_ATTENTION.to_owned()
        } else {
            "Active".to_owned()
        },
        icon_name: "neodesk-onedrive".to_owned(),
        icon_theme_path: String::new(),
        pixmaps: Vec::new(),
        attention_icon_name: "neodesk-onedrive".to_owned(),
        attention_pixmaps: Vec::new(),
        menu: String::new(),
        item_is_menu: true,
    })
}

fn onedrive_summary(cfg: &onedrive::OneDriveConfig, status: &onedrive::OneDriveStatus) -> String {
    match status.state {
        onedrive::SyncState::Syncing => "Syncing folders…".to_owned(),
        onedrive::SyncState::Error => {
            let short: String = status.message.chars().take(48).collect();
            if short.is_empty() { "Sync error".to_owned() } else { format!("Sync issue: {short}") }
        }
        onedrive::SyncState::Paused => "Background sync paused".to_owned(),
        onedrive::SyncState::UpToDate => {
            if !cfg.enabled || !user_unit_active("neodesk-onedrive.timer") {
                "Background sync paused".to_owned()
            } else if status.files_synced > 0 {
                format!("Up to date ({} files)", status.files_synced)
            } else {
                "Up to date".to_owned()
            }
        }
        onedrive::SyncState::NotConnected => {
            if status.connected {
                "Connected & syncing".to_owned()
            } else {
                "Ready to sign in".to_owned()
            }
        }
    }
}

fn popup_onedrive_menu(tray: &Tray, dirs: &XdgDirs, item: &Item, under: &gtk4::Widget, x: f64, _y: f64) {
    let cfg = onedrive::load_config(dirs);
    let status = onedrive::read_status(dirs);
    let local_root = cfg.resolved_root(dirs);
    let summary = onedrive_summary(&cfg, &status);
    let timer_active = user_unit_active("neodesk-onedrive.timer");
    let usbmux_active = user_unit_active("neodesk-usbmux-bridge.service");
    let ble_active = user_unit_active("neodesk-ble-bridge.service");
    let hidden = tray.is_hidden(item);

    let bg_children = vec![
        Entry::item(21, "Check Microsoft Office Updates"),
        Entry::item(22, "Check Adobe Creative Cloud Updates"),
        Entry::item(23, "System & App Updates…"),
        Entry::separator(24),
        Entry::item(25, if usbmux_active { "Apple USB Bridge: Active (Restart)" } else { "Apple USB Bridge: Start" }),
        Entry::item(
            26,
            if ble_active { "Android Bluetooth Bridge: Active (Restart)" } else { "Android Bluetooth Bridge: Start" },
        ),
    ];
    let mut header = Entry::item(1, &format!("OneDrive — {summary}"));
    header.enabled = false;
    let mut bg_sub = Entry::item(20, "Background Services & Updaters");
    bg_sub.children = Some(bg_children);

    let entries = vec![
        header,
        Entry::separator(2),
        Entry::item(10, "Open OneDrive Folder"),
        Entry::item(11, "Sync OneDrive Now"),
        Entry::item(12, if timer_active { "Pause Background Sync" } else { "Resume Background Sync" }),
        Entry::separator(19),
        bg_sub,
        Entry::separator(29),
        Entry::item(30, if hidden { "Pin visible in bar" } else { "Unpin to hidden tray" }),
        Entry::item(31, "Cloud & Backup Settings…"),
    ];

    let tray_c = tray.clone();
    let item_c = item.clone();
    let folder = local_root.display().to_string();
    let hooks = Rc::new(Hooks {
        chosen: Box::new(move |id| match id {
            10 => spawn_detached(&["neodesk-explorer", "--open", &folder]),
            11 => spawn_detached(&["neodesk-shell", "onedrive", "sync"]),
            12 => {
                let verb = if timer_active { "stop" } else { "start" };
                spawn_detached(&["systemctl", "--user", verb, "neodesk-onedrive.timer"]);
                tray_c.reload_local_state();
            }
            21 => spawn_detached(&["neodesk-compat", "--update-office-all"]),
            22 => spawn_detached(&["neodesk-compat", "--update-adobe-all"]),
            23 => frame::open_settings("updates"),
            25 => spawn_detached(&["systemctl", "--user", "restart", "neodesk-usbmux-bridge.service"]),
            26 => spawn_detached(&["systemctl", "--user", "restart", "neodesk-ble-bridge.service"]),
            30 => tray_c.set_pinned(&item_c, hidden),
            31 => frame::open_settings("maintenance"),
            _ => {}
        }),
        opened: Box::new(|_| {}),
        closed: Box::new(|_| {}),
    });
    let anchor_y = f64::from(under.height().saturating_sub(1));
    popup_ephemeral_menu(&entries, hooks, under, x, anchor_y);
}

fn popup_fallback_sni_menu(tray: &Tray, item: &Item, under: &gtk4::Widget, x: f64, y: f64) {
    let hidden = tray.is_hidden(item);
    let label = if item.title.is_empty() { "Open Application".to_owned() } else { format!("Open {}", item.title) };
    let entries = vec![
        Entry::item(1, &label),
        Entry::separator(2),
        Entry::item(3, if hidden { "Pin visible in bar" } else { "Unpin to hidden tray" }),
    ];
    let (tray_c, item_c, widget_c) = (tray.clone(), item.clone(), under.clone());
    let hooks = Rc::new(Hooks {
        chosen: Box::new(move |id| match id {
            1 => tray_c.clicked(&item_c, &widget_c, LEFT, x, y),
            3 => tray_c.set_pinned(&item_c, hidden),
            _ => {}
        }),
        opened: Box::new(|_| {}),
        closed: Box::new(|_| {}),
    });
    let anchor_y = f64::from(under.height().saturating_sub(1));
    popup_ephemeral_menu(&entries, hooks, under, x, anchor_y);
}

fn popup_ephemeral_menu(entries: &[Entry], hooks: Rc<Hooks>, under: &gtk4::Widget, x: f64, y: f64) {
    let menu = TrayMenu::new(entries, hooks);
    let popover = menu.popover().clone();
    popover.set_parent(under);
    popover.set_offset(0, 7);
    let keep = RefCell::new(Some(menu.clone()));
    popover.connect_closed(move |pop| {
        keep.borrow_mut().take();
        let pop = pop.clone();
        glib::idle_add_local_once(move || {
            if pop.parent().is_some() {
                pop.unparent();
            }
        });
    });
    menu.popup_at(x, y);
}

// The icons ---------------------------------------------------------------------------------------------------------

/// Translate a widget-local `(x, y)` into top-level bar surface coordinates for SNI D-Bus calls
/// (`Activate`, `SecondaryActivate`, `ContextMenu`) so native Wine/Qt popup menus open at the icon.
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as StatusNotifierItem takes i32 coordinates
fn widget_root_point(widget: &gtk4::Widget, x: f64, y: f64) -> (i32, i32) {
    if let Some(root) = widget.root()
        && let Some(pt) = widget.compute_point(&root, &graphene::Point::new(x as f32, y as f32))
    {
        return (f64::from(pt.x()).round_ties_even() as i32, f64::from(pt.y()).round_ties_even() as i32);
    }
    (x.round_ties_even() as i32, y.round_ties_even() as i32)
}

/// Reveal `pin` only when `container` is hovered or `target` is long-pressed, returning the
/// shared `long_pressed` flag so click-release handlers ignore releases after a long press (`H252`).
fn wire_pin_reveal(
    container: &impl IsA<gtk4::Widget>,
    target: &impl IsA<gtk4::Widget>,
    pin: &gtk4::Button,
) -> Rc<Cell<bool>> {
    let long_pressed = Rc::new(Cell::new(false));
    let motion = gtk4::EventControllerMotion::new();
    let pin_enter = pin.clone();
    motion.connect_enter(move |_, _, _| pin_enter.set_visible(true));
    let (pin_leave, lp_leave) = (pin.clone(), Rc::clone(&long_pressed));
    motion.connect_leave(move |_| {
        lp_leave.set(false);
        pin_leave.set_visible(false);
    });
    container.add_controller(motion);

    let hold = gtk4::GestureLongPress::new();
    let (pin_hold, lp_hold) = (pin.clone(), Rc::clone(&long_pressed));
    hold.connect_pressed(move |_, _, _| {
        lp_hold.set(true);
        pin_hold.set_visible(true);
    });
    target.add_controller(hold);
    long_pressed
}

struct TrayIcon {
    root: gtk4::Overlay,
    image: gtk4::Image,
    item: RefCell<Item>,
    drawn: RefCell<Option<(String, Option<Pixmap>)>>,
}

impl TrayIcon {
    fn new(tray: &Tray, item: &Item) -> Rc<Self> {
        let image =
            gtk4::Image::builder().pixel_size(ICON_PX).halign(gtk4::Align::Center).valign(gtk4::Align::Center).build();
        let root =
            gtk4::Overlay::builder().child(&image).css_classes(["tray-bar-tile"]).valign(gtk4::Align::Center).build();
        let pin = gtk4::Button::builder()
            .child(&gtk4::Image::builder().icon_name("view-pin-symbolic").pixel_size(8).build())
            .css_classes(["tray-tile-pin", "pinned"])
            .halign(gtk4::Align::End)
            .valign(gtk4::Align::Start)
            .focusable(false)
            .visible(false)
            .tooltip_text("Unpin to hidden tray")
            .build();
        root.add_overlay(&pin);
        let icon = Rc::new(Self {
            root: root.clone(),
            image: image.clone(),
            item: RefCell::new(item.clone()),
            drawn: RefCell::new(None),
        });

        let long_pressed = wire_pin_reveal(&root, &image, &pin);

        let click = gtk4::GestureClick::new();
        click.set_button(0);
        let pressed_button = Rc::new(Cell::new(0_u32));
        let (weak_p, tray_p, pb_p) = (Rc::downgrade(&icon), tray.clone(), Rc::clone(&pressed_button));
        click.connect_pressed(move |gesture, _presses, x, y| {
            let button = gesture.current_button();
            pb_p.set(button);
            if button == RIGHT
                && let Some(icon) = weak_p.upgrade()
            {
                let item = icon.item.borrow().clone();
                let shift = gesture.current_event_state().contains(gdk::ModifierType::SHIFT_MASK);
                if shift {
                    popup_fallback_sni_menu(&tray_p, &item, icon.root.upcast_ref(), x, y);
                } else {
                    tray_p.clicked(&item, icon.root.upcast_ref(), RIGHT, x, y);
                }
            }
        });
        let (weak_r, tray_r, lp_rel, pb_r) =
            (Rc::downgrade(&icon), tray.clone(), Rc::clone(&long_pressed), Rc::clone(&pressed_button));
        click.connect_released(move |gesture, _presses, x, y| {
            let button = match gesture.current_button() {
                0 => pb_r.replace(0),
                b => {
                    pb_r.set(0);
                    b
                }
            };
            if button == 0 || button == RIGHT {
                return;
            }
            if lp_rel.replace(false) {
                return;
            }
            if let Some(icon) = weak_r.upgrade() {
                let item = icon.item.borrow().clone();
                tray_r.clicked(&item, icon.root.upcast_ref(), button, x, y);
            }
        });
        image.add_controller(click);

        let (weak_pin, tray_pin) = (Rc::downgrade(&icon), tray.clone());
        pin.connect_clicked(move |_| {
            if let Some(icon) = weak_pin.upgrade() {
                let item = icon.item.borrow().clone();
                let tray = tray_pin.clone();
                glib::idle_add_local_once(move || {
                    tray.set_pinned(&item, false);
                });
            }
        });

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
        let tip = if !item.tooltip.is_empty() {
            Some(item.tooltip.as_str())
        } else if !item.title.is_empty() {
            Some(item.title.as_str())
        } else {
            None
        };
        if self.image.tooltip_text().as_deref() != tip {
            self.image.set_tooltip_text(tip);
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

fn apply_item_picture(image: &gtk4::Image, item: &Item, icon_px: i32) {
    let (name, pixmaps) = item.icon();
    let pixmap = if name.is_empty() { best_pixmap(pixmaps, icon_px * image.scale_factor()).cloned() } else { None };
    if !name.is_empty() {
        if !item.icon_theme_path.is_empty() {
            add_search_path(&image.display(), &item.icon_theme_path);
        }
        image.set_icon_name(Some(name));
    } else if let Some(pixmap) = pixmap {
        let stride = usize::try_from(pixmap.width).unwrap_or(0) * BYTES_PER_PIXEL;
        let texture =
            gdk::MemoryTexture::new(pixmap.width, pixmap.height, gdk::MemoryFormat::A8r8g8b8, &pixmap.data, stride);
        image.set_paintable(Some(&texture));
    } else {
        image.clear();
    }
}

/// A bar's row of pinned tray icons plus a pure icon-only spillover chevron drawer (`H251` / `H252`).
struct TrayView {
    tray: Tray,
    tray_box: gtk4::Box,
    overflow_btn: gtk4::Button,
    overflow_chevron: gtk4::Image,
    overflow_popover: RefCell<Option<gtk4::Popover>>,
    icons: RefCell<IndexMap<String, Rc<TrayIcon>>>,
}

impl TrayView {
    fn new(tray: Tray, tray_box: gtk4::Box) -> Rc<Self> {
        let overflow_chevron = gtk4::Image::builder().icon_name("go-down-symbolic").pixel_size(13).build();
        let overflow_btn = gtk4::Button::builder()
            .child(&overflow_chevron)
            .css_classes(["tray-overflow-btn"])
            .valign(gtk4::Align::Center)
            .focusable(false)
            .visible(false)
            .build();
        overflow_btn.update_property(&[gtk4::accessible::Property::Label("Hidden background tray icons")]);
        tray_box.prepend(&overflow_btn);
        let view = Rc::new(Self {
            tray,
            tray_box,
            overflow_btn: overflow_btn.clone(),
            overflow_chevron,
            overflow_popover: RefCell::new(None),
            icons: RefCell::new(IndexMap::new()),
        });
        let weak = Rc::downgrade(&view);
        overflow_btn.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.toggle_overflow();
            }
        });
        view
    }

    /// Clone the currently open spillover popover without holding the `RefCell` borrow across GTK signals.
    fn open_popover(&self) -> Option<gtk4::Popover> {
        self.overflow_popover.borrow().clone()
    }

    /// Close the spillover popover safely (never holding `overflow_popover`'s `RefCell` borrow while
    /// `popdown()` synchronously emits `closed` and clears the slot).
    fn close_overflow(&self) {
        let pop = self.open_popover();
        if let Some(pop) = pop
            && pop.is_visible()
        {
            pop.popdown();
        }
    }

    /// Re-sync every visible icon and refresh the spillover grid if open.
    fn sync_all(self: &Rc<Self>) {
        let visible = self.tray.visible_items();
        let wanted: Vec<String> = visible.iter().map(|i| i.key.clone()).collect();
        let remove: Vec<String> = self.icons.borrow().keys().filter(|k| !wanted.contains(k)).cloned().collect();
        for key in remove {
            if let Some(icon) = self.icons.borrow_mut().shift_remove(&key) {
                self.tray_box.remove(&icon.root);
            }
        }
        let mut previous: gtk4::Widget = self.overflow_btn.clone().upcast();
        for item in &visible {
            let icon = if let Some(existing) = self.icons.borrow().get(&item.key).cloned() {
                existing.show_item(item);
                existing
            } else {
                let created = TrayIcon::new(&self.tray, item);
                self.icons.borrow_mut().insert(item.key.clone(), Rc::clone(&created));
                self.tray_box.insert_child_after(&created.root, Some(&previous));
                created
            };
            previous = icon.root.clone().upcast();
        }
        self.fit();
        if self.open_popover().is_some_and(|p| p.is_visible()) {
            self.populate_overflow();
        }
    }

    /// The item `key` came, changed or went (or `RELOAD_ALL` when visibility prefs changed).
    fn changed(self: &Rc<Self>, key: &str) {
        if key == RELOAD_ALL {
            self.sync_all();
            return;
        }
        let item = self.tray.item(key);
        let icon = self.icons.borrow().get(key).cloned();
        let show_in_bar = item.as_ref().is_some_and(|i| i.shown() && !self.tray.is_hidden(i));
        match (item, icon) {
            (Some(item), Some(icon)) if show_in_bar => icon.show_item(&item),
            (Some(item), None) if show_in_bar => {
                let icon = TrayIcon::new(&self.tray, &item);
                self.icons.borrow_mut().insert(key.to_owned(), icon);
                self.place(key);
            }
            (_, Some(icon)) => {
                self.tray_box.remove(&icon.root);
                self.icons.borrow_mut().shift_remove(key);
            }
            _ => {}
        }
        self.fit();
        if self.open_popover().is_some_and(|p| p.is_visible()) {
            self.populate_overflow();
        }
    }

    /// Keep visible icons ordered after the `▾` overflow chevron.
    fn place(&self, key: &str) {
        let icons = self.icons.borrow();
        let mut previous: gtk4::Widget = self.overflow_btn.clone().upcast();
        for other in self.tray.visible_items() {
            if other.key == key {
                break;
            }
            if let Some(icon) = icons.get(&other.key) {
                previous = icon.root.clone().upcast();
            }
        }
        if let Some(icon) = icons.get(key) {
            self.tray_box.insert_child_after(&icon.root, Some(&previous));
        }
    }

    fn fit(&self) {
        let visible_count = self.icons.borrow().len();
        let hidden_count = self.tray.hidden_items().len();
        let has_hidden = hidden_count > 0;
        if !has_hidden {
            self.close_overflow();
        }
        self.overflow_btn.set_visible(has_hidden);
        self.tray_box.set_visible(visible_count > 0 || has_hidden);
    }

    fn toggle_overflow(self: &Rc<Self>) {
        if self.open_popover().is_some_and(|p| p.is_visible()) {
            self.close_overflow();
            return;
        }
        if self.tray.hidden_items().is_empty() {
            return;
        }
        let popover = gtk4::Popover::builder()
            .has_arrow(false)
            .autohide(true)
            .position(gtk4::PositionType::Bottom)
            .css_classes(["neodesk-tray-overflow"])
            .build();
        popover.set_parent(&self.overflow_btn);
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |pop| {
            if let Some(view) = weak.upgrade() {
                view.overflow_chevron.set_icon_name(Some("go-down-symbolic"));
                view.overflow_btn.remove_css_class("open");
                if view.open_popover().as_ref() == Some(pop) {
                    view.overflow_popover.replace(None);
                }
            }
            let pop = pop.clone();
            glib::idle_add_local_once(move || {
                if pop.parent().is_some() {
                    pop.unparent();
                }
            });
        });
        self.overflow_popover.replace(Some(popover.clone()));
        self.populate_overflow();
        self.overflow_chevron.set_icon_name(Some("go-up-symbolic"));
        self.overflow_btn.add_css_class("open");
        popover.popup();
    }

    fn populate_overflow(self: &Rc<Self>) {
        let Some(popover) = self.open_popover() else { return };
        let hidden = self.tray.hidden_items();
        if hidden.is_empty() {
            self.close_overflow();
            return;
        }
        let grid = gtk4::Grid::builder().column_spacing(4).row_spacing(4).build();
        for (idx, item) in hidden.iter().enumerate() {
            let idx_i32 = i32::try_from(idx).unwrap_or(0);
            let col = idx_i32 % OVERFLOW_COLS;
            let row = idx_i32 / OVERFLOW_COLS;
            grid.attach(&self.overflow_tile(item), col, row, 1, 1);
        }
        popover.set_child(Some(&grid));
    }

    fn overflow_tile(self: &Rc<Self>, item: &Item) -> gtk4::Overlay {
        let tile = gtk4::Overlay::builder().css_classes(["tray-overflow-tile"]).build();
        let hit = gtk4::Box::builder()
            .css_classes(["tray-tile-hit"])
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .build();
        let img = gtk4::Image::builder()
            .pixel_size(OVERFLOW_ICON_PX)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        apply_item_picture(&img, item, OVERFLOW_ICON_PX);
        let tip = if !item.tooltip.is_empty() {
            Some(item.tooltip.as_str())
        } else if !item.title.is_empty() {
            Some(item.title.as_str())
        } else {
            None
        };
        hit.set_tooltip_text(tip);
        hit.append(&img);
        tile.set_child(Some(&hit));

        let pin = gtk4::Button::builder()
            .child(&gtk4::Image::builder().icon_name("view-pin-symbolic").pixel_size(9).build())
            .css_classes(["tray-tile-pin"])
            .halign(gtk4::Align::End)
            .valign(gtk4::Align::Start)
            .focusable(false)
            .visible(false)
            .tooltip_text("Pin to bar")
            .build();
        tile.add_overlay(&pin);

        let long_pressed = wire_pin_reveal(&tile, &hit, &pin);

        let click = gtk4::GestureClick::new();
        click.set_button(0);
        let pressed_button = Rc::new(Cell::new(0_u32));
        let (weak_p, item_p, pb_p) = (Rc::downgrade(self), item.clone(), Rc::clone(&pressed_button));
        click.connect_pressed(move |gesture, _, _, _| {
            let button = gesture.current_button();
            pb_p.set(button);
            if button != RIGHT {
                return;
            }
            let (weak, item) = (weak_p.clone(), item_p.clone());
            glib::idle_add_local_once(move || {
                if let Some(view) = weak.upgrade() {
                    view.close_overflow();
                    let anchor: gtk4::Widget = view.overflow_btn.clone().upcast();
                    let ax = f64::from(anchor.width()) * 0.5;
                    let ay = f64::from(anchor.height());
                    view.tray.clicked(&item, &anchor, RIGHT, ax, ay);
                }
            });
        });
        let (weak_r, item_r, lp_rel, hit_w, pb_r) =
            (Rc::downgrade(self), item.clone(), Rc::clone(&long_pressed), hit.downgrade(), Rc::clone(&pressed_button));
        click.connect_released(move |gesture, _, x, y| {
            let Some(hit_w) = hit_w.upgrade() else {
                return;
            };
            let button = match gesture.current_button() {
                0 => pb_r.replace(0),
                b => {
                    pb_r.set(0);
                    b
                }
            };
            if button == 0 || button == RIGHT {
                return;
            }
            if lp_rel.replace(false) {
                return;
            }
            if x < 0.0 || y < 0.0 || x > f64::from(hit_w.width()) || y > f64::from(hit_w.height()) {
                return;
            }
            let (weak, item) = (weak_r.clone(), item_r.clone());
            glib::idle_add_local_once(move || {
                if let Some(view) = weak.upgrade() {
                    view.close_overflow();
                    let anchor: gtk4::Widget = view.overflow_btn.clone().upcast();
                    let ax = f64::from(anchor.width()) * 0.5;
                    let ay = f64::from(anchor.height());
                    view.tray.clicked(&item, &anchor, button, ax, ay);
                }
            });
        });
        hit.add_controller(click);

        let (tray_c, item_c) = (self.tray.clone(), item.clone());
        pin.connect_clicked(move |_| {
            let (tray, item) = (tray_c.clone(), item_c.clone());
            glib::idle_add_local_once(move || {
                tray.set_pinned(&item, true);
            });
        });
        tile
    }
}

// Menus -------------------------------------------------------------------------------------------------------------

/// An item's menu (`com.canonical.dbusmenu`), shown where it was asked for and kept current while open.
struct DBusMenu {
    bus: Connection,
    tray: Tray,
    item: Item,
    bus_name: String,
    path: String,
    menu: RefCell<Option<TrayMenu>>,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl DBusMenu {
    /// Let the app prepare the menu (some fill it only now), read it, and show it at (x, y) in `under`.
    ///
    /// If the app exposes an empty `/MenuBar` placeholder (as Wine's Wayland SNI bridge does when
    /// delegating to native Win32 menus), fall back to `StatusNotifierItem.ContextMenu`, and if
    /// that fails show NeoDesk's fallback menu with Open + Pin/Unpin.
    fn popup(bus: Connection, tray: Tray, item: Item, under: gtk4::Widget, x: f64, y: f64) {
        let bus_name = item.bus_name.clone();
        let path = item.menu.clone();
        let menu = Rc::new(Self {
            bus,
            tray,
            item,
            bus_name,
            path,
            menu: RefCell::new(None),
            subscriptions: RefCell::new(Vec::new()),
        });
        let root_at = widget_root_point(&under, x, y);
        dbus::spawn(async move {
            menu.subscribe_updates().await;
            menu.about_to_show(0).await; // whatever the answer, read the layout after it
            let lines = menu.read().await.unwrap_or_default();
            if under.root().is_none() {
                // Icon was removed while awaiting D-Bus: abort cleanly and drop subscriptions (`M23`).
                menu.subscriptions.borrow_mut().clear();
                return;
            }
            if lines.is_empty() {
                menu.subscriptions.borrow_mut().clear();
                let ctx = dbus::call(
                    &menu.bus,
                    (&menu.item.bus_name, &menu.item.path, ITEM, "ContextMenu"),
                    &root_at,
                    CALL_TIMEOUT,
                )
                .await;
                if ctx.is_err() && under.root().is_some() {
                    popup_fallback_sni_menu(&menu.tray, &menu.item, &under, x, y);
                }
                return;
            }
            let with_pin = menu.with_pin_action(lines);
            let hooks = Self::build_hooks(&menu);
            let tray_menu = TrayMenu::new(&with_pin, hooks);
            tray_menu.popover().set_parent(&under);
            let held = Rc::clone(&menu);
            tray_menu.popover().connect_closed(move |popover| held.closed(popover));
            menu.menu.replace(Some(tray_menu.clone()));
            menu.event(0, "opened");
            tray_menu.popup_at(x, y);
        });
    }

    fn build_hooks(menu: &Rc<Self>) -> Rc<Hooks> {
        let (chosen, opened, closed) = (Rc::downgrade(menu), Rc::downgrade(menu), Rc::downgrade(menu));
        Rc::new(Hooks {
            chosen: Box::new(move |id| {
                if let Some(menu) = chosen.upgrade() {
                    if id == PIN_MENU_ITEM_ID {
                        let pin = menu.tray.is_hidden(&menu.item);
                        menu.tray.set_pinned(&menu.item, pin);
                    } else {
                        menu.event(id, "clicked");
                    }
                }
            }),
            opened: Box::new(move |id| {
                if let Some(menu) = opened.upgrade()
                    && id != PIN_MENU_ITEM_ID
                    && id != PIN_MENU_SEP_ID
                {
                    let about = Rc::clone(&menu);
                    dbus::spawn(async move { about.about_to_show(id).await });
                    menu.event(id, "opened");
                }
            }),
            closed: Box::new(move |id| {
                if let Some(menu) = closed.upgrade()
                    && id != PIN_MENU_ITEM_ID
                    && id != PIN_MENU_SEP_ID
                {
                    menu.event(id, "closed");
                }
            }),
        })
    }

    async fn subscribe_updates(self: &Rc<Self>) {
        let unique = if self.bus_name.starts_with(':') {
            Some(self.bus_name.clone())
        } else {
            dbus::call_for::<_, (String,)>(
                &self.bus,
                (dbus::DBUS, dbus::DBUS_PATH, dbus::DBUS, "GetNameOwner"),
                &(self.bus_name.as_str(),),
                CALL_TIMEOUT,
            )
            .await
            .ok()
            .map(|(owner,)| owner)
        };
        if let Some(unique) = unique {
            let mut subscriptions = Vec::new();
            for member in MENU_SIGNALS {
                let weak = Rc::downgrade(self);
                subscriptions.push(dbus::subscribe(
                    &self.bus,
                    dbus::rule(Some(&unique), Some(MENU), Some(member), Some(&self.path)),
                    move |_| {
                        if let Some(menu) = weak.upgrade() {
                            dbus::spawn(async move {
                                if let Some(lines) = menu.read().await
                                    && !lines.is_empty()
                                    && let Some(open) = menu.menu.borrow().as_ref()
                                {
                                    open.show_entries(&menu.with_pin_action(lines));
                                }
                            });
                        }
                    },
                    || {},
                ));
            }
            self.subscriptions.replace(subscriptions);
        }
    }

    fn with_pin_action(&self, mut lines: Vec<Entry>) -> Vec<Entry> {
        let hidden = self.tray.is_hidden(&self.item);
        lines.push(Entry::separator(PIN_MENU_SEP_ID));
        lines.push(Entry::item(PIN_MENU_ITEM_ID, if hidden { "Pin visible in bar" } else { "Unpin to hidden tray" }));
        lines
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

    #[test]
    fn builtin_onedrive_and_hidden_overflow_filtering() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: td.path().join("home"),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            state_home: td.path().join("state"),
            cache_home: td.path().join("cache"),
            runtime_dir: Some(td.path().join("run")),
        };
        // Clean sandbox without ~/OneDrive has no built-in tray item (empty tray stays hidden).
        assert!(builtin_onedrive_item(&dirs).is_none());

        std::fs::create_dir_all(dirs.home.join("OneDrive")).expect("mkdir OneDrive");
        let od = builtin_onedrive_item(&dirs).expect("built-in OneDrive item");
        assert_eq!(od.canonical_id(), tray_prefs::ONEDRIVE_TRAY_ID);
        assert_eq!(od.icon_name, "neodesk-onedrive");
        assert!(od.shown());

        let tray = Tray(Rc::new(TrayInner {
            bus: None,
            dirs: Some(dirs.clone()),
            items: RefCell::new(IndexMap::new()),
            builtin_onedrive: RefCell::new(Some(od.clone())),
            pinned: RefCell::new(Vec::new()),
            listeners: RefCell::new(Vec::new()),
            next_listener: Cell::new(0),
            watcher: RefCell::new(None),
            followed: RefCell::new(IndexMap::new()),
            subscriptions: RefCell::new(Vec::new()),
            monitors: RefCell::new(Vec::new()),
        }));
        // Background tray apps default inside the chevron hidden-icons overflow until pinned visible.
        assert_eq!(tray.visible_items(), Vec::<Item>::new());
        assert_eq!(tray.hidden_items().len(), 1);

        // Pin visible onto the top bar and verify persistence.
        tray.set_pinned(&od, true);
        assert_eq!(tray.visible_items().len(), 1);
        assert_eq!(tray.hidden_items(), Vec::<Item>::new());
        assert_eq!(tray_prefs::load_pinned(&dirs), vec![tray_prefs::ONEDRIVE_TRAY_ID.to_owned()]);

        // Unpin back into the hidden chevron drawer.
        tray.set_pinned(&od, false);
        assert_eq!(tray.visible_items(), Vec::<Item>::new());
        assert_eq!(tray.hidden_items().len(), 1);
        assert_eq!(tray_prefs::load_pinned(&dirs), Vec::<String>::new());

        // Wine SNI items with generic window-class IDs normalize to stable `wine:<title>` keys.
        let wine_sd = Item {
            key: "org.kde.StatusNotifierItem-1-1/StatusNotifierItem".to_owned(),
            id: "wine-Qt6113TrayIconMessageWindowClass-0".to_owned(),
            bus_name: "org.kde.StatusNotifierItem-1-1".to_owned(),
            path: "/StatusNotifierItem".to_owned(),
            title: "Stream Deck".to_owned(),
            tooltip: "Stream Deck".to_owned(),
            status: "Active".to_owned(),
            icon_name: String::new(),
            icon_theme_path: String::new(),
            pixmaps: Vec::new(),
            attention_icon_name: String::new(),
            attention_pixmaps: Vec::new(),
            menu: "/MenuBar".to_owned(),
            item_is_menu: false,
        };
        assert_eq!(wine_sd.canonical_id(), "wine:Stream Deck");
    }
}
