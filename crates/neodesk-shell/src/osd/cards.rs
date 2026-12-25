// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What each card shows: pure functions of the values after a change (`neodesk.osd.cards`).
//!
//! brightness: Brightness, n %; kbd: Keyboard backlight, n % or Off (dimmed when off); volume: Volume, n % or Muted
//! (dimmed when muted), the output's name under it; media: the track (or the player), its state, artist · player,
//! no bar.

use neodesk_services::players::{MediaState, PLAYING, STOPPED};

const PERCENT: f64 = 100.0;
const LOW_VOLUME: i64 = 34;
const MEDIUM_VOLUME: i64 = 67;
const PAUSED: &str = "Paused";
/// The media key that skips forward.
pub const NEXT: &str = "next";
/// The media key that skips back.
pub const PREVIOUS: &str = "previous";
/// The media key that plays or pauses.
pub const PLAY_PAUSE: &str = "play-pause";
/// The media key that stops playback.
pub const STOP: &str = "stop";
const NO_MEDIA_ICON: &str = "audio-x-generic-symbolic";
/// The detail of a volume card without an output.
pub const NO_OUTPUT: &str = "No output";
const DETAIL_SEPARATOR: &str = " · ";

/// One card: `fraction` fills the bar (None: no bar); `dimmed` greys the icon and the bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// brightness, kbd, volume or media.
    pub kind: String,
    /// Its icon's name.
    pub icon: String,
    /// The heading.
    pub title: String,
    /// The value at its right.
    pub value: String,
    /// The line under it.
    pub detail: String,
    /// How full the bar is (None: no bar).
    pub fraction: Option<f64>,
    /// Whether the icon and the bar are greyed.
    pub dimmed: bool,
}

#[allow(clippy::cast_precision_loss)] // percentages
fn fraction(percent: i64) -> f64 {
    percent as f64 / PERCENT
}

fn card(kind: &str, icon: &str, title: &str, value: &str, detail: &str, fraction: Option<f64>, dimmed: bool) -> Card {
    Card {
        kind: kind.to_owned(),
        icon: icon.to_owned(),
        title: title.to_owned(),
        value: value.to_owned(),
        detail: detail.to_owned(),
        fraction,
        dimmed,
    }
}

/// The speaker icon for a volume.
#[must_use]
pub fn volume_icon(percent: i64, muted: bool) -> String {
    if muted || percent == 0 {
        return "audio-volume-muted-symbolic".to_owned();
    }
    let size = if percent < LOW_VOLUME {
        "low"
    } else if percent < MEDIUM_VOLUME {
        "medium"
    } else {
        "high"
    };
    format!("audio-volume-{size}-symbolic")
}

/// The screen's brightness.
#[must_use]
pub fn brightness_card(percent: i64) -> Card {
    card(
        "brightness",
        "display-brightness-symbolic",
        "Brightness",
        &format!("{percent}%"),
        "",
        Some(fraction(percent)),
        false,
    )
}

/// The keyboard backlight (Off at 0).
#[must_use]
pub fn keyboard_card(percent: i64) -> Card {
    let value = if percent == 0 { "Off".to_owned() } else { format!("{percent}%") };
    card("kbd", "keyboard-brightness-symbolic", "Keyboard backlight", &value, "", Some(fraction(percent)), percent == 0)
}

/// The default output's volume, with its name.
#[must_use]
pub fn volume_card(percent: i64, muted: bool, device: &str) -> Card {
    let value = if muted { "Muted".to_owned() } else { format!("{percent}%") };
    card("volume", &volume_icon(percent, muted), "Volume", &value, device, Some(fraction(percent)), muted)
}

/// The volume card without an output (what desktop-osd showed when wpctl had no answer).
#[must_use]
pub fn no_output_card() -> Card {
    volume_card(0, false, NO_OUTPUT)
}

/// A player's card; `key` is the media key just pressed (next and previous show its arrow).
#[must_use]
pub fn media_card(state: Option<&MediaState>, key: Option<&str>) -> Card {
    let Some(state) = state else {
        return card("media", NO_MEDIA_ICON, "No media player", "", "Nothing to control", None, true);
    };
    let icon = match key {
        Some(NEXT) => "media-skip-forward-symbolic",
        Some(PREVIOUS) => "media-skip-backward-symbolic",
        Some(STOP) => "media-playback-stop-symbolic",
        _ => match state.status.as_str() {
            PLAYING => "media-playback-start-symbolic",
            PAUSED => "media-playback-pause-symbolic",
            STOPPED => "media-playback-stop-symbolic",
            _ => NO_MEDIA_ICON,
        },
    };
    let detail: Vec<&str> =
        [state.artist.as_str(), state.player.as_str()].into_iter().filter(|p| !p.is_empty()).collect();
    let title = if state.title.is_empty() { &state.player } else { &state.title };
    card("media", icon, title, &state.status, &detail.join(DETAIL_SEPARATOR), None, state.status != PLAYING)
}

/// What to show right after `key`: a player that has not reported play/pause yet is shown where it is going.
///
/// When it reports, the card shows what it actually did.
#[must_use]
pub fn expected(state: &MediaState, key: Option<&str>, before: Option<&str>) -> MediaState {
    if key == Some(PLAY_PAUSE)
        && let Some(before) = before
        && state.status == before
    {
        let status = if before == PLAYING { PAUSED } else { PLAYING };
        return MediaState { status: status.to_owned(), ..state.clone() };
    }
    state.clone()
}

const LOW_BATTERY: i64 = 20;

/// Microphone mute/unmute card.
#[must_use]
pub fn mic_mute_card(muted: bool, device: &str) -> Card {
    let icon = if muted { "microphone-sensitivity-muted-symbolic" } else { "audio-input-microphone-symbolic" };
    let value = if muted { "Muted" } else { "Live" };
    card("mic", icon, "Microphone", value, device, None, muted)
}

/// Caps Lock state card.
#[must_use]
pub fn caps_lock_card(on: bool) -> Card {
    let value = if on { "On" } else { "Off" };
    card("caps-lock", "input-keyboard-symbolic", "Caps Lock", value, "", None, !on)
}

/// AC power plugged / unplugged card with optional battery percentage bar.
#[must_use]
pub fn power_card(plugged: bool, percent: Option<i64>) -> Card {
    let clamped = percent.map(|p| p.clamp(0, 100));
    let icon = if plugged {
        "ac-adapter-symbolic"
    } else if clamped.is_some_and(|p| p < LOW_BATTERY) {
        "battery-low-symbolic"
    } else {
        "battery-good-symbolic"
    };
    let value = if plugged { "Charging" } else { "On battery" };
    let detail = clamped.map_or_else(String::new, |p| format!("{p}% battery"));
    let dimmed = !plugged && clamped.is_some_and(|p| p < LOW_BATTERY);
    card("power", icon, "Power", value, &detail, clamped.map(fraction), dimmed)
}

/// Bluetooth device connected / disconnected card (shows battery bar when connected and reported).
#[must_use]
pub fn bluetooth_card(name: &str, connected: bool, battery: Option<i64>, is_audio: bool) -> Card {
    let icon = if is_audio {
        "audio-headphones-symbolic"
    } else if connected {
        "bluetooth-active-symbolic"
    } else {
        "bluetooth-disabled-symbolic"
    };
    let value = if connected { "Connected" } else { "Disconnected" };
    let clamped = if connected { battery.map(|p| p.clamp(0, 100)) } else { None };
    let detail = clamped.map_or_else(String::new, |p| format!("Battery {p}%"));
    let title = if name.trim().is_empty() {
        "Bluetooth Device".to_owned()
    } else {
        neodesk_core::text::format_device_name(name)
    };
    card("bluetooth", icon, &title, value, &detail, clamped.map(fraction), !connected)
}

/// Game Mode toggled on / off card (`Super+G` / `neodesk game-mode`).
#[must_use]
pub fn game_mode_card(enabled: bool) -> Card {
    let value = if enabled { "On" } else { "Off" };
    let detail = if enabled { "VRR · Direct Scanout · Low Latency" } else { "Desktop effects restored" };
    card("game-mode", "input-gaming-symbolic", "Game Mode", value, detail, None, !enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_event_cards_cover_mic_caps_power_and_bluetooth() {
        let muted = mic_mute_card(true, "Built-in Mic");
        assert_eq!(muted.kind, "mic");
        assert_eq!(muted.icon, "microphone-sensitivity-muted-symbolic");
        assert_eq!(muted.value, "Muted");
        assert!(muted.dimmed);
        let live = mic_mute_card(false, "Built-in Mic");
        assert_eq!(live.value, "Live");
        assert!(!live.dimmed);

        let caps_on = caps_lock_card(true);
        assert_eq!(caps_on.value, "On");
        assert!(!caps_on.dimmed);
        let caps_off = caps_lock_card(false);
        assert_eq!(caps_off.value, "Off");
        assert!(caps_off.dimmed);

        let ac = power_card(true, Some(84));
        assert_eq!(ac.icon, "ac-adapter-symbolic");
        assert_eq!(ac.value, "Charging");
        assert_eq!(ac.detail, "84% battery");
        assert_eq!(ac.fraction, Some(0.84));
        assert!(!ac.dimmed);

        let low = power_card(false, Some(12));
        assert_eq!(low.icon, "battery-low-symbolic");
        assert_eq!(low.value, "On battery");
        assert!(low.dimmed);

        let bt = bluetooth_card("AirPods Pro", true, Some(90), true);
        assert_eq!(bt.icon, "audio-headphones-symbolic");
        assert_eq!(bt.title, "AirPods Pro");
        assert_eq!(bt.detail, "Battery 90%");
        assert_eq!(bt.fraction, Some(0.9));
        assert!(!bt.dimmed);

        let bt_off = bluetooth_card("AirPods Pro", false, Some(90), true);
        assert_eq!(bt_off.value, "Disconnected");
        assert_eq!(bt_off.detail, "");
        assert_eq!(bt_off.fraction, None);
        assert!(bt_off.dimmed);

        let gm_on = game_mode_card(true);
        assert_eq!(gm_on.kind, "game-mode");
        assert_eq!(gm_on.icon, "input-gaming-symbolic");
        assert_eq!(gm_on.title, "Game Mode");
        assert_eq!(gm_on.value, "On");
        assert!(gm_on.detail.contains("VRR"));
        assert!(!gm_on.dimmed);

        let gm_off = game_mode_card(false);
        assert_eq!(gm_off.value, "Off");
        assert!(gm_off.dimmed);
    }
}
