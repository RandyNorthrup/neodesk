"""Displays: monitor layout through the compositor (with automatic revert), brightness, and night light.

Monitor changes are applied at once and saved through the Hyprland settings store; the page asks to keep them
and reverts after REVERT_S seconds otherwise. Brightness goes through logind (no root needed); night light
through hyprsunset, whose schedule NeoDesk writes to ``~/.config/hypr/hyprsunset.conf``.
"""

import re
import shutil
import subprocess
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.compositor.base import CompositorError, Monitor  # noqa: E402
from neodesk.compositor.hyprland_settings import LuaValue  # noqa: E402
from neodesk.settings.controls import SettingError  # noqa: E402

REVERT_S = 15
BACKLIGHT = Path("/sys/class/backlight")
LOGIND = "org.freedesktop.login1"
SESSION_PATH = "/org/freedesktop/login1/session/auto"
CALL_TIMEOUT_MS = 5_000
SCALES = (1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0)
TRANSFORMS = {0: "Normal", 1: "90°", 2: "180°", 3: "270°"}
MIN_KELVIN, MAX_KELVIN = 1_500, 6_500
SUNSET_FILE = "hyprsunset.conf"
SUNSET_BACKUP = ".before-neodesk"
TOOL_TIMEOUT_S = 5
_TIME = re.compile(r"([01]?\d|2[0-3]):([0-5]\d)")

type Apply = Callable[[str, Mapping[str, LuaValue]], None]
type Runner = Callable[[Sequence[str]], str]


def run_tool(args: Sequence[str]) -> str:
    """Run systemctl or hyprctl; a failure becomes a SettingError."""
    tool = shutil.which(args[0])
    if tool is None:
        msg = f"{args[0]} is not installed"
        raise SettingError(msg)
    try:
        proc = subprocess.run(  # noqa: S603 - a fixed tool with separate arguments
            [tool, *args[1:]], capture_output=True, text=True, timeout=TOOL_TIMEOUT_S, check=False
        )
    except subprocess.TimeoutExpired as err:
        msg = f"{args[0]} did not answer"
        raise SettingError(msg) from err
    if proc.returncode != 0:
        msg = f"{args[0]} failed: {proc.stderr.strip() or proc.stdout.strip()}"
        raise SettingError(msg)
    return proc.stdout


def mode_text(width: int, height: int, refresh_hz: float) -> str:
    """Hyprland's mode string."""
    return f"{width}x{height}@{refresh_hz:.2f}"


def fields_of(monitor: Monitor) -> dict[str, LuaValue]:
    """A monitor's current settings as hl.monitor fields (what a revert goes back to)."""
    if not monitor.enabled:
        return {"disabled": True}
    fields: dict[str, LuaValue] = {
        "mode": mode_text(monitor.mode.width, monitor.mode.height, monitor.mode.refresh_hz),
        "position": f"{monitor.x}x{monitor.y}",
        "scale": monitor.scale,
        "transform": monitor.transform,
        "vrr": 1 if monitor.vrr else 0,
    }
    if monitor.mirror_of:
        fields["mirror"] = monitor.mirror_of
    return fields


@dataclass(frozen=True)
class Change:
    """A monitor change that is applied and waits to be kept or reverted."""

    output: str
    previous: dict[str, LuaValue]


class Display:
    """Monitors, brightness and night light for Settings."""

    def __init__(
        self,
        monitors: Callable[[], list[Monitor]],
        apply: Apply,
        bus: Gio.DBusConnection | None = None,
        backlight: Path = BACKLIGHT,
    ) -> None:
        """``monitors`` and ``apply`` come from the compositor and the Hyprland settings store."""
        self._monitors, self._apply = monitors, apply
        self.bus, self.backlight = bus, backlight

    def monitors(self) -> list[Monitor]:
        """Every output (enabled first, then by position)."""
        try:
            found = self._monitors()
        except CompositorError as err:
            raise SettingError(str(err)) from err
        return sorted(found, key=lambda m: (not m.enabled, m.x, m.y, m.name))

    def monitor(self, name: str) -> Monitor:
        """One output by name."""
        found = next((m for m in self.monitors() if m.name == name), None)
        if found is None:
            msg = f"{name} is not connected"
            raise SettingError(msg)
        return found

    def change(self, name: str, **changes: LuaValue) -> Change:
        """Apply ``changes`` (hl.monitor fields) to one output; returns what to revert to."""
        monitor = self.monitor(name)
        previous = fields_of(monitor)
        if changes.get("disabled") is True and sum(m.enabled for m in self.monitors()) <= 1:
            msg = "the last screen cannot be turned off"
            raise SettingError(msg)
        if "mode" in changes and changes["mode"] not in {
            mode_text(m.width, m.height, m.refresh_hz) for m in monitor.available_modes
        }:
            msg = f"{name} does not offer {changes['mode']}"
            raise SettingError(msg)
        if "scale" in changes and changes["scale"] not in SCALES:
            msg = f"scale is one of {', '.join(f'{s:g}' for s in SCALES)}"
            raise SettingError(msg)
        if "transform" in changes and changes["transform"] not in TRANSFORMS:
            msg = "rotation is 0, 90, 180 or 270 degrees"
            raise SettingError(msg)
        if "mirror" in changes and changes["mirror"] not in {"", *(m.name for m in self.monitors() if m.name != name)}:
            msg = f"{name} cannot mirror {changes['mirror']}"
            raise SettingError(msg)
        fields: dict[str, LuaValue] = {
            **({} if monitor.enabled else {"mode": "preferred", "position": "auto", "scale": 1.0}),
            **previous,
        }
        fields.pop("disabled", None)
        fields.update(changes)
        if fields.get("mirror") == "":
            fields.pop("mirror")
        self._call_apply(name, fields)
        return Change(name, previous)

    def revert(self, change: Change) -> None:
        """Put an output back as it was before ``change``."""
        self._call_apply(change.output, change.previous)

    def _call_apply(self, name: str, fields: Mapping[str, LuaValue]) -> None:
        try:
            self._apply(name, fields)
        except CompositorError as err:
            raise SettingError(str(err)) from err

    # Brightness -----------------------------------------------------------------------------------------------

    def _panel(self) -> Path | None:
        panels = sorted(self.backlight.glob("*/max_brightness")) if self.backlight.is_dir() else []
        return panels[0].parent if panels else None

    def brightness(self) -> int | None:
        """Screen brightness in percent (None: no adjustable backlight)."""
        panel = self._panel()
        if panel is None:
            return None
        try:
            top = int((panel / "max_brightness").read_text(encoding="utf-8"))
            now = int((panel / "brightness").read_text(encoding="utf-8"))
        except OSError, ValueError:
            return None
        return round(now * 100 / top) if top else None

    def set_brightness(self, percent: float) -> None:
        """Set the screen brightness through logind (allowed for the user at the seat)."""
        panel = self._panel()
        if panel is None:
            msg = "this screen's brightness cannot be changed"
            raise SettingError(msg)
        if not 1 <= percent <= 100:  # noqa: PLR2004 - percent; 0 would turn the panel off
            msg = "brightness is 1 to 100 %"
            raise SettingError(msg)
        top = int((panel / "max_brightness").read_text(encoding="utf-8"))
        value = max(1, round(top * percent / 100))
        bus = self.bus or Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        try:
            bus.call_sync(
                LOGIND,
                SESSION_PATH,
                "org.freedesktop.login1.Session",
                "SetBrightness",
                GLib.Variant("(ssu)", ("backlight", panel.name, value)),
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            msg = f"brightness was not changed: {err.message}"
            raise SettingError(msg) from err


@dataclass(frozen=True)
class NightLight:
    """Night light settings."""

    enabled: bool
    temperature: int  # kelvin at night
    start: str  # "HH:MM"
    end: str


class Sunset:
    """Night light through hyprsunset: a schedule file and the hyprsunset user service."""

    def __init__(self, config_home: Path, run: Runner = run_tool) -> None:
        """The schedule goes to ``config_home/hypr/hyprsunset.conf`` (an existing one is backed up once)."""
        self.path = config_home / "hypr" / SUNSET_FILE
        self.run = run

    def read(self) -> NightLight:
        """The current settings (defaults when NeoDesk has not written them)."""
        try:
            text = self.path.read_text(encoding="utf-8")
        except OSError:
            text = ""
        times = re.findall(r"time\s*=\s*(\S+)", text)
        kelvin = re.search(r"temperature\s*=\s*(\d+)", text)
        enabled = "# neodesk: on" in text
        return NightLight(
            enabled,
            int(kelvin.group(1)) if kelvin else 4_000,
            times[1] if len(times) > 1 else "20:00",
            times[0] if times else "07:00",
        )

    def write(self, light: NightLight) -> None:
        """Save and apply ``light``."""
        if not MIN_KELVIN <= light.temperature <= MAX_KELVIN:
            msg = f"colour temperature is {MIN_KELVIN} to {MAX_KELVIN} K"
            raise SettingError(msg)
        for value in (light.start, light.end):
            if not _TIME.fullmatch(value):
                msg = f"{value!r} is not a time like 21:30"
                raise SettingError(msg)
        backup = self.path.with_name(self.path.name + SUNSET_BACKUP)
        if (
            self.path.exists()
            and not backup.exists()
            and "# Written by NeoDesk" not in self.path.read_text(encoding="utf-8")
        ):
            backup.write_bytes(self.path.read_bytes())
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(
            "# Written by NeoDesk Settings (Display > Night light). Change it there.\n"
            f"# neodesk: {'on' if light.enabled else 'off'}\n"
            f"profile {{\n    time = {light.end}\n    identity = true\n}}\n"
            f"profile {{\n    time = {light.start}\n    temperature = {light.temperature}\n}}\n",
            encoding="utf-8",
        )
        if light.enabled:
            self.run(["systemctl", "--user", "enable", "hyprsunset.service"])
            self.run(["systemctl", "--user", "restart", "hyprsunset.service"])  # re-reads the schedule
        else:
            self.run(["systemctl", "--user", "disable", "--now", "hyprsunset.service"])
