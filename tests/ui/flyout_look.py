"""Shows NeoDesk's flyouts in the states of ``flyout_states`` and saves a picture of each to $NEODESK_TEST_SHOTS.

The process is set up as the bar's (``neodesk bar``): the bar's and the tray menus' CSS are installed beside the
flyouts', in Rose Gold. Each menu is a ``frame.Menu`` with its flyout module's own ``COLUMNS``; the clock is the
``ClockFlyout`` with the state's moment and a timedated stand-in that gives the state's answer and zones.
"""

import datetime as dt
import os
import sys
import time
from collections.abc import Callable
from pathlib import Path
from typing import override

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk.bar import timedate, traymenu, window  # noqa: E402
from neodesk.bar.flyouts import battery, bluetooth, clock, frame, network, sound  # noqa: E402
from tests.ui import flyout_states  # noqa: E402
from tests.ui.flyout_states import ClockState, MenuState  # noqa: E402

MODULES = {"sound": sound, "network": network, "bluetooth": bluetooth, "battery": battery}


class FixedTimeDate(timedate.TimeDate):
    """timedated as the state has it: already answered, nothing followed, the state's zones listed."""

    def __init__(self, state: ClockState) -> None:
        """The answer for ``state``."""
        super().__init__(None)
        self.state = timedate.TimeState(state.zone, state.ntp, state.synced, state.can_ntp)

    @override
    def zones(self, then: Callable[[list[str]], None]) -> None:
        """The state's zones."""
        then(list(flyout_states.ZONES))


def open_menu(state: MenuState, anchor: frame.Anchor) -> Callable[[], None]:
    module = MODULES[state.flyout]
    sections = [
        frame.Section(
            part.title,
            dict(part.headers) if part.headers is not None else None,
            [
                frame.Item(dict(row.cells), (lambda: None) if row.chooses else None, row.active, dict(row.meters))
                for row in part.rows
            ],
        )
        for part in state.parts
    ]
    spec = frame.MenuSpec(
        state.title,
        state.placeholder,
        module.COLUMNS,
        sections,
        controls=[frame.Control(label, value, lambda _value: None) for label, value in state.controls],
        controls_title=state.controls_title,
        info=list(state.info),
        info_title=state.info_title,
        searchable=state.searchable,
    )
    menu = frame.Menu(module.NAME, anchor, spec)
    menu.open()
    return menu.close


def open_clock(state: ClockState, anchor: frame.Anchor) -> Callable[[], None]:
    os.environ["TZ"] = state.zone
    time.tzset()
    moment: dt.datetime = state.now
    flyout = clock.ClockFlyout(FixedTimeDate(state), anchor, now=lambda: moment)
    flyout.open()
    return flyout.close


def main() -> int:
    flyout_states.scale_2x()
    Gtk.init()
    flyout_states.steady_caret()
    display = Gdk.Display.get_default()
    assert display is not None
    window.install_css(display)  # as the bar's process has them (bars.Bars)
    traymenu.install_css(display)
    monitor = display.get_monitors().get_item(0)
    assert isinstance(monitor, Gdk.Monitor)
    out = Path(os.environ["NEODESK_TEST_SHOTS"])
    loop = GLib.MainLoop()
    pending = list(flyout_states.STATES)

    def next_state() -> bool:
        if not pending:
            loop.quit()
            return False
        state = pending.pop(0)
        anchor = frame.Anchor(monitor, *state.item, flyout_states.BAR_WIDTH)
        close = open_menu(state, anchor) if isinstance(state, MenuState) else open_clock(state, anchor)

        def done() -> None:
            close()
            GLib.idle_add(next_state)

        flyout_states.photograph(state, out, done)
        return False

    GLib.idle_add(next_state)
    loop.run()
    return 0


if __name__ == "__main__":
    os.environ.setdefault("NEODESK_TEST", "1")
    sys.exit(main())
