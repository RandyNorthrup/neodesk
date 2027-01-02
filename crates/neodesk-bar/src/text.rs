// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What each bar item says: Waybar's formats from the owner's config, as pure functions (`neodesk.bar.text`).
//!
//! `~/.config/waybar/config.jsonc` had:
//!
//! ```text
//! clock       "{:%a %b %d  %I:%M %p}"
//! bluetooth   "BT On" / "BT Off" (off or disabled) / "BT {device_alias}" / "BT {device_alias} {battery}%"
//! network     "Wi-Fi {essid}" / "Ethernet" / "Offline"
//! pulseaudio  "Vol {volume}%" / "Muted"
//! battery     "On battery {capacity}%" / "Charging {capacity}%" / "Plugged in {capacity}%"
//! ```
//!
//! Tooltips: the clock had `"tooltip": false`; the others showed Waybar 0.16.0's defaults: none for Bluetooth, the
//! item's own text for the network, the output's description for the volume, and the time estimate for the battery.

/// Waybar's clock format.
pub const CLOCK_FORMAT: &str = "%a %b %d  %I:%M %p";

/// The clock: "Fri Nov 20  09:14 AM" (two spaces before the time, as in the Waybar format), in the process's locale
/// as C's `strftime` writes it.
#[must_use]
pub fn clock(now: &glib::DateTime) -> String {
    now.format(CLOCK_FORMAT).map_or_default(|text| text.to_string())
}

/// The adapter and the device Waybar would name (the first connected one).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BluetoothState {
    /// Whether the adapter is on.
    pub powered: bool,
    /// Alias of the connected device Waybar names, "" when none.
    pub device: String,
    /// That device's battery, when it reports one.
    pub battery: Option<i64>,
}

/// The Bluetooth item: BT On, BT Off, BT <device> or BT <device> <battery>% (None: no adapter, off).
#[must_use]
pub fn bluetooth(state: Option<&BluetoothState>) -> String {
    match state {
        Some(state) if state.powered => {
            if state.device.is_empty() {
                "BT On".to_owned()
            } else if let Some(battery) = state.battery {
                format!("BT {} {battery}%", state.device)
            } else {
                format!("BT {}", state.device)
            }
        }
        _ => "BT Off".to_owned(),
    }
}

/// How the computer is online.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// Through Wi-Fi.
    Wifi,
    /// Through a cable.
    Ethernet,
    /// Not at all.
    Offline,
}

/// The primary connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkState {
    /// How.
    pub link: Link,
    /// The Wi-Fi network's name ("" otherwise).
    pub essid: String,
    /// The Wi-Fi signal, 0-100 (0 otherwise): the status icon's fan (docs/native/bar-icons.md).
    pub signal: i64,
    /// Whether a VPN is up: the status icon's lock.
    pub vpn: bool,
}

impl NetworkState {
    /// Offline.
    #[must_use]
    pub fn offline() -> Self {
        Self { link: Link::Offline, essid: String::new(), signal: 0, vpn: false }
    }
}

/// The network item: Wi-Fi <name>, Ethernet or Offline.
#[must_use]
pub fn network(state: &NetworkState) -> String {
    match state.link {
        Link::Wifi => format!("Wi-Fi {}", state.essid),
        Link::Ethernet => "Ethernet".to_owned(),
        Link::Offline => "Offline".to_owned(),
    }
}

/// The network item's tooltip: without a `tooltip-format` Waybar shows the item's own text.
#[must_use]
pub fn network_tooltip(state: &NetworkState) -> String {
    network(state)
}

/// The volume item's tooltip: the default output's description on one line ("" without an output: none).
#[must_use]
pub fn volume_tooltip(output: &str) -> String {
    output.chars().map(|c| if matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect()
}

pub use neodesk_services::audio::VolumeState;

/// The volume item: Vol <n>% or Muted (None: no output device, shown muted).
#[must_use]
pub fn volume(state: Option<&VolumeState>) -> String {
    match state {
        Some(state) if !state.muted => format!("Vol {}%", state.percent),
        _ => "Muted".to_owned(),
    }
}

pub use neodesk_core::battery::{BatteryKind, BatterySnapshot, format_duration, status_text};

/// The battery item's tooltip, using the same unified status text as the Power flyout (`""` when no battery).
#[must_use]
pub fn battery_tooltip(state: Option<&BatterySnapshot>) -> String {
    state.map_or_else(String::new, BatterySnapshot::status_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(
        percentage: f64,
        kind: BatteryKind,
        plugged_in: Option<bool>,
        seconds_left: Option<f64>,
    ) -> BatterySnapshot {
        BatterySnapshot {
            percentage,
            kind,
            plugged_in,
            seconds_left,
            power_watts: None,
            health_percent: None,
            charge_cycles: None,
        }
    }

    #[test]
    fn the_items_say_what_waybar_said() {
        let device = BluetoothState { powered: true, device: "Buds".into(), battery: Some(80) };
        assert_eq!(bluetooth(Some(&device)), "BT Buds 80%");
        assert_eq!(bluetooth(None), "BT Off");
        assert_eq!(volume(Some(&VolumeState { percent: 40, muted: false })), "Vol 40%");
        assert_eq!(volume(None), "Muted");
        let full = snap(100.0, BatteryKind::Full, Some(true), None);
        assert_eq!(battery_tooltip(Some(&full)), "Plugged in, fully charged");
        assert_eq!(battery_tooltip(None), "");
        assert_eq!(volume_tooltip("a\nb\u{2028}c"), "a b c");
    }

    #[test]
    fn unified_battery_status_texts_agree_across_states_and_subminute_edges() {
        assert_eq!(
            battery_tooltip(Some(&snap(50.0, BatteryKind::Discharging, Some(true), None))),
            "Plugged in, but still using the battery"
        );
        assert_eq!(
            battery_tooltip(Some(&snap(50.0, BatteryKind::Discharging, Some(true), Some(9000.0)))),
            "Plugged in, but still using the battery, 2 h 30 min left"
        );
        assert_eq!(
            battery_tooltip(Some(&snap(80.0, BatteryKind::NotCharging, Some(true), None))),
            "Plugged in, not charging"
        );
        assert_eq!(
            battery_tooltip(Some(&snap(80.0, BatteryKind::Unknown, Some(true), None))),
            "Plugged in, not charging"
        );
        assert_eq!(
            battery_tooltip(Some(&snap(99.0, BatteryKind::Charging, Some(true), Some(30.0)))),
            "Charging, almost full"
        );
        assert_eq!(
            battery_tooltip(Some(&snap(85.0, BatteryKind::Charging, Some(true), Some(5400.0)))),
            "Charging, full in 1 h 30 min"
        );
        assert_eq!(
            battery_tooltip(Some(&snap(5.0, BatteryKind::Discharging, Some(false), Some(36.0)))),
            "On battery, less than 1 min left"
        );
    }

    #[test]
    fn the_clock_has_two_spaces_before_the_time() {
        let moment = glib::DateTime::from_utc(2026, 11, 20, 9, 14, 0.0).unwrap();
        assert_eq!(clock(&moment), "Fri Nov 20  09:14 AM");
    }
}
