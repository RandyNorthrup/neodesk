// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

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

use super::frame::{Action, Anchor, Column, HeaderToggle, Item, Menu, MenuSpec, Section, cells, label};
use crate::bluez::{BlueZ, DeviceInfo};

/// The flyout's layer namespace.
pub const NAME: &str = "bt-menu";
const TITLE: &str = "Bluetooth";
const PLACEHOLDER: &str = "Search Bluetooth Devices";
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
/// The table's columns (compact 3-column layout matching the 400 px uniform flyout width).
pub const COLUMNS: [Column; 3] = [Column::name("name"), Column::meter("battery"), Column::dim_end("status")];

/// What the Type column says for a device.
#[must_use]
pub fn kind(device: &DeviceInfo) -> &'static str {
    KINDS.iter().find(|(icon, _)| *icon == device.icon).map_or("Device", |(_, kind)| kind)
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
    pub fn new(bluez: &Rc<BlueZ>, anchor: Option<Anchor>) -> Rc<Self> {
        let flyout = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let sections = build(bluez, weak);
            let mut spec = MenuSpec::new(TITLE, PLACEHOLDER, &COLUMNS, sections);
            let (adapter_path, _) = bluez.adapter();
            let switcher = Rc::clone(bluez);
            spec.header_toggle = Some(HeaderToggle {
                label: "Bluetooth".to_owned(),
                active: bluez.powered(),
                sensitive: adapter_path.is_some(),
                on_toggle: Rc::new(move |on| {
                    if on {
                        let scanner = Rc::clone(&switcher);
                        switcher.power(true, Some(Box::new(move || scanner.scan(true))));
                    } else {
                        switcher.scan(false);
                        switcher.power(false, None);
                    }
                }),
            });
            spec.settings_page = Some("bluetooth");
            Self {
                bluez: Rc::clone(bluez),
                anchor: anchor.clone(),
                menu: Menu::new(NAME, anchor, spec),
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
                let (adapter_path, _) = flyout.bluez.adapter();
                flyout.menu.set_toggle(flyout.bluez.powered(), adapter_path.is_some());
                flyout.menu.update(&build(&flyout.bluez, &Rc::downgrade(&flyout)), &[], None);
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
            Item::new(label("Yes, Pair"), Some(reply(true))).key("yes"),
            Item::new(label("No, Cancel"), Some(reply(false))).key("no"),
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
        return vec![Section {
            title: "BLUETOOTH".into(),
            headers: None,
            items: vec![Item::new(label("No Bluetooth Adapter Found"), None)],
        }];
    }
    let powered = bluez.powered();
    let devices = bluez.devices();
    let mut known: Vec<&DeviceInfo> = devices.iter().filter(|d| d.paired).collect();
    known.sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
    let mut new: Vec<&DeviceInfo> = devices.iter().filter(|d| !d.paired).collect();
    new.sort_by_key(|d| -d.rssi.unwrap_or(NO_SIGNAL));
    let mut mine = Section::new("MY DEVICES", None);
    for device in &known {
        let (b, p, n) = (Rc::clone(bluez), device.path.clone(), device.name.clone());
        let action: Action =
            if device.connected { Rc::new(move || b.disconnect(&p, &n)) } else { Rc::new(move || b.connect(&p, &n)) };
        let battery = device.battery.map_or_default(|b| format!("{b}%"));
        let display_name = neodesk_core::text::format_device_name(&device.name);
        let row = cells(&[
            ("name", &display_name),
            ("battery", &battery),
            ("status", if device.connected { "Connected" } else { "Not Connected" }),
        ]);
        mine.items.push(
            Item::new(row, Some(action))
                .active(device.connected)
                .meters(&[("battery", device.battery)])
                .key(&device.path),
        );
    }
    if known.is_empty() {
        mine.items.push(Item::new(label("No Paired Devices Yet"), None));
    }
    let mut available = Section::new("AVAILABLE DEVICES", None);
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
            let display_name = neodesk_core::text::format_device_name(&device.name);
            let row = cells(&[("name", &display_name), ("battery", ""), ("status", "Pair")]);
            available.items.push(Item::new(row, Some(action)).key(&device.path));
        }
        if new.is_empty() {
            available
                .items
                .push(Item::new(label("Searching for Devices… (Put Device in Pairing Mode)"), None).key("searching"));
        }
    } else {
        available.items.push(Item::new(label("Bluetooth Is Off"), None).key("off"));
    }
    vec![mine, available]
}
