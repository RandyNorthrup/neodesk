// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The battery flyout's sources: UPower and power-profiles-daemon, without starting any program
//! (`neodesk.bar.power`).
//!
//! [`Power`] follows UPower's battery and power-profiles-daemon by signal, so the flyout opens with what is current and
//! changes while it is open. Keep awake is [`neodesk_services::keep_awake`], which Settings' Power page uses too.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, Value};

use crate::dbus::{self, Props, Subscription};
use crate::sources::Listeners;

const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_BATTERY: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// A wireless peripheral battery reported by UPower (mouse, keyboard, headset, controller, stylus).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeripheralBattery {
    /// UPower D-Bus object path.
    pub path: String,
    /// Human-readable device model/name.
    pub name: String,
    /// Peripheral kind (`Headset`, `Mouse`, `Keyboard`, `Controller`, `Stylus`, …).
    pub kind: &'static str,
    /// Current battery percentage (`0..=100`).
    pub percentage: i64,
    /// Whether the peripheral is actively charging.
    pub charging: bool,
}

/// Map `UPower` `Type` enum integer to a user-friendly peripheral label.
#[must_use]
pub const fn upower_peripheral_kind(device_type: i64) -> &'static str {
    match device_type {
        5 => "Mouse",
        6 => "Keyboard",
        7 => "PDA",
        8 => "Phone",
        9 => "Media Player",
        10 => "Tablet",
        12 => "Controller",
        13 => "Stylus",
        14 => "Touchpad",
        15 => "Bluetooth",
        16 => "Speakers",
        17 => "Headset",
        18 => "Headphones",
        19 => "Audio Device",
        _ => "Peripheral",
    }
}

/// Extract a [`PeripheralBattery`] from a UPower device's property map, returning `None` for mains/system batteries.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn parse_peripheral_battery(path: &str, props: &Props) -> Option<PeripheralBattery> {
    if path.ends_with("/DisplayDevice") || dbus::boolean(props, "PowerSupply") {
        return None;
    }
    if !dbus::boolean(props, "IsPresent") {
        return None;
    }
    let dev_type = dbus::integer(props, "Type").unwrap_or(0);
    if matches!(dev_type, 0..=2) {
        return None;
    }
    let pct = props
        .get("Percentage")
        .and_then(|v| match **v {
            Value::F64(f) => Some(f.round_ties_even() as i64),
            _ => dbus::value_integer(v),
        })?
        .clamp(0, 100);
    let model = dbus::string(props, "Model");
    let vendor = dbus::string(props, "Vendor");
    let raw_name = if !model.is_empty() {
        model
    } else if !vendor.is_empty() {
        vendor
    } else {
        upower_peripheral_kind(dev_type).to_owned()
    };
    let state = dbus::integer(props, "State").unwrap_or(0);
    Some(PeripheralBattery {
        path: path.to_owned(),
        name: neodesk_core::text::format_device_name(&raw_name),
        kind: upower_peripheral_kind(dev_type),
        percentage: pct,
        charging: state == 1,
    })
}

/// UPower's battery, wireless peripheral batteries, whether the computer runs on battery, and the power profile.
pub struct Power {
    bus: Option<Connection>,
    /// The battery's UPower properties.
    pub battery: RefCell<Props>,
    /// Connected wireless peripheral batteries (headsets, mice, keyboards, controllers).
    pub peripherals: RefCell<Vec<PeripheralBattery>>,
    /// Whether the computer runs on battery (None: UPower did not say).
    pub on_battery: Cell<Option<bool>>,
    /// The power profile (None while power-profiles-daemon is not running).
    pub profile: RefCell<Option<String>>,
    /// An open power flyout.
    pub listeners: Listeners,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl Power {
    /// Follow UPower and power-profiles-daemon on the system `bus` (None: nothing to follow).
    #[must_use]
    pub fn new(bus: Option<Connection>) -> Rc<Self> {
        let power = Rc::new(Self {
            bus: bus.clone(),
            battery: RefCell::new(Props::new()),
            peripherals: RefCell::new(Vec::new()),
            on_battery: Cell::new(None),
            profile: RefCell::new(None),
            listeners: Listeners::default(),
            subscriptions: RefCell::new(Vec::new()),
        });
        let Some(bus) = bus else { return power };
        let mut subscriptions = Vec::new();
        for (name, path, interface) in [
            (UPOWER, UPOWER_BATTERY, UPOWER_DEVICE),
            (UPOWER, UPOWER_PATH, UPOWER),
            (PROFILES, PROFILES_PATH, PROFILES),
        ] {
            let (weak, ready) = (Rc::downgrade(&power), Rc::downgrade(&power));
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule_arg0(dbus::PROPERTIES, "PropertiesChanged", path, interface),
                move |_| {
                    if let Some(power) = weak.upgrade() {
                        power.read(name, path, interface);
                    }
                },
                move || {
                    if let Some(power) = ready.upgrade() {
                        power.read(name, path, interface);
                    }
                },
            ));
        }
        for signal in ["DeviceAdded", "DeviceRemoved"] {
            let (weak, ready) = (Rc::downgrade(&power), Rc::downgrade(&power));
            let initial_scan = signal == "DeviceAdded";
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule(None, Some(UPOWER), Some(signal), Some(UPOWER_PATH)),
                move |_| {
                    if let Some(power) = weak.upgrade() {
                        power.read_peripherals();
                    }
                },
                move || {
                    if initial_scan && let Some(power) = ready.upgrade() {
                        power.read_peripherals();
                    }
                },
            ));
        }
        power.subscriptions.replace(subscriptions);
        power
    }

    /// Enumerate connected non-power-supply UPower devices (mice, keyboards, headsets, gamepads).
    pub fn read_peripherals(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<(Vec<OwnedObjectPath>,), _> =
                dbus::call_for(&bus, (UPOWER, UPOWER_PATH, UPOWER, "EnumerateDevices"), &(), CALL_TIMEOUT).await;
            let Ok((paths,)) = reply else { return };
            let mut found = Vec::new();
            for obj in paths {
                let path = obj.as_str().to_owned();
                if path == UPOWER_BATTERY || path.ends_with("/DisplayDevice") {
                    continue;
                }
                let props_res: Result<(Props,), _> = dbus::call_for(
                    &bus,
                    (UPOWER, path.as_str(), dbus::PROPERTIES, "GetAll"),
                    &(UPOWER_DEVICE,),
                    CALL_TIMEOUT,
                )
                .await;
                if let Ok((props,)) = props_res
                    && let Some(periph) = parse_peripheral_battery(&path, &props)
                {
                    found.push(periph);
                }
            }
            found.sort_by_key(|a| a.name.to_lowercase());
            if let Some(power) = weak.upgrade() {
                power.peripherals.replace(found);
                power.listeners.notify();
            }
        });
    }

    fn read(self: &Rc<Self>, name: &'static str, path: &'static str, interface: &'static str) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<(Props,), _> =
                dbus::call_for(&bus, (name, path, dbus::PROPERTIES, "GetAll"), &(interface,), CALL_TIMEOUT).await;
            let Some(power) = weak.upgrade() else { return };
            let values = reply.map_or_default(|(values,)| values);
            if path == UPOWER_BATTERY {
                power.battery.replace(values);
            } else if interface == UPOWER {
                let on_battery = values.get("OnBattery").and_then(|v| match **v {
                    Value::Bool(b) => Some(b),
                    _ => None,
                });
                power.on_battery.set(on_battery);
            } else {
                let profile = values.get("ActiveProfile").and_then(|v| match &**v {
                    Value::Str(s) => Some(s.to_string()),
                    _ => None,
                });
                power.profile.replace(profile);
            }
            power.listeners.notify();
        });
    }

    /// Switch power-profiles-daemon to `profile` (its change signal then updates `profile`).
    pub fn set_profile(&self, profile: &str) {
        let Some(bus) = self.bus.clone() else { return };
        let body = (PROFILES.to_owned(), "ActiveProfile".to_owned(), Value::from(profile.to_owned()));
        dbus::spawn(async move {
            let _ = dbus::call(&bus, (PROFILES, PROFILES_PATH, dbus::PROPERTIES, "Set"), &body, CALL_TIMEOUT).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::OwnedValue;

    use super::*;

    #[test]
    fn parses_upower_peripheral_batteries_and_skips_system_batteries() {
        let mut mouse = Props::new();
        mouse.insert("PowerSupply".into(), OwnedValue::from(false));
        mouse.insert("IsPresent".into(), OwnedValue::from(true));
        mouse.insert("Type".into(), OwnedValue::from(5_u32));
        mouse.insert("Model".into(), Value::from("MX Master 3S").try_to_owned().unwrap());
        mouse.insert("Percentage".into(), Value::F64(82.0).try_to_owned().unwrap());
        mouse.insert("State".into(), OwnedValue::from(2_u32));
        let parsed = parse_peripheral_battery("/org/freedesktop/UPower/devices/mouse_dev_1", &mouse).expect("mouse");
        assert_eq!(parsed.name, "MX Master 3S");
        assert_eq!(parsed.kind, "Mouse");
        assert_eq!(parsed.percentage, 82);
        assert!(!parsed.charging);

        // Laptop system battery (PowerSupply=true) must be excluded from peripherals list.
        let mut sys_bat = mouse;
        sys_bat.insert("PowerSupply".into(), OwnedValue::from(true));
        assert!(parse_peripheral_battery("/org/freedesktop/UPower/devices/battery_BAT0", &sys_bat).is_none());
    }
}
