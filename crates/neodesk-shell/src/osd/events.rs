// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Smart background hardware event watchers for the OSD pill:
//! - AC charger plug / unplug (`org.freedesktop.UPower` `OnBattery`)
//! - Bluetooth headphone / device connect & disconnect (`org.bluez.Device1` `Connected` + `Battery1` `Percentage`)
//! - Caps Lock LED transitions (`/sys/class/leds/*::capslock/brightness`)
//!
//! Every watcher skips its initial reading so no spurious OSD flashes on startup, and gracefully no-ops when the
//! system bus or LED sysfs is unavailable (such as in headless sandbox tests).

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use glib::prelude::ToVariant;

use super::cards::{self, Card};

const SYS_LEDS: &str = "/sys/class/leds";
const CAPS_POLL: Duration = Duration::from_millis(500);
const DBUS_TIMEOUT_MS: i32 = 800;

const UPOWER_BUS: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_DISPLAY_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";

const BLUEZ_BUS: &str = "org.bluez";
const BLUEZ_DEVICE_IFACE: &str = "org.bluez.Device1";
const BLUEZ_BATTERY_IFACE: &str = "org.bluez.Battery1";
const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

/// Whether a BlueZ `Icon` property represents an audio output device (headphones/headset/speakers).
#[must_use]
pub fn is_audio_bluetooth_icon(icon: &str) -> bool {
    matches!(icon, "audio-headphones" | "audio-headset" | "audio-card" | "audio-speakers")
}

/// Discover `*::capslock/brightness` sysfs paths under `leds_dir` once so polling avoids repeated `read_dir` syscalls.
#[must_use]
pub fn discover_caps_lock_leds(leds_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(leds_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            name.to_str()?.ends_with("::capslock").then(|| entry.path().join("brightness"))
        })
        .collect()
}

/// Read the Caps Lock state from pre-discovered brightness files (zero directory scans).
#[must_use]
pub fn read_caps_lock_paths(paths: &[PathBuf]) -> Option<bool> {
    let mut found = false;
    for path in paths {
        let Ok(raw) = fs::read_to_string(path) else { continue };
        found = true;
        let trimmed = raw.trim();
        if trimmed != "0" && !trimmed.is_empty() {
            return Some(true);
        }
    }
    found.then_some(false)
}

/// Read the current Caps Lock LED state from `leds_dir` (usually `/sys/class/leds`).
///
/// Returns `Some(true)` if any `*::capslock/brightness` reports a non-zero value, `Some(false)` if at least one
/// Caps Lock LED exists and all report `0`, or `None` if no Caps Lock LED is present.
#[must_use]
pub fn read_caps_lock_led(leds_dir: &Path) -> Option<bool> {
    read_caps_lock_paths(&discover_caps_lock_leds(leds_dir))
}

/// Active event-watcher handles kept alive for the lifetime of [`super::card::Osd`].
pub struct EventWatcher {
    _subscriptions: Vec<gio::SignalSubscription>,
    _caps_timer: Option<glib::SourceId>,
}

impl EventWatcher {
    /// Start watching UPower, BlueZ, and Caps Lock events; emits smart OSD [`Card`]s via `on_card`.
    #[must_use]
    pub fn start(on_card: Rc<dyn Fn(Card)>) -> Self {
        let mut subscriptions = Vec::new();
        if let Ok(system) = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
            subscriptions.push(watch_upower(&system, Rc::clone(&on_card)));
            subscriptions.push(watch_bluez(&system, Rc::clone(&on_card)));
        }
        let caps_timer = watch_caps_lock(Path::new(SYS_LEDS), on_card);
        Self { _subscriptions: subscriptions, _caps_timer: caps_timer }
    }
}

fn poll_caps_lock_paths(cached_paths: &RefCell<Vec<PathBuf>>, dir: &Path) -> Option<bool> {
    let reading = {
        let paths = cached_paths.borrow();
        read_caps_lock_paths(&paths)
    };
    if reading.is_some() {
        return reading;
    }
    // Re-discover only if a previously cached keyboard LED vanished (e.g., suspend/resume or USB hotplug).
    let fresh = discover_caps_lock_leds(dir);
    let value = read_caps_lock_paths(&fresh);
    cached_paths.replace(fresh);
    value
}

fn watch_caps_lock(leds_dir: &Path, on_card: Rc<dyn Fn(Card)>) -> Option<glib::SourceId> {
    let initial_paths = discover_caps_lock_leds(leds_dir);
    let initial = read_caps_lock_paths(&initial_paths)?;
    let last = Cell::new(initial);
    let cached_paths = RefCell::new(initial_paths);
    let dir = leds_dir.to_path_buf();
    Some(glib::timeout_add_local(CAPS_POLL, move || {
        if let Some(now) = poll_caps_lock_paths(&cached_paths, &dir)
            && now != last.get()
        {
            last.set(now);
            on_card(cards::caps_lock_card(now));
        }
        glib::ControlFlow::Continue
    }))
}

fn watch_upower(system: &gio::DBusConnection, on_card: Rc<dyn Fn(Card)>) -> gio::SignalSubscription {
    let conn = system.clone();
    let last_on_battery = Cell::new(read_bool_prop(system, UPOWER_BUS, UPOWER_PATH, UPOWER_BUS, "OnBattery"));
    system.subscribe_to_signal(
        Some(UPOWER_BUS),
        Some(DBUS_PROPS_IFACE),
        Some("PropertiesChanged"),
        Some(UPOWER_PATH),
        Some(UPOWER_BUS),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let Some(changed) = signal.parameters.child_value(1).get::<glib::VariantDict>() else { return };
            let Ok(Some(on_battery)) = changed.lookup::<bool>("OnBattery") else { return };
            if last_on_battery.replace(Some(on_battery)) == Some(on_battery) {
                return;
            }
            let pct = read_f64_prop(&conn, UPOWER_BUS, UPOWER_DISPLAY_PATH, UPOWER_DEVICE_IFACE, "Percentage")
                .map(round_percent);
            on_card(cards::power_card(!on_battery, pct));
        },
    )
}

fn watch_bluez(system: &gio::DBusConnection, on_card: Rc<dyn Fn(Card)>) -> gio::SignalSubscription {
    let conn = system.clone();
    system.subscribe_to_signal(
        Some(BLUEZ_BUS),
        Some(DBUS_PROPS_IFACE),
        Some("PropertiesChanged"),
        None,
        Some(BLUEZ_DEVICE_IFACE),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let Some(changed) = signal.parameters.child_value(1).get::<glib::VariantDict>() else { return };
            let Ok(Some(connected)) = changed.lookup::<bool>("Connected") else { return };
            let path = signal.object_path;
            let name = read_string_prop(&conn, BLUEZ_BUS, path, BLUEZ_DEVICE_IFACE, "Alias")
                .or_else(|| read_string_prop(&conn, BLUEZ_BUS, path, BLUEZ_DEVICE_IFACE, "Name"))
                .unwrap_or_else(|| "Bluetooth Device".to_owned());
            let icon = read_string_prop(&conn, BLUEZ_BUS, path, BLUEZ_DEVICE_IFACE, "Icon").unwrap_or_default();
            let battery = if connected {
                read_u8_prop(&conn, BLUEZ_BUS, path, BLUEZ_BATTERY_IFACE, "Percentage").map(i64::from)
            } else {
                None
            };
            on_card(cards::bluetooth_card(&name, connected, battery, is_audio_bluetooth_icon(&icon)));
        },
    )
}

fn read_prop(conn: &gio::DBusConnection, bus: &str, path: &str, iface: &str, prop: &str) -> Option<glib::Variant> {
    let reply = conn
        .call_sync(
            Some(bus),
            path,
            DBUS_PROPS_IFACE,
            "Get",
            Some(&(iface, prop).to_variant()),
            Some(glib::VariantTy::new("(v)").ok()?),
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.child_value(0).as_variant()
}

fn read_bool_prop(conn: &gio::DBusConnection, bus: &str, path: &str, iface: &str, prop: &str) -> Option<bool> {
    read_prop(conn, bus, path, iface, prop)?.get::<bool>()
}

fn read_string_prop(conn: &gio::DBusConnection, bus: &str, path: &str, iface: &str, prop: &str) -> Option<String> {
    read_prop(conn, bus, path, iface, prop)?.get::<String>()
}

fn read_f64_prop(conn: &gio::DBusConnection, bus: &str, path: &str, iface: &str, prop: &str) -> Option<f64> {
    read_prop(conn, bus, path, iface, prop)?.get::<f64>()
}

fn read_u8_prop(conn: &gio::DBusConnection, bus: &str, path: &str, iface: &str, prop: &str) -> Option<u8> {
    read_prop(conn, bus, path, iface, prop)?.get::<u8>()
}

#[expect(clippy::cast_possible_truncation, reason = "UPower battery percentage is clamped to 0..=100")]
fn round_percent(pct: f64) -> i64 {
    pct.clamp(0.0, 100.0).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_lock_led_reader_handles_missing_off_and_on_states() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(read_caps_lock_led(dir.path()), None);

        let led = dir.path().join("input3::capslock");
        fs::create_dir_all(&led).expect("mkdir");
        fs::write(led.join("brightness"), "0\n").expect("write off");
        assert_eq!(read_caps_lock_led(dir.path()), Some(false));

        fs::write(led.join("brightness"), "1\n").expect("write on");
        assert_eq!(read_caps_lock_led(dir.path()), Some(true));
    }

    #[test]
    fn caps_lock_hotplug_rediscovery_does_not_panic_on_refcell_borrow() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old_led = dir.path().join("input3::capslock");
        fs::create_dir_all(&old_led).expect("mkdir old");
        fs::write(old_led.join("brightness"), "0\n").expect("write old");

        let cached = RefCell::new(discover_caps_lock_leds(dir.path()));
        assert_eq!(poll_caps_lock_paths(&cached, dir.path()), Some(false));

        // Simulate suspend/resume or USB keyboard re-enumeration where the old inputN sysfs node disappears
        // and a new inputM node takes its place. Previously panicked with RefCell already borrowed.
        fs::remove_dir_all(&old_led).expect("remove old");
        let new_led = dir.path().join("input9::capslock");
        fs::create_dir_all(&new_led).expect("mkdir new");
        fs::write(new_led.join("brightness"), "1\n").expect("write new");

        assert_eq!(poll_caps_lock_paths(&cached, dir.path()), Some(true));
        assert_eq!(cached.borrow().as_slice(), &[new_led.join("brightness")]);
    }

    #[test]
    fn audio_bluetooth_icon_classifier_recognizes_headphones_and_rejects_mice() {
        assert!(is_audio_bluetooth_icon("audio-headphones"));
        assert!(is_audio_bluetooth_icon("audio-headset"));
        assert!(is_audio_bluetooth_icon("audio-speakers"));
        assert!(!is_audio_bluetooth_icon("input-mouse"));
        assert!(!is_audio_bluetooth_icon(""));
    }
}
