"""The keys' changes, made through the system's own interfaces (no command-line tools).

    brightness-up/down   the screen, 5 % steps, never fully dark     logind SetBrightness (the session may)
    kbd-up/down          the keyboard backlight, 10 % steps           logind SetBrightness
    volume-up/down       the default output, 5 % steps, up to 100 %   WirePlumber, in this process
    mute                 the default output, toggled                  WirePlumber
    media-play-pause/next/previous                                    MPRIS on the session bus

The steps are desktop-osd's: wpctl's arithmetic for the volume (``wpctl set-volume -l 1 @DEFAULT_AUDIO_SINK@ 5%+``)
and the backlight's own range for the lights. The card shows the level after the change. Without the warm host
(``without_host``) the change is made the same way, only no card is shown.
"""

from dataclasses import dataclass

from gi.repository import Gio, GLib

from neodesk.bar import audio
from neodesk.osd.keys import KEYBOARD_KEYS, LIGHT_KEYS, MEDIA_KEYS, SHOW, VOLUME_KEYS
from neodesk.osd.players import PlayerError, Players
from neodesk.settings.backends.backlight import KEYBOARD_LIGHT, LEDS, SCREENS, Backlight
from neodesk.settings.controls import SettingError

SCREEN_STEP_PERCENT, SCREEN_LOWEST = 5, 2  # the lowest raw level keeps the screen from going fully dark
KEYBOARD_STEP_PERCENT, KEYBOARD_LOWEST = 10, 0
VOLUME_STEP = 0.05  # 5 % on the cubic scale, as wpctl steps
VOLUME_LIMIT = 1.0  # volume up stops at 100 % (wpctl -l 1); a louder output is brought down to it
PIPEWIRE_WAIT_MS = 3_000  # PipeWire answers in milliseconds: this only bounds a connection that never answers


@dataclass(frozen=True)
class Light:
    """A backlight and how a key steps it."""

    backlight: Backlight
    step_percent: int
    lowest: int

    def step(self, steps: int) -> int:
        """Step the light; its level in percent afterwards."""
        return self.backlight.step(steps, self.step_percent, self.lowest)

    def percent(self) -> int:
        """Its level in percent."""
        level = self.backlight.percent()
        if level is None:
            msg = "this light cannot be adjusted"
            raise SettingError(msg)
        return level


@dataclass(frozen=True)
class Lights:
    """The screen and the keyboard backlight."""

    screen: Light
    keyboard: Light


def system_lights(bus: Gio.DBusConnection | None = None) -> Lights:
    """This computer's screen and keyboard backlights (``bus``: the system bus, where logind is)."""
    return Lights(
        Light(Backlight("backlight", SCREENS, bus=bus), SCREEN_STEP_PERCENT, SCREEN_LOWEST),
        Light(Backlight("leds", LEDS, KEYBOARD_LIGHT, bus=bus), KEYBOARD_STEP_PERCENT, KEYBOARD_LOWEST),
    )


def volume_after(level: audio.Level, action: str) -> audio.Level:
    """The default output's level after a volume key, as wpctl works it out."""
    match action:
        case "volume-up":
            return audio.Level(min(VOLUME_LIMIT, level.volume + VOLUME_STEP), level.muted)
        case "volume-down":
            return audio.Level(max(0.0, level.volume - VOLUME_STEP), level.muted)
        case "mute":
            return audio.Level(level.volume, muted=not level.muted)
        case _:
            msg = f"{action!r} is not a volume key"
            raise ValueError(msg)


def change_volume(
    output: audio.Audio, action: str, sent: audio.Sent | None = None
) -> tuple[audio.Device, audio.Level] | None:
    """Apply a volume key to the default output: (the output, its level now). None: there is no output."""
    device = output.default(audio.SINK)
    level = output.level(device.id) if device is not None else None
    if device is None or level is None:
        return None
    wanted = volume_after(level, action)
    asked = output.change(device.id, volume=wanted.volume, muted=wanted.muted, sent=sent)
    return (device, asked) if asked is not None else None


class _VolumeOnce:
    """A volume key in a process of its own: connect, change once PipeWire is ready, wait until it has the change."""

    def __init__(self, action: str) -> None:
        self.action = action
        self.loop = GLib.MainLoop()
        self.asked = False
        self.failure: str | None = "PipeWire did not answer"
        self.output = audio.Audio(self._changed)

    def _changed(self) -> None:
        if self.asked or self.output.state is None:  # no default output with a volume yet
            return
        self.asked = True
        if change_volume(self.output, self.action, self._sent) is None:
            self._sent("the sound output went away")

    def _sent(self, failure: str | None) -> None:
        self.failure = failure
        self.loop.quit()

    def run(self) -> None:
        GLib.timeout_add(PIPEWIRE_WAIT_MS, self._give_up)
        self.loop.run()
        if not self.asked:
            msg = "there is no sound output (PipeWire did not report one)"
            raise OSError(msg)
        if self.failure is not None:
            msg = f"the volume may not have changed: {self.failure}"
            raise OSError(msg)

    def _give_up(self) -> bool:
        self.loop.quit()
        return False


def without_host(action: str, lights: Lights | None = None, players: Players | None = None) -> None:
    """Make a key's change in this process, without a card (the warm host is not running).

    Raises SettingError (a light), PlayerError (no player) or OSError (no sound output) when nothing was changed.
    """
    if action in LIGHT_KEYS or action in KEYBOARD_KEYS:
        found = lights or system_lights()
        light = found.screen if action in LIGHT_KEYS else found.keyboard
        light.step({**LIGHT_KEYS, **KEYBOARD_KEYS}[action])
    elif action in VOLUME_KEYS:
        _VolumeOnce(action).run()
    elif action in MEDIA_KEYS:
        chosen = players or Players(_session_bus())
        name, _before = chosen.control(MEDIA_KEYS[action])
        if name is None:
            msg = "no media player is running"
            raise PlayerError(msg)
    elif action not in SHOW:  # a card without a change: without the host there is nothing to show
        msg = f"unknown action {action!r}"
        raise ValueError(msg)


def _session_bus() -> Gio.DBusConnection:
    try:
        return Gio.bus_get_sync(Gio.BusType.SESSION, None)
    except GLib.Error as err:
        msg = f"there is no session bus to find the media players on: {err.message}"
        raise PlayerError(msg) from err
