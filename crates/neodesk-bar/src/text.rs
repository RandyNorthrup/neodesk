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
const MINUTES_PER_HOUR: f64 = 60.0;

/// The clock: "Fri Nov 20  09:14 AM" (two spaces before the time, as in the Waybar format), in the process's locale
/// as C's `strftime` writes it.
#[must_use]
pub fn clock(now: &glib::DateTime) -> String {
    now.format(CLOCK_FORMAT).map(|text| text.to_string()).unwrap_or_default()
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

/// The default output's volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeState {
    /// Percent, on the cubic scale.
    pub percent: i64,
    /// Whether it is muted.
    pub muted: bool,
}

/// The volume item: Vol <n>% or Muted (None: no output device, shown muted).
#[must_use]
pub fn volume(state: Option<&VolumeState>) -> String {
    match state {
        Some(state) if !state.muted => format!("Vol {}%", state.percent),
        _ => "Muted".to_owned(),
    }
}

/// The battery's state as Waybar names it: the kernel's (`/sys/class/power_supply/BAT*/status`), or Plugged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// Discharging.
    Discharging,
    /// Charging.
    Charging,
    /// Full.
    Full,
    /// Not charging.
    NotCharging,
    /// Waybar's own: on the charger while the battery says discharging or not charging.
    Plugged,
    /// Unknown.
    Unknown,
}

impl Power {
    /// Every state, in the Python enum's order.
    pub const ALL: [Power; 6] =
        [Power::Discharging, Power::Charging, Power::Full, Power::NotCharging, Power::Plugged, Power::Unknown];

    /// The state's name, as the kernel (or Waybar) writes it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Power::Discharging => "Discharging",
            Power::Charging => "Charging",
            Power::Full => "Full",
            Power::NotCharging => "Not charging",
            Power::Plugged => "Plugged",
            Power::Unknown => "Unknown",
        }
    }

    /// The state named `name`, if it is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Power> {
        Power::ALL.into_iter().find(|power| power.name() == name)
    }
}

/// Charge, state and Waybar's estimate.
///
/// `hours` is Waybar's `time_remaining`, a C float: hours until empty when positive, until full when negative, 0
/// when there is no estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatteryState {
    /// Percent.
    pub capacity: i64,
    /// State.
    pub power: Power,
    /// Waybar's estimate.
    pub hours: f64,
}

/// The battery item: On battery <n>%, Charging <n>% or Plugged in <n>% ("" when there is no battery).
///
/// Full is labelled as plugged in: it is reported while on the charger. Unknown counts as on battery, Waybar's
/// default format.
#[must_use]
pub fn battery(state: Option<&BatteryState>) -> String {
    let Some(state) = state else { return String::new() };
    match state.power {
        Power::Charging => format!("Charging {}%", state.capacity),
        Power::Full | Power::NotCharging | Power::Plugged => format!("Plugged in {}%", state.capacity),
        Power::Discharging | Power::Unknown => format!("On battery {}%", state.capacity),
    }
}

/// `value` rounded to a C float, as Waybar's battery arithmetic keeps it.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // the point: a C float
pub fn f32_of(value: f64) -> f64 {
    f64::from(value as f32)
}

/// Waybar's `formatTimeRemaining`: "<H> h <M> min", truncated, in float arithmetic; "" under a minute.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // truncation is Waybar's
pub fn time_remaining(hours: f64) -> String {
    let hours = hours.abs();
    let whole = hours.trunc();
    let minutes = f32_of(MINUTES_PER_HOUR * f32_of(hours - whole)).trunc() as i64;
    let whole = whole as i64;
    if whole == 0 && minutes == 0 {
        return String::new();
    }
    format!("{whole} h {minutes} min")
}

/// The battery item's tooltip: "Empty in ..." / "Full in ..." with an estimate, else the state ("": none).
///
/// Under a minute the estimate is empty and the tooltip is "Empty in " with its space, as Waybar showed it.
#[must_use]
pub fn battery_tooltip(state: Option<&BatteryState>) -> String {
    let Some(state) = state else { return String::new() };
    if state.hours > 0.0 {
        format!("Empty in {}", time_remaining(state.hours))
    } else if state.hours < 0.0 {
        format!("Full in {}", time_remaining(state.hours))
    } else {
        state.power.name().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_items_say_what_waybar_said() {
        let device = BluetoothState { powered: true, device: "Buds".into(), battery: Some(80) };
        assert_eq!(bluetooth(Some(&device)), "BT Buds 80%");
        assert_eq!(bluetooth(None), "BT Off");
        assert_eq!(volume(Some(&VolumeState { percent: 40, muted: false })), "Vol 40%");
        assert_eq!(volume(None), "Muted");
        let full = BatteryState { capacity: 100, power: Power::Full, hours: 0.0 };
        assert_eq!(battery(Some(&full)), "Plugged in 100%");
        assert_eq!(battery_tooltip(Some(&full)), "Full");
        assert_eq!(volume_tooltip("a\nb\u{2028}c"), "a b c");
    }

    #[test]
    fn under_a_minute_the_estimate_is_empty() {
        assert_eq!(time_remaining(0.01), "");
        assert_eq!(
            battery_tooltip(Some(&BatteryState { capacity: 5, power: Power::Discharging, hours: 0.01 })),
            "Empty in "
        );
        assert_eq!(time_remaining(-1.5), "1 h 30 min");
    }

    #[test]
    fn the_clock_has_two_spaces_before_the_time() {
        let moment = glib::DateTime::from_utc(2026, 11, 20, 9, 14, 0.0).unwrap();
        assert_eq!(clock(&moment), "Fri Nov 20  09:14 AM");
    }
}
