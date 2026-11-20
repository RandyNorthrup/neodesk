"""Drives the Bluetooth flyout against a mocked BlueZ inside a real compositor; prints one result per line."""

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
from neodesk.bar import bars, bluez, window  # noqa: E402
from neodesk.bar.flyouts import bluetooth, frame  # noqa: E402

STEP_MS = 500
KEYBOARD = "AA:BB:CC:DD:EE:03"


def say(label: str, ok: object) -> None:
    print(f"{label}: {bool(ok)}", flush=True)


def system() -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.bus.BusConnection(os.environ["DBUS_SYSTEM_BUS_ADDRESS"])


def bluez_mock() -> Any:  # noqa: ANN401 - dbus-python is untyped
    """The BlueZ mock's own interface (adding adapters and devices)."""
    return dbus.Interface(system().get_object("org.bluez", "/"), "org.bluez.Mock")


def notifications() -> list[str]:
    """The summaries of every notification sent so far (to the mocked notification service)."""
    session = dbus.bus.BusConnection(os.environ["DBUS_SESSION_BUS_ADDRESS"])
    daemon = dbus.Interface(
        session.get_object("org.freedesktop.Notifications", "/org/freedesktop/Notifications"),
        "org.freedesktop.DBus.Mock",
    )
    return [str(call[2][3]) for call in daemon.GetCalls() if call[1] == "Notify"]


def discovering() -> bool:
    adapter = dbus.Interface(system().get_object("org.bluez", "/org/bluez/hci0"), "org.freedesktop.DBus.Properties")
    return bool(adapter.Get("org.bluez.Adapter1", "Discovering"))


def rows(menu: frame.Menu) -> list[frame.MenuRow]:
    found, index = [], 0
    while (row := menu.listbox.get_row_at_index(index)) is not None:
        if isinstance(row, frame.MenuRow):
            found.append(row)
        index += 1
    return found


def labels(menu: frame.Menu) -> list[str]:
    return [row.item.cells.get("name", row.item.cells.get("label", "")) for row in rows(menu)]


def choose(menu: frame.Menu, name: str) -> None:
    row = next(r for r in rows(menu) if r.item.cells.get("name", r.item.cells.get("label")) == name)
    menu.listbox.emit("row-activated", row)


class Scenario:
    """The steps, one after another on the main loop."""

    def __init__(self, display: Gdk.Display, loop: GLib.MainLoop) -> None:
        self.display, self.loop = display, loop
        self.cache = bluez.BlueZ(Gio.bus_get_sync(Gio.BusType.SYSTEM), Gio.bus_get_sync(Gio.BusType.SESSION))
        monitor = display.get_monitors().get_item(0)
        assert isinstance(monitor, Gdk.Monitor)
        self.anchor = frame.Anchor(monitor, 900, 60, 1280)
        self.flyout: bluetooth.BluetoothFlyout | None = None

    @property
    def menu(self) -> frame.Menu:
        assert self.flyout is not None
        return self.flyout.menu

    def reopen(self) -> None:
        self.flyout = bluetooth.BluetoothFlyout(self.cache, self.anchor)
        self.flyout.open()

    def then(self, step: Callable[[], None], ms: int = STEP_MS) -> None:
        def run() -> bool:
            step()
            return False

        GLib.timeout_add(ms, run)

    def start(self) -> bool:
        if len(self.cache.devices()) < 2:
            return True
        self.reopen()
        self.then(self.opened)
        return False

    def opened(self) -> None:
        say(
            "paired and nearby devices are listed",
            labels(self.menu)
            == [
                "Randy's Headphones",
                "Desk Speaker",
                "Turn Bluetooth off",
                "Forget a device…",
                "Bluetooth settings (bluetui)…",
            ],
        )
        say("it scans while open", discovering())
        bluez_mock().AddDevice("hci0", KEYBOARD, "Keyboard K380")  # found by the scan
        self.then(self.found)

    def found(self) -> None:
        say("a device found while it is open appears", "Keyboard K380" in labels(self.menu))
        choose(self.menu, "Randy's Headphones")
        self.then(self.connected)

    def connected(self) -> None:
        say(
            "choosing a paired device connects it",
            next(d for d in self.cache.devices() if d.name == "Randy's Headphones").connected,
        )
        say("and says so", "Connected to Randy's Headphones" in notifications())
        say("closing stops the scan", not discovering())
        self.reopen()
        self.then(self.pair)

    def pair(self) -> None:
        choose(self.menu, "Desk Speaker")
        self.then(self.paired, STEP_MS * 2)

    def paired(self) -> None:
        speaker = next(d for d in self.cache.devices() if d.name == "Desk Speaker")
        say("choosing a nearby device pairs and connects it", speaker.paired and speaker.connected)
        say("each step is told", {"Paired with Desk Speaker", "Connected to Desk Speaker"} <= set(notifications()))
        self.reopen()
        self.then(self.forget)

    def forget(self) -> None:
        choose(self.menu, "Forget a device…")
        self.then(self.forget_list)

    def forget_list(self) -> None:
        assert self.flyout is not None
        follow_up = self.flyout.follow_up
        say(
            "forget a device opens the list of paired devices",
            follow_up is not None and follow_up.is_open and labels(follow_up) == ["Desk Speaker", "Randy's Headphones"],
        )
        if follow_up is not None:
            choose(follow_up, "Randy's Headphones")
        self.then(self.forgotten)

    def forgotten(self) -> None:
        say("choosing one forgets it", "Randy's Headphones" not in [d.name for d in self.cache.devices()])
        self.reopen()
        self.then(self.power_off)

    def power_off(self) -> None:
        choose(self.menu, "Turn Bluetooth off")
        self.then(self.off)

    def off(self) -> None:
        _path, adapter = self.cache.adapter()
        say("turning Bluetooth off is done and told", not adapter.get("Powered") and "Bluetooth off" in notifications())
        self.reopen()
        self.then(self.off_menu)

    def off_menu(self) -> None:
        say(
            "while off, nothing scans and the menu says so",
            not discovering() and "Bluetooth is off" in labels(self.menu) and "Turn Bluetooth on" in labels(self.menu),
        )
        self.menu.close()
        manager = bars.Bars(config.BarConfig(), self.display, bars.Feeds(None, None, None, None), Path.home())
        manager.bluez = self.cache
        manager.show()
        bar = next(iter(manager.bars.values()))
        bar._clicked("bluetooth", bar.items["bluetooth"], window.LEFT_BUTTON)
        say(
            "the bluetooth item opens the built-in flyout",
            isinstance(manager.flyout, bluetooth.BluetoothFlyout) and manager.flyout.menu.is_open,
        )
        if manager.flyout is not None:
            manager.flyout.menu.close()
        self.loop.quit()


def main() -> int:
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    loop = GLib.MainLoop()
    scenario = Scenario(display, loop)
    GLib.timeout_add(100, scenario.start)
    GLib.timeout_add_seconds(40, loop.quit)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
