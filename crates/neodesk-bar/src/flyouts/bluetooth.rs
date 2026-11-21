//! The Bluetooth flyout of the bluetooth item, recreated from desktop-menus' bt-menu
//! (`neodesk.bar.flyouts.bluetooth`).
//!
//! ```text
//! MY DEVICES         paired devices: type, name, battery and status; choose one to connect or disconnect
//! AVAILABLE DEVICES  devices found by the scan that runs while the flyout is open; choose one to pair, trust and
//!                    connect (a pairing code, if the device shows one, is confirmed in the same style)
//! ACTIONS            turn Bluetooth on/off, forget a device, open bluetui for anything else
//! ```
//!
//! It reads the bar's BlueZ cache and follows it while open. The scan it starts is stopped when it closes; results
//! are reported as notifications.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_channel::oneshot;

use super::frame::{Action, Anchor, Cells, Column, Item, Menu, MenuSpec, Section, cells, label};
use crate::bluez::{BlueZ, DeviceInfo};
use crate::log;

/// The flyout's layer namespace.
pub const NAME: &str = "bt-menu";
const TITLE: &str = "Bluetooth";
const PLACEHOLDER: &str = "Search Bluetooth devices";
const SETTINGS_COMMAND: [&str; 3] = ["kitty", "-e", "bluetui"];
const NO_SIGNAL: i64 = -200;
/// BlueZ Icon property -> what the Type column says.
const KINDS: [(&str, &str); 16] = [
    ("audio-headset", "Headset"),
    ("audio-headphones", "Headphones"),
    ("audio-card", "Speaker"),
    ("input-mouse", "Mouse"),
    ("input-keyboard", "Keyboard"),
    ("input-gaming", "Controller"),
    ("input-tablet", "Tablet"),
    ("phone", "Phone"),
    ("computer", "Computer"),
    ("camera-photo", "Camera"),
    ("camera-video", "Camera"),
    ("printer", "Printer"),
    ("video-display", "Display"),
    ("multimedia-player", "Media"),
    ("modem", "Modem"),
    ("network-wireless", "Network"),
];
/// The table's columns.
pub const COLUMNS: [Column; 4] =
    [Column::dim("type"), Column::name("name"), Column::meter("battery"), Column::dim("status")];

fn headers() -> Cells {
    cells(&[("type", "Type"), ("name", "Device"), ("battery", "Battery"), ("status", "Status")])
}

fn plain_headers() -> Cells {
    cells(&[("type", "Type"), ("name", "Device"), ("battery", ""), ("status", "")])
}

/// What the Type column says for a device.
#[must_use]
pub fn kind(device: &DeviceInfo) -> &'static str {
    KINDS.iter().find(|(icon, _)| *icon == device.icon).map_or("Device", |(_, kind)| kind)
}

/// Open bluetui (in its own scope, so it stays open if the bar restarts).
fn settings() {
    let argv: Vec<String> = SETTINGS_COMMAND.iter().map(|s| (*s).to_owned()).collect();
    if let Err(err) = neodesk_core::launching::spawn_here(&argv) {
        log::warn(&format!("bluetui could not be started: {err}"));
    }
}

/// The Bluetooth flyout, scanning and following BlueZ while it is open.
pub struct BluetoothFlyout {
    bluez: Rc<BlueZ>,
    anchor: Option<Anchor>,
    /// The menu.
    pub menu: Menu,
    /// "Forget a device" or a pairing question, opened after the menu.
    pub follow_up: RefCell<Option<Menu>>,
    listener: Cell<Option<u64>>,
}

impl BluetoothFlyout {
    /// The flyout for `bluez`'s devices, hanging from `anchor`.
    #[must_use]
    pub fn new(bluez: Rc<BlueZ>, anchor: Option<Anchor>) -> Rc<Self> {
        let flyout = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let sections = build(&bluez, weak);
            Self {
                bluez: Rc::clone(&bluez),
                anchor: anchor.clone(),
                menu: Menu::new(NAME, anchor, MenuSpec::new(TITLE, PLACEHOLDER, &COLUMNS, sections)),
                follow_up: RefCell::new(None),
                listener: Cell::new(None),
            }
        });
        let weak = Rc::downgrade(&flyout);
        flyout.menu.flyout().on_close(Rc::new(move |action| {
            if let Some(flyout) = weak.upgrade() {
                if let Some(key) = flyout.listener.take() {
                    flyout.bluez.listeners.remove(key);
                }
                // Always: bt-menu's scan ended with its process, and the bar's connection outlives the flyout.
                flyout.bluez.scan(false);
            }
            if let Some(action) = action {
                action();
            }
        }));
        flyout
    }

    /// Show it; scan while it is open (BlueZ is followed, nothing is read again on a timer).
    pub fn open(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let key = self.bluez.listeners.add(Rc::new(move || {
            if let Some(flyout) = weak.upgrade() {
                flyout.menu.update(build(&flyout.bluez, &Rc::downgrade(&flyout)), &[], None);
            }
        }));
        self.listener.set(Some(key));
        if self.bluez.powered() {
            self.bluez.scan(true);
        }
        self.menu.open();
    }

    /// Whether it still follows BlueZ.
    #[must_use]
    pub fn following(&self) -> bool {
        self.listener.get().is_some_and(|key| self.bluez.listeners.contains(key))
    }

    /// A second flyout listing the paired devices; choosing one forgets it.
    pub fn forget(&self) {
        let mut paired: Vec<DeviceInfo> = self.bluez.devices().into_iter().filter(|d| d.paired).collect();
        paired.sort_by_key(|d| d.name.to_lowercase());
        let items = paired
            .iter()
            .map(|d| {
                let (bluez, path, name) = (Rc::clone(&self.bluez), d.path.clone(), d.name.clone());
                let action: Action = Rc::new(move || bluez.forget(&path, &name));
                Item::new(
                    cells(&[("type", kind(d)), ("name", &d.name), ("battery", ""), ("status", "Forget")]),
                    Some(action),
                )
                .key(&d.path)
            })
            .collect();
        let section = Section { title: "PAIRED DEVICES".to_owned(), headers: Some(plain_headers()), items };
        let menu = Menu::new(
            NAME,
            self.anchor.clone(),
            MenuSpec::new("Forget a device", "Search devices", &COLUMNS, vec![section]),
        );
        self.follow_up.replace(Some(menu.clone()));
        menu.open();
    }

    /// Ask a pairing question in a flyout of the same style; dismissing it says no.
    pub fn confirm(&self, title: &str, question: &str, answer: oneshot::Sender<bool>) {
        let answer = Rc::new(RefCell::new(Some(answer)));
        let reply = |yes: bool| -> Action {
            let answer = Rc::clone(&answer);
            Rc::new(move || {
                if let Some(answer) = answer.borrow_mut().take() {
                    let _ = answer.send(yes);
                }
            })
        };
        let items = vec![
            Item::new(label("Yes, pair"), Some(reply(true))).key("yes"),
            Item::new(label("No, cancel"), Some(reply(false))).key("no"),
        ];
        let section = Section { title: question.to_uppercase(), headers: None, items };
        let menu = Menu::new(
            &format!("{NAME}-confirm"),
            self.anchor.clone(),
            MenuSpec::new(title, "", &COLUMNS, vec![section]),
        );
        let no = reply(false);
        menu.flyout().on_close(Rc::new(move |action| (action.unwrap_or_else(|| Rc::clone(&no)))())); // dismissed: no
        self.follow_up.replace(Some(menu.clone()));
        menu.open();
    }
}

/// The flyout's sections as BlueZ is now (`flyout` is told when a row asks for a follow-up).
fn build(bluez: &Rc<BlueZ>, flyout: &std::rc::Weak<BluetoothFlyout>) -> Vec<Section> {
    let (path, _adapter) = bluez.adapter();
    if path.is_none() {
        return vec![
            Section {
                title: "BLUETOOTH".into(),
                headers: None,
                items: vec![Item::new(label("No Bluetooth adapter found"), None)],
            },
            Section {
                title: "ACTIONS".into(),
                headers: None,
                items: vec![Item::new(label("Bluetooth settings (bluetui)…"), Some(Rc::new(settings)))],
            },
        ];
    }
    let powered = bluez.powered();
    let devices = bluez.devices();
    let mut known: Vec<&DeviceInfo> = devices.iter().filter(|d| d.paired).collect();
    known.sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
    let mut new: Vec<&DeviceInfo> = devices.iter().filter(|d| !d.paired).collect();
    new.sort_by_key(|d| -d.rssi.unwrap_or(NO_SIGNAL));
    let mut mine = Section::new("MY DEVICES", Some(headers()));
    for device in &known {
        let (b, p, n) = (Rc::clone(bluez), device.path.clone(), device.name.clone());
        let action: Action =
            if device.connected { Rc::new(move || b.disconnect(&p, &n)) } else { Rc::new(move || b.connect(&p, &n)) };
        let battery = device.battery.map(|b| format!("{b}%")).unwrap_or_default();
        let row = cells(&[
            ("type", kind(device)),
            ("name", &device.name),
            ("battery", &battery),
            ("status", if device.connected { "Connected" } else { "Not connected" }),
        ]);
        mine.items.push(
            Item::new(row, Some(action))
                .active(device.connected)
                .meters(&[("battery", device.battery)])
                .key(&device.path),
        );
    }
    if known.is_empty() {
        mine.headers = None;
        mine.items.push(Item::new(label("No paired devices yet"), None));
    }
    let mut available = Section::new("AVAILABLE DEVICES", Some(plain_headers()));
    if powered {
        for device in &new {
            let (b, p, n, f) = (Rc::clone(bluez), device.path.clone(), device.name.clone(), flyout.clone());
            let action: Action = Rc::new(move || {
                let confirm = {
                    let f = f.clone();
                    Rc::new(move |title: String, question: String, answer: oneshot::Sender<bool>| {
                        if let Some(flyout) = f.upgrade() {
                            flyout.confirm(&title, &question, answer);
                        }
                    })
                };
                b.pair(&p, &n, confirm);
            });
            let row = cells(&[("type", kind(device)), ("name", &device.name), ("battery", ""), ("status", "Pair")]);
            available.items.push(Item::new(row, Some(action)).key(&device.path));
        }
        if new.is_empty() {
            available.headers = None;
            available.items.push(
                Item::new(label("Searching for devices… (put the device in pairing mode)"), None).key("searching"),
            );
        }
    } else {
        available.headers = None;
        available.items.push(Item::new(label("Bluetooth is off"), None).key("off"));
    }
    let mut actions = Section::new("ACTIONS", None);
    let power = Rc::clone(bluez);
    actions.items.push(
        Item::new(
            label(if powered { "Turn Bluetooth off" } else { "Turn Bluetooth on" }),
            Some(Rc::new(move || power.power(!powered, None))),
        )
        .key("power"),
    );
    if !known.is_empty() {
        let f = flyout.clone();
        let forget: Action = Rc::new(move || {
            if let Some(flyout) = f.upgrade() {
                flyout.forget();
            }
        });
        actions.items.push(Item::new(label("Forget a device…"), Some(forget)).key("forget"));
    }
    actions.items.push(Item::new(label("Bluetooth settings (bluetui)…"), Some(Rc::new(settings))).key("settings"));
    vec![mine, available, actions]
}
