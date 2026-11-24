//! The battery flyout's sources: UPower and power-profiles-daemon, without starting any program
//! (`neodesk.bar.power`).
//!
//! [`Power`] follows UPower's battery and power-profiles-daemon by signal, so the flyout opens with what is current and
//! changes while it is open. Keep awake is [`neodesk_services::keep_awake`], which Settings' Power page uses too.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use zbus::Connection;
use zbus::zvariant::Value;

use crate::dbus::{self, Props, Subscription};
use crate::sources::Listeners;

const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_BATTERY: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// UPower's battery, whether the computer runs on battery, and the power profile, followed by signal.
pub struct Power {
    bus: Option<Connection>,
    /// The battery's UPower properties.
    pub battery: RefCell<Props>,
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
        power.subscriptions.replace(subscriptions);
        power
    }

    fn read(self: &Rc<Self>, name: &'static str, path: &'static str, interface: &'static str) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<(Props,), _> =
                dbus::call_for(&bus, (name, path, dbus::PROPERTIES, "GetAll"), &(interface,), CALL_TIMEOUT).await;
            let Some(power) = weak.upgrade() else { return };
            let values = reply.map(|(values,)| values).unwrap_or_default();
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
