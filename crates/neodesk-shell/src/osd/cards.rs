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
