"""What happens when the computer is idle or goes to sleep: hypridle's configuration, owned by NeoDesk Settings.

NeoDesk writes ``~/.config/hypr/hypridle.conf`` (an existing one is kept as ``hypridle.conf.before-neodesk``)
and restarts hypridle through Hyprland, so it stays a child of the compositor rather than of NeoDesk. Shared by
the Power page (screen off, sleep) and the Lock page (lock after idle, lock on suspend).
"""

import contextlib
import json
import re
from dataclasses import asdict, dataclass
from pathlib import Path

from neodesk.settings.backends.tools import Runner, run_tool
from neodesk.settings.controls import SettingError

CONFIG_NAME = "hypridle.conf"
BACKUP_SUFFIX = ".before-neodesk"
MARKER = "# neodesk-idle: "
MAX_MINUTES = 720
SECONDS_PER_MINUTE = 60
LOCK = "pidof hyprlock || hyprlock"
# The table names the state: Hyprland reads any other argument ("off", "on") as "toggle".
SCREEN_OFF = "hyprctl dispatch 'hl.dsp.dpms({ action = \"disable\" })'"
SCREEN_ON = "hyprctl dispatch 'hl.dsp.dpms({ action = \"enable\" })'"
# Hold suspend until hyprlock is on screen: suspending mid-start left it hung (a black screen on wake).
INHIBIT_SLEEP = 3


@dataclass(frozen=True)
class IdleSettings:
    """Minutes of idleness before each step (0: never), and whether going to sleep locks first."""

    lock_minutes: int = 10
    screen_off_minutes: int = 15
    sleep_minutes: int = 0
    lock_on_suspend: bool = True


def render(settings: IdleSettings) -> str:
    """The hypridle configuration for ``settings``."""
    lines = [
        "# Written by NeoDesk Settings (Power and Lock & login). Change it there.",
        f"{MARKER}{json.dumps(asdict(settings), sort_keys=True)}",
        "general {",
        f"    lock_cmd = {LOCK}",
    ]
    if settings.lock_on_suspend:
        lines += ["    before_sleep_cmd = loginctl lock-session", f"    inhibit_sleep = {INHIBIT_SLEEP}"]
    lines += [f"    after_sleep_cmd = {SCREEN_ON}", "}"]
    for minutes, action, resume in (
        (settings.lock_minutes, "loginctl lock-session", None),
        (settings.screen_off_minutes, SCREEN_OFF, SCREEN_ON),
        (settings.sleep_minutes, "systemctl suspend", None),
    ):
        if minutes:
            lines += ["listener {", f"    timeout = {minutes * SECONDS_PER_MINUTE}", f"    on-timeout = {action}"]
            lines += [f"    on-resume = {resume}"] if resume else []
            lines.append("}")
    return "\n".join(lines) + "\n"


def parse(text: str) -> IdleSettings:
    """What a hypridle configuration NeoDesk did not write does: its listeners' timeouts and the sleep lock."""
    found = {"lock": 0, "screen": 0, "sleep": 0}
    for block in re.findall(r"listener\s*\{(.*?)\}", text, re.DOTALL):
        timeout = re.search(r"timeout\s*=\s*(\d+)", block)
        action = re.search(r"on-timeout\s*=\s*(.+)", block)
        if timeout is None or action is None:
            continue
        minutes = max(1, round(int(timeout.group(1)) / SECONDS_PER_MINUTE))
        command = action.group(1)
        kind = (
            "lock" if "lock" in command else "screen" if "dpms" in command else "sleep" if "suspend" in command else ""
        )
        if kind and not found[kind]:
            found[kind] = minutes
    return IdleSettings(
        found["lock"], found["screen"], found["sleep"], "lock-session" in text and "before_sleep_cmd" in text
    )


def from_marker(text: str) -> IdleSettings | None:
    """The settings a marker line holds; None for anything NeoDesk cannot have written.

    That is an object of known keys (missing ones keep their defaults) with whole minutes from 0 to MAX_MINUTES and
    a true/false lock: a hand-edited "5" or 5.5 would otherwise reach the page and fail when it is written.
    """
    try:
        settings = IdleSettings(**json.loads(text))
    except ValueError, TypeError:
        return None
    minutes = (settings.lock_minutes, settings.screen_off_minutes, settings.sleep_minutes)
    whole = all(type(m) is int and 0 <= m <= MAX_MINUTES for m in minutes)
    return settings if whole and type(settings.lock_on_suspend) is bool else None


class Idle:
    """Reads and writes the idle settings."""

    def __init__(self, config_home: Path, run: Runner = run_tool) -> None:
        """``run`` executes commands (hyprctl, pkill); tests pass a recorder."""
        self.path = config_home / "hypr" / CONFIG_NAME
        self.run = run

    def read(self) -> IdleSettings:
        """The settings NeoDesk wrote; otherwise what the existing hypridle configuration does (nothing: all off)."""
        try:
            text = self.path.read_text(encoding="utf-8")
        except OSError:
            return IdleSettings(lock_minutes=0, screen_off_minutes=0, sleep_minutes=0, lock_on_suspend=False)
        line = next((ln for ln in text.splitlines() if ln.startswith(MARKER)), "")
        if not line:
            return parse(text)
        return from_marker(line.removeprefix(MARKER)) or parse(text)

    def write(self, settings: IdleSettings) -> None:
        """Save ``settings`` and restart hypridle so they apply now."""
        for minutes in (settings.lock_minutes, settings.screen_off_minutes, settings.sleep_minutes):
            if not 0 <= minutes <= MAX_MINUTES:
                msg = f"times are 0 (never) to {MAX_MINUTES} minutes"
                raise SettingError(msg)
        if self.path.exists() and MARKER not in self.path.read_text(encoding="utf-8"):
            backup = self.path.with_name(self.path.name + BACKUP_SUFFIX)
            if not backup.exists():
                backup.write_bytes(self.path.read_bytes())
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(render(settings), encoding="utf-8")
        with contextlib.suppress(SettingError):  # pkill fails when hypridle was not running
            self.run(["pkill", "-x", "hypridle"])
        self.run(["hyprctl", "dispatch", 'hl.dsp.exec_cmd("hypridle")'])
