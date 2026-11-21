"""What each card shows: pure functions of the values after a change (no GTK, no services).

brightness   Brightness, n %
kbd          Keyboard backlight, n % or Off (dimmed when off)
volume       Volume, n % or Muted (dimmed when muted), the output's name under it
media        the track (or the player), its state, artist · player; no bar
"""

from dataclasses import dataclass, replace

PERCENT = 100
LOW_VOLUME, MEDIUM_VOLUME = 34, 67  # below these, the low and medium speaker icons
PLAYING, PAUSED, STOPPED = "Playing", "Paused", "Stopped"
NEXT, PREVIOUS, PLAY_PAUSE = "next", "previous", "play-pause"
MEDIA_ICON = {
    PLAYING: "media-playback-start-symbolic",
    PAUSED: "media-playback-pause-symbolic",
    STOPPED: "media-playback-stop-symbolic",
}
SKIP_ICON = {NEXT: "media-skip-forward-symbolic", PREVIOUS: "media-skip-backward-symbolic"}
NO_MEDIA_ICON = "audio-x-generic-symbolic"
NO_OUTPUT = "No output"
DETAIL_SEPARATOR = " · "


@dataclass(frozen=True)
class Card:
    """One card: ``fraction`` fills the bar (None: no bar); ``dimmed`` greys the icon and the bar."""

    kind: str
    icon: str
    title: str
    value: str
    detail: str
    fraction: float | None
    dimmed: bool


@dataclass(frozen=True)
class MediaState:
    """A player as the card shows it."""

    status: str
    title: str
    artist: str
    player: str


def volume_icon(percent: int, *, muted: bool) -> str:
    """The speaker icon for a volume."""
    if muted or percent == 0:
        return "audio-volume-muted-symbolic"
    size = "low" if percent < LOW_VOLUME else "medium" if percent < MEDIUM_VOLUME else "high"
    return f"audio-volume-{size}-symbolic"


def brightness_card(percent: int) -> Card:
    """The screen's brightness."""
    return Card(
        "brightness", "display-brightness-symbolic", "Brightness", f"{percent}%", "", percent / PERCENT, dimmed=False
    )


def keyboard_card(percent: int) -> Card:
    """The keyboard backlight (Off at 0)."""
    value = f"{percent}%" if percent else "Off"
    return Card("kbd", "keyboard-brightness-symbolic", "Keyboard backlight", value, "", percent / PERCENT, percent == 0)


def volume_card(percent: int, *, muted: bool, device: str) -> Card:
    """The default output's volume, with its name."""
    value = "Muted" if muted else f"{percent}%"
    return Card("volume", volume_icon(percent, muted=muted), "Volume", value, device, percent / PERCENT, muted)


def no_output_card() -> Card:
    """The volume card without an output (what desktop-osd showed when wpctl had no answer)."""
    return volume_card(0, muted=False, device=NO_OUTPUT)


def media_card(state: MediaState | None, key: str | None = None) -> Card:
    """A player's card; ``key`` is the media key just pressed (next and previous show its arrow)."""
    if state is None:
        return Card("media", NO_MEDIA_ICON, "No media player", "", "Nothing to control", None, dimmed=True)
    icon = SKIP_ICON.get(key or "", MEDIA_ICON.get(state.status, NO_MEDIA_ICON))
    detail = DETAIL_SEPARATOR.join(part for part in (state.artist, state.player) if part)
    return Card("media", icon, state.title or state.player, state.status, detail, None, state.status != PLAYING)


def expected(state: MediaState, key: str | None, before: str | None) -> MediaState:
    """What to show right after ``key``: a player that has not reported play/pause yet is shown where it is going.

    When it reports, the card shows what it actually did.
    """
    if key == PLAY_PAUSE and before is not None and state.status == before:
        return replace(state, status=PAUSED if before == PLAYING else PLAYING)
    return state
