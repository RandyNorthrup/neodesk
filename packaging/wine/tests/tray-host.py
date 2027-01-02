#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2027 Randy Northrup

"""Check that a tray icon of a Windows program reaches the desktop's tray whenever the tray starts (issue #473).

This script plays the tray on a session bus of its own. It needs Wine, a Wayland display, and PyGObject.

Usage: tray-host.py [WINE]
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import TYPE_CHECKING

from gi.repository import Gio, GLib

if TYPE_CHECKING:
    from collections.abc import Callable

WATCHER = "org.kde.StatusNotifierWatcher"
WATCHER_PATH = "/StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem-"
INTERFACE = f"""
<node><interface name="{WATCHER}">
  <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
</interface></node>
"""
LIMIT = 5.0  # seconds
STEP = 0.01


class Tray:
    """The desktop's tray: takes its name on the bus and remembers which items were announced."""

    def __init__(self, address: str) -> None:
        """Connect to the bus at `address`."""
        flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
        self.bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
        self.announced: list[str] = []
        self.name = 0
        interface = Gio.DBusNodeInfo.new_for_xml(INTERFACE).interfaces[0]
        self.bus.register_object(WATCHER_PATH, interface, self.called, None, None)

    def called(self, *call: object) -> None:
        """Remember the item that an app announces."""
        parameters, invocation = call[5], call[6]
        self.announced.append(parameters.unpack()[0])  # type: ignore[attr-defined]
        invocation.return_value(None)  # type: ignore[attr-defined]

    def start(self) -> None:
        """Take the name, as a tray that has just started."""
        self.announced = []
        self.name = Gio.bus_own_name_on_connection(self.bus, WATCHER, Gio.BusNameOwnerFlags.NONE, None, None)

    def stop(self) -> None:
        """Give the name back, as a tray that ends."""
        Gio.bus_unown_name(self.name)
        until(lambda: WATCHER not in self.names())

    def names(self) -> list[str]:
        """Return all names on the bus."""
        bus = "org.freedesktop.DBus"
        reply = self.bus.call_sync(bus, "/", bus, "ListNames", None, None, Gio.DBusCallFlags.NONE, -1, None)
        return list(reply.unpack()[0])

    def items(self) -> list[str]:
        """Return the names of the icons that are on the bus."""
        return [name for name in self.names() if name.startswith(ITEM)]


def until(condition: Callable[[], object]) -> bool:
    """Run the main loop until `condition` holds; say whether it did before the limit."""
    deadline = time.monotonic() + LIMIT
    while not condition():
        if time.monotonic() > deadline:
            return False
        while GLib.MainContext.default().iteration(may_block=False):
            pass
        time.sleep(STEP)
    return True


class Check:
    """One run of the Windows program, with a tray that comes and goes."""

    def __init__(self, program: subprocess.Popen[str], tray: Tray) -> None:
        """Check `program` against `tray`."""
        self.program, self.tray, self.wrong = program, tray, 0

    def say(self, *, right: bool, what: str) -> None:
        """Print one result."""
        self.wrong += not right
        sys.stdout.write(f"{'ok   ' if right else 'WRONG'} {what}\n")

    def order(self, word: str) -> None:
        """Have the program do something with its icon; Wine's own taskbar window must never show."""
        if self.program.stdin is None or self.program.stdout is None:
            return
        self.program.stdin.write(f"{word}\n")
        self.program.stdin.flush()
        answer = self.program.stdout.readline().strip()
        self.say(right=answer == f"{word} 1, taskbar hidden", what=f"the program: {answer or 'ended'}")

    def announced(self, when: str) -> None:
        """Expect that the icon is announced, and is on the bus under the name it gives."""
        self.say(right=until(lambda: self.tray.announced), what=f"announced {when}")
        self.say(right=self.tray.items() == self.tray.announced[:1] != [], what="on the bus under that name")

    def run(self) -> int:
        """Let the tray come and go, and return how much was wrong."""
        self.order("add")
        self.tray.start()
        self.announced("to a tray that starts after the program")
        self.tray.stop()
        self.tray.start()
        self.announced("again to a tray that starts a second time")
        self.order("hide")
        self.say(right=until(lambda: not self.tray.items()), what="a hidden icon is off the bus")
        self.tray.stop()
        self.order("show")
        self.tray.start()
        self.announced("to a tray that starts after the icon was shown again")
        self.order("delete")
        self.say(right=until(lambda: not self.tray.items()), what="a deleted icon is off the bus")
        return self.wrong


def main() -> int:
    """Build the program, run it on a bus of its own, and return the exit code."""
    wine = sys.argv[1] if len(sys.argv) > 1 else shutil.which("wine") or sys.exit("tray-host.py needs Wine")
    compiler = shutil.which("x86_64-w64-mingw32-gcc") or sys.exit("tray-host.py needs x86_64-w64-mingw32-gcc")
    daemon = shutil.which("dbus-daemon") or sys.exit("tray-host.py needs dbus-daemon")
    if "WAYLAND_DISPLAY" not in os.environ:
        sys.exit("tray-host.py needs a Wayland display")
    with tempfile.TemporaryDirectory(prefix="tray-host.", ignore_cleanup_errors=True) as name:
        folder = Path(name)
        program = folder / "tray-icon.exe"
        source = Path(__file__).with_name("tray-icon.c")
        command = [compiler, "-Wall", "-Wextra", "-Werror", "-o", str(program), str(source), "-lshell32", "-luser32"]
        subprocess.run(command, check=True)  # noqa: S603
        with subprocess.Popen(  # noqa: S603
            [daemon, "--session", "--nofork", "--print-address=1"], stdout=subprocess.PIPE, text=True
        ) as bus:
            address = bus.stdout.readline().strip() if bus.stdout else ""
            environment = {
                **os.environ,
                "DBUS_SESSION_BUS_ADDRESS": address,
                "WINEPREFIX": str(folder / "prefix"),
                "WINEDEBUG": "-all",
            }
            environment.pop("DISPLAY", None)  # so Wine takes its Wayland driver
            with subprocess.Popen(  # noqa: S603
                [wine, str(program)],
                env=environment,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
            ) as running:
                wrong = Check(running, Tray(address)).run()
                if running.stdin:
                    running.stdin.close()
            subprocess.run([Path(wine).with_name("wineserver"), "-k"], env=environment, check=False)  # noqa: S603
            bus.terminate()
    sys.stdout.write(f"{wrong} wrong\n")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main())
