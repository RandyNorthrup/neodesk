"""Photograph desktop-menus' flyouts in headless Sway, for tests/golden/flyouts (run by hand).

The originals are imported from ~/.local/lib/desktop-menus (``dropdown.show`` for the menus, ``clock_menu.main``
for the clock) and shown with the fixed data of ``flyout_states``: nothing is read from a device. Each menu's
columns are its own script's ``COLUMNS``. The clock reads the time from a fixed clock put in place of its
``datetime``, and asks a stand-in ``timedatectl`` (first on PATH) that prints the state's answer and its zones and
refuses everything else. Everything runs with a scratch HOME, GSettings in memory, the session's private bus and no
system bus, so neither the owner's settings nor their devices are reached. The one deliberate change to the
originals' look (``AMENDMENTS``) is added to their CSS; every other pixel is the originals' own drawing.

Usage: python tests/ui/flyout_reference.py [output folder] [--prototype FOLDER]
       (default: tests/golden/flyouts and ~/.local/lib/desktop-menus)
"""

import argparse
import datetime as dt
import importlib
import os
import signal
import subprocess
import sys
import tempfile
import time
import types
import zoneinfo
from pathlib import Path
from typing import Any, Self, override

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

from tests.ui import flyout_states  # noqa: E402
from tests.ui.flyout_states import ClockState, MenuState  # noqa: E402

INSIDE = "--inside"
TIMEOUT_S = 300
PROTOTYPE_ENV, TIMEDATE_ENV, SHOTS_ENV = "NEODESK_PROTOTYPE", "NEODESK_TEST_TIMEDATE", "NEODESK_TEST_SHOTS"
MODULES = {"sound": "audio_menu", "network": "wifi_menu", "bluetooth": "bt_menu", "battery": "battery_menu"}
WAYBAR_MODULES = {"sound": "pulseaudio", "network": "network", "bluetooth": "bluetooth", "battery": "battery"}
# The one change made on purpose to the originals' look (commit 1eb2f88, "flyout widgets without GTK's blue"): GTK's
# own theme drew the volume sliders' trough with a blue border and outline, and a focused spin button and its text
# selection in blue; NeoDesk draws them in the rose gold. These are those rules of frame.CSS, and only them: every
# other pixel of a golden is the original's own drawing.
AMENDMENTS = """
window.dropdown scale { outline: none; }
window.dropdown scale trough { border: none; outline: none; box-shadow: none; }
window.dropdown spinbutton:focus-within { border-color: #b76e79; outline: none; box-shadow: none; }
window.dropdown selection { background: rgba(183, 110, 121, 0.55); color: #ffffff; }
window.dropdown *:focus-visible { outline-color: rgba(224, 191, 184, 0.55); }
"""
FAKE_TIMEDATECTL = """#!/bin/sh
case "$1" in
  show) cat "${NEODESK_TEST_TIMEDATE}" ;;
  list-timezones) printf '%s\\n' ZONES ;;
  *) echo "Failed to $1: the reference run changes nothing" >&2; exit 1 ;;
esac
"""


# Outside: the session ------------------------------------------------------------------------------------------


def outside(out: Path, prototype: Path) -> int:
    from tests.ui.harness import headless_sway  # noqa: PLC0415

    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="flyout-ref-") as scratch:
        work = Path(scratch)
        home, tools = work / "home", work / "bin"
        home.mkdir()
        tools.mkdir()
        fake = tools / "timedatectl"
        fake.write_text(FAKE_TIMEDATECTL.replace("ZONES", " ".join(flyout_states.ZONES)), encoding="utf-8")
        fake.chmod(0o755)
        with headless_sway(work) as session:
            env = (
                session.env
                | flyout_states.RENDERER
                | {
                    "HOME": str(home),
                    "XDG_CONFIG_HOME": str(home / ".config"),
                    "XDG_CACHE_HOME": str(home / ".cache"),
                    "XDG_DATA_HOME": str(home / ".local" / "share"),
                    "XDG_STATE_HOME": str(home / ".local" / "state"),
                    "GSETTINGS_BACKEND": "memory",
                    "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={work / 'no-system-bus'}",
                    "PATH": f"{tools}{os.pathsep}{os.environ.get('PATH', '')}",
                    "PYTHONPATH": str(ROOT),
                    PROTOTYPE_ENV: str(prototype),
                    TIMEDATE_ENV: str(work / "timedate"),
                    SHOTS_ENV: str(out),
                }
            )
            env.pop("LD_PRELOAD", None)
            done = subprocess.run(  # noqa: S603 - our interpreter and this script
                [sys.executable, str(Path(__file__).resolve()), INSIDE], env=env, timeout=TIMEOUT_S, check=False
            )
    if done.returncode != 0:
        return done.returncode
    for state in flyout_states.STATES:
        print(f"{state.name}: {out / (state.name + '.png')}")
    return 0


# Inside: desktop-menus' flyouts --------------------------------------------------------------------------------


def fixed_clock(state: ClockState) -> types.SimpleNamespace:
    """clock_menu's ``datetime`` module, stopped at the state's moment."""
    zone = zoneinfo.ZoneInfo(state.zone)

    def now(tz: dt.tzinfo | None = None) -> dt.datetime:
        return state.now if tz is None else state.now.replace(tzinfo=zone).astimezone(tz)

    class Day(dt.date):
        @override
        @classmethod
        def today(cls) -> Self:
            return cls(state.now.year, state.now.month, state.now.day)

    return types.SimpleNamespace(
        datetime=types.SimpleNamespace(now=now, combine=dt.datetime.combine),
        date=Day,
        timedelta=dt.timedelta,
        time=dt.time,
        UTC=dt.UTC,
    )


def show_menu(dropdown: Any, state: MenuState) -> None:  # noqa: ANN401 - desktop-menus is untyped
    script = importlib.import_module(MODULES[state.flyout])
    sections = [
        dropdown.Section(
            part.title,
            dict(part.headers) if part.headers is not None else None,
            [
                dropdown.Item(dict(row.cells), (lambda: None) if row.chooses else None, row.active, dict(row.meters))
                for row in part.rows
            ],
        )
        for part in state.parts
    ]
    controls = [dropdown.Control(label, value, lambda _value: None) for label, value in state.controls]
    dropdown.show(
        state.title,
        state.placeholder,
        script.COLUMNS,
        sections,
        script.NAME,
        module=WAYBAR_MODULES[state.flyout],
        controls=controls or None,
        controls_title=state.controls_title,
        info=list(state.info) or None,
        info_title=state.info_title,
        searchable=state.searchable,
    )


def show_clock(state: ClockState) -> None:
    clock_menu: Any = importlib.import_module("clock_menu")  # from the prototype's folder

    Path(os.environ[TIMEDATE_ENV]).write_text(flyout_states.timedatectl_show(state), encoding="utf-8")
    os.environ["TZ"] = state.zone
    time.tzset()
    clock_menu.datetime = fixed_clock(state)
    clock_menu.local_zone = lambda: state.zone
    clock_menu.main([])


def inside() -> int:
    sys.path.insert(0, os.environ[PROTOTYPE_ENV])
    dropdown: Any = importlib.import_module("dropdown")  # from the prototype's folder

    dropdown.preload_layer_shell()  # re-execs this script with gtk4-layer-shell preloaded, as the originals start
    flyout_states.scale_2x()
    gdk, _glib, gtk, _pango, _layer_shell = dropdown._gtk()  # GTK as the original loads it
    flyout_states.steady_caret()
    amended = gtk.CssProvider()
    amended.load_from_string(AMENDMENTS)
    gtk.StyleContext.add_provider_for_display(
        gdk.Display.get_default(), amended, gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
    )
    out = Path(os.environ[SHOTS_ENV])
    for state in flyout_states.STATES:
        os.environ["DROPDOWN_ANCHOR"] = flyout_states.anchor_env(state)
        # A second click on the bar item sent SIGTERM: the original closes the flyout and returns.
        flyout_states.photograph(state, out, lambda: os.kill(os.getpid(), signal.SIGTERM))
        if isinstance(state, MenuState):
            show_menu(dropdown, state)
        else:
            show_clock(state)
    return 0


def main() -> int:
    if INSIDE in sys.argv:
        return inside()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("out", nargs="?", type=Path, default=flyout_states.GOLDEN)
    parser.add_argument("--prototype", type=Path, default=Path.home() / ".local" / "lib" / "desktop-menus")
    args = parser.parse_args()
    return outside(args.out, args.prototype)


if __name__ == "__main__":
    sys.exit(main())
