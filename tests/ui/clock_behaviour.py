"""Drives the clock flyout against a mocked timedated inside a real compositor; prints one result per line."""

import datetime as dt
import os
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

import dbus  # noqa: E402
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, timedate, window  # noqa: E402
from neodesk.bar.flyouts import clock, frame  # noqa: E402

TIMEDATE = "org.freedesktop.timedate1"
NOW = dt.datetime(2026, 11, 20, 10, 42, 7)  # noqa: DTZ001 - the flyout works in local time, as the original did
POLL_MS, WAIT_MS = 50, 8000
ZONES = ["America/Los_Angeles", "Asia/Kolkata", "Europe/Paris", "UTC"]
REFUSE = "raise dbus.exceptions.DBusException('Invalid time zone', name='org.freedesktop.DBus.Error.InvalidArgs')"
PM_HOUR, SET_HOUR = 15, 3


def say(label: str, ok: object) -> None:
    print(f"{label}: {bool(ok)}", flush=True)


def mocked() -> Any:  # noqa: ANN401 - dbus-python is untyped
    """The mocked timedated's control interface."""
    system = dbus.bus.BusConnection(os.environ["DBUS_SYSTEM_BUS_ADDRESS"])
    return dbus.Interface(system.get_object(TIMEDATE, "/org/freedesktop/timedate1"), "org.freedesktop.DBus.Mock")


def calls(method: str) -> list[list[object]]:
    return [list(call[2]) for call in mocked().GetCalls() if call[1] == method]


def zone_of(flyout: clock.ClockFlyout, row: Gtk.ListBoxRow | None) -> str:
    return flyout.zone_rows[row][0] if row is not None else ""


def day_button(flyout: clock.ClockFlyout, day: dt.date) -> Gtk.Button:
    return next(button for button, shown in flyout.days.items() if shown == day)


class Scenario:
    """The steps, one after another on the main loop."""

    def __init__(self, display: Gdk.Display, loop: GLib.MainLoop) -> None:
        self.display, self.loop = display, loop
        self.source = timedate.TimeDate(Gio.bus_get_sync(Gio.BusType.SYSTEM))
        monitor = display.get_monitors().get_item(0)
        assert isinstance(monitor, Gdk.Monitor)
        self.flyout = clock.ClockFlyout(self.source, frame.Anchor(monitor, 600, 60, 1280), now=lambda: NOW)

    def when(self, ready: Callable[[], object], step: Callable[[], None]) -> None:
        """Run ``step`` once ``ready()`` holds (the mock answers over D-Bus), or after WAIT_MS if it never does."""
        waited = 0

        def poll() -> bool:
            nonlocal waited
            waited += POLL_MS
            if not ready() and waited < WAIT_MS:
                return True
            step()
            return False

        GLib.timeout_add(POLL_MS, poll)

    def start(self) -> bool:
        self.flyout.open()
        self.when(lambda: self.source.state is not None, self.opened)
        return False

    def opened(self) -> None:
        fly = self.flyout
        say("the face shows the time", fly.shown == ("10", "42", "07", "AM") and fly.am.has_css_class("on"))
        say(
            "and the date and zone",
            (fly.date_label.get_label(), fly.zone_label.get_label())
            == ("Friday, November 20, 2026", f"Los Angeles · PST, UTC{clock.MINUS}8"),
        )
        say(
            "automatic time is on and synced",
            fly.auto_switch.get_active()
            and fly.auto_detail.get_label() == "Synced with a time server"
            and not fly.manual.get_visible(),
        )
        today = day_button(fly, NOW.date())
        say(
            "the calendar shows this month with today marked",
            fly.month_label.get_label() == "November 2026"
            and today.has_css_class("today")
            and not fly.today_button.get_visible(),
        )
        fly.on_key(Gdk.KEY_Page_Down, Gdk.ModifierType(0))
        say(
            "page down shows the next month",
            fly.month_label.get_label() == "December 2026" and fly.today_button.get_visible(),
        )
        fly.on_key(Gdk.KEY_Home, Gdk.ModifierType(0))
        say("home goes back to today", fly.month_label.get_label() == "November 2026")
        fly.pick_day(day_button(fly, dt.date(2026, 11, 25)))
        say(
            "a day can be picked",
            day_button(fly, dt.date(2026, 11, 25)).has_css_class("selected")
            and fly.manual_date.get_label() == "Date: Wednesday, November 25, 2026",
        )
        fly.auto_switch.set_active(False)
        self.when(fly.manual.get_visible, self.manual)

    def manual(self) -> None:
        fly = self.flyout
        say(
            "turning automatic time off is done and shown",
            calls("SetNTP")
            and not fly.auto_switch.get_active()
            and fly.auto_detail.get_label() == "Off: the time is set by hand below",
        )
        say(
            "the manual time starts at now",
            (fly.hour_spin.get_value(), fly.minute_spin.get_value()) == (10, 42) and fly.am_toggle.get_active(),
        )
        fly.hour_spin.set_value(SET_HOUR)
        fly.pm_toggle.set_active(True)
        fly.set_time()
        self.when(lambda: calls("SetTime"), self.time_set)

    def time_set(self) -> None:
        expected = dt.datetime(2026, 11, 25, PM_HOUR, 42).timestamp()  # noqa: DTZ001 - local, as timedatectl reads it
        sent = calls("SetTime")
        say("set puts the picked day and time on the clock", sent and sent[-1][0] == int(expected * 1_000_000))
        self.flyout.open_zones()
        self.when(lambda: self.flyout.stack.get_visible_child_name() == "zones", self.zones)

    def zones(self) -> None:
        fly = self.flyout
        say(
            "the time zones are listed with the current one marked",
            len(fly.zone_rows) == len(ZONES)
            and zone_of(fly, fly.zone_list.get_selected_row()) == "America/Los_Angeles",
        )
        fly.zone_search.set_text("kolk")
        self.when(
            lambda: zone_of(fly, fly._first_visible()) == "Asia/Kolkata",
            self.searched,
        )

    def searched(self) -> None:
        fly = self.flyout
        visible = [zone for row, (zone, _s) in fly.zone_rows.items() if row.get_child_visible()]
        say("typing narrows the list", visible == ["Asia/Kolkata"])
        fly.choose_zone(fly._selected_or_first())
        self.when(lambda: "Kolkata" in fly.zone_detail.get_label(), self.zone_changed)

    def zone_changed(self) -> None:
        fly = self.flyout
        say(
            "choosing one changes the time zone",
            calls("SetTimezone")[-1][0] == "Asia/Kolkata"
            and fly.zone_detail.get_label() == "Kolkata · IST, UTC+5:30"
            and fly.stack.get_visible_child_name() == "main",
        )
        mocked().AddMethod(TIMEDATE, "SetTimezone", "sb", "", REFUSE)
        fly.open_zones()
        self.when(lambda: fly.stack.get_visible_child_name() == "zones", self.refuse)

    def refuse(self) -> None:
        fly = self.flyout
        fly.on_key(Gdk.KEY_Escape, Gdk.ModifierType(0))
        say("esc on the zone list goes back", fly.stack.get_visible_child_name() == "main" and fly.is_open)
        fly.open_zones()
        fly.choose_zone(next(row for row, (zone, _s) in fly.zone_rows.items() if zone == "Europe/Paris"))
        self.when(fly.error_label.get_visible, self.refused)

    def refused(self) -> None:
        fly = self.flyout
        say(
            "a refusal is shown as timedatectl worded it",
            fly.error_label.get_label() == "Set time zone: invalid time zone",
        )
        fly.close()
        say(
            "closing stops the clock and stops following timedated",
            fly._tick is None and fly.show_state not in self.source.listeners,
        )
        manager = bars.Bars(config.BarConfig(), self.display, bars.Feeds(None, None, None, None), Path.home())
        manager.show()
        bar = next(iter(manager.bars.values()))
        bar._clicked("clock", bar.items["clock"], window.LEFT_BUTTON)
        say(
            "the clock item opens the built-in flyout",
            isinstance(manager.flyout, clock.ClockFlyout) and manager.open_item() == "clock",
        )
        bar._clicked("clock", bar.items["clock"], window.LEFT_BUTTON)
        say("and a second click closes it", manager.open_item() is None)
        self.loop.quit()


def main() -> int:
    mocked().AddMethod(TIMEDATE, "ListTimezones", "", "as", f"ret = {ZONES!r}")  # the mock has no ListTimezones
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    loop = GLib.MainLoop()
    scenario = Scenario(display, loop)
    GLib.idle_add(scenario.start)
    GLib.timeout_add_seconds(60, loop.quit)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
