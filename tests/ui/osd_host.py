"""The warm host with only the key OSD, its lights a scratch tree ($NEODESK_TEST_LIGHTS), for the UI tests.

The OSD is the one the real host creates, with the host's own stylesheet and IPC; only the light folders differ (the
computer's are never touched). ``osd-state`` tells a test what the card shows.
"""

import os
import sys
from pathlib import Path

from neodesk.ui import layer_shell

if __name__ == "__main__":  # imported by a scenario, the scenario has done this (and dropped the preload since)
    layer_shell.ensure_preloaded()

from gi.repository import Gio

from neodesk import ipc, paths, warm
from neodesk.osd import actions
from neodesk.osd.card.window import OFF, Osd
from neodesk.osd.players import Players
from neodesk.settings.backends.backlight import KEYBOARD_LIGHT, Backlight
from neodesk.theme import model
from neodesk.ui import style


def test_lights(root: Path) -> actions.Lights:
    """The screen and keyboard lights of the tree under ``root``, set through the (mocked) system bus's logind."""
    system = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    return actions.Lights(
        actions.Light(
            Backlight("backlight", root / "backlight", bus=system), actions.SCREEN_STEP_PERCENT, actions.SCREEN_LOWEST
        ),
        actions.Light(
            Backlight("leds", root / "leds", KEYBOARD_LIGHT, bus=system),
            actions.KEYBOARD_STEP_PERCENT,
            actions.KEYBOARD_LOWEST,
        ),
    )


def state(osd: Osd) -> ipc.JsonValue:
    """What the card shows (and whether it is on screen)."""
    return {
        "visible": osd.window.get_visible(),
        "icon": osd.icon.get_icon_name() or "",
        "title": osd.title.get_text(),
        "value": osd.value.get_text(),
        "detail": osd.detail.get_text() if osd.detail.get_visible() else None,
        "fraction": round(osd.bar.get_fraction(), 4) if osd.bar.get_visible() else None,
        "dimmed": osd.icon.has_css_class(OFF) and osd.bar.has_css_class(OFF),
    }


def install(host: warm.WarmHost, _xdg: paths.XdgDirs) -> None:
    """The OSD on the scratch lights, answering ``osd`` and ``osd-state`` (what ``warm.serve`` installs)."""
    create(host)


def create(host: warm.WarmHost) -> Osd:
    """The OSD on the scratch lights, answering ``osd`` and ``osd-state``."""
    style.Stylesheet(model.builtin("rose-gold"))  # what the warm host's surfaces install first
    osd = Osd(
        test_lights(Path(os.environ["NEODESK_TEST_LIGHTS"])), Players(Gio.bus_get_sync(Gio.BusType.SESSION, None))
    )
    host.handlers["osd"] = osd.request
    host.handlers["osd-state"] = lambda _args: state(osd)
    return osd


if __name__ == "__main__":
    sys.exit(warm.serve(paths.resolve(), install))
