"""Drives the power menu in a real compositor against a mocked logind (private system bus); one result per line."""

import os
import sys
from collections.abc import Callable
from typing import override

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

from neodesk.compositor.base import Backend, Monitor, Window  # noqa: E402
from neodesk.power_menu import actions, window  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

SETTLE_MS = 400
MOCK = "org.freedesktop.DBus.Mock"
NONE = Gdk.ModifierType(0)


class FakeCompositor(Backend):
    """Records the session being ended (the headless Sway is not Hyprland)."""

    def __init__(self) -> None:
        self.exits = 0

    @override
    def monitors(self) -> list[Monitor]:
        return []

    @override
    def exit_session(self) -> None:
        self.exits += 1

    @override
    def windows(self) -> list[Window]:
        return []

    @override
    def focus_window(self, window: Window) -> None:
        msg = f"the power menu focuses no window: {window.address}"
        raise AssertionError(msg)


def logind_calls(bus: Gio.DBusConnection) -> list[tuple[str, list[object]]]:
    """The calls the mocked logind received, oldest first (dbusmock's call log)."""
    reply = bus.call_sync(
        actions.LOGIND, actions.MANAGER_PATH, MOCK, "GetCalls", None, None, Gio.DBusCallFlags.NONE, -1, None
    )
    return [(name, list(args)) for _stamp, name, args in reply.unpack()[0]]


def report(label: str, value: object) -> None:
    print(f"{label}: {value}", flush=True)


class Scenario:
    """One step per logind answer: each step acts, then waits for the call it caused."""

    def __init__(self) -> None:
        self.bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        self.compositor = FakeCompositor()
        self.menu = window.PowerMenu(actions.Session(self.compositor).run)
        self.loop = GLib.MainLoop()

    def calls(self) -> list[tuple[str, list[object]]]:
        return logind_calls(self.bus)

    def press(self, *names: str) -> None:
        for name in names:
            keyval = Gdk.keyval_from_name(name) if len(name) > 1 else Gdk.unicode_to_keyval(ord(name))
            self.menu.press(keyval, NONE, NONE)

    def after_call(self, count: int, step: Callable[[], None]) -> None:
        when(lambda: len(self.calls()) == count, step)

    def opened(self) -> bool:
        report("it opens", self.menu.is_open)
        report("at fuzzel's size", (self.menu.window.get_width(), self.menu.window.get_height()) == (282, 174))
        self.press("s", "h")
        report("typing filters the entries", [m.entry.title for m in self.menu.menu.matches] == ["  Shut down"])
        self.press("Return")
        report("Enter closes it", not self.menu.is_open)
        self.after_call(1, self.powered_off)
        return False

    def powered_off(self) -> None:
        report("Enter on Shut down powers off through logind", self.calls() == [("PowerOff", [True])])
        self.menu.toggle()
        self.press("Down", "Return")
        self.after_call(2, self.suspended)

    def suspended(self) -> None:
        report("Down and Enter suspend", self.calls()[-1] == ("Suspend", [True]))
        self.menu.toggle()
        self.press("Return")
        self.after_call(3, self.locked)

    def locked(self) -> None:
        report("Enter on Lock locks the current session", self.calls()[-1] == ("LockSession", ["auto"]))
        self.menu.toggle()
        self.press("Down", "Down", "Return")
        self.after_call(4, self.rebooted)

    def rebooted(self) -> None:
        report("Restart reboots", self.calls()[-1] == ("Reboot", [True]))
        self.menu.toggle()
        self.press("l", "o", "g", "Return")
        report("Log out ends the session through the compositor", self.compositor.exits == 1)
        self.menu.toggle()
        self.press("Escape")
        report("Esc closes it", not self.menu.is_open)
        report("the power key opens it again", self.menu.toggle())
        report("and a second press closes it", not self.menu.toggle() and not self.menu.is_open)
        self.menu.toggle()
        self.press("Down", "Down", "Down", "Down", "Down", "Return")
        report("Cancel closes it", not self.menu.is_open)
        self.menu.toggle()
        self.menu.move_pointer(150, 60)  # fuzzel follows the pointer only once it has really moved
        self.menu.move_pointer(150, 62)  # onto the second row (Sleep): rows start 32 px down and are 22 px tall
        report("the pointer selects the row under it", self.menu.menu.selected == 1)
        self.menu.click(1)
        report("a click chooses it", not self.menu.is_open)
        self.after_call(5, self.clicked)

    def clicked(self) -> None:
        report("and the choice runs", self.calls()[-1] == ("Suspend", [True]))
        self.menu.toggle()
        self.menu.click(3)
        report("a right click cancels", not self.menu.is_open)
        GLib.timeout_add(SETTLE_MS, self.finished)

    def finished(self) -> bool:
        report("nothing else reached logind", len(self.calls()) == 5)
        self.loop.quit()
        return False

    def run(self) -> None:
        self.menu.toggle()
        GLib.timeout_add(SETTLE_MS, self.opened)
        self.loop.run()


def main() -> int:
    Gtk.init()
    Scenario().run()
    return 0


if __name__ == "__main__":
    os.environ.setdefault("NEODESK_TEST", "1")
    sys.exit(main())
