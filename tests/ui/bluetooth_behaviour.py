"""Drives the Bluetooth flyout against a mocked BlueZ inside a real compositor; prints one result per line."""

import os
import sys
from pathlib import Path
from typing import Any

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

import dbus  # noqa: E402
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, bluez, window  # noqa: E402
from neodesk.bar.flyouts import bluetooth, frame  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

KEYBOARD = "AA:BB:CC:DD:EE:03"
FIRST_ROWS = [
    "Randy's Headphones",
    "Desk Speaker",
    "Turn Bluetooth off",
    "Forget a device…",
    "Bluetooth settings (bluetui)…",
]
FORGET_ROWS = ["Desk Speaker", "Randy's Headphones"]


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

    def device(self, name: str) -> bluez.DeviceInfo | None:
        return next((d for d in self.cache.devices() if d.name == name), None)

    def start(self) -> bool:
        if len(self.cache.devices()) < 2:
            return True
        self.reopen()
        when(lambda: labels(self.menu) == FIRST_ROWS and discovering(), self.opened)
        return False

    def opened(self) -> None:
        say("paired and nearby devices are listed", labels(self.menu) == FIRST_ROWS)
        say("it scans while open", discovering())
        bluez_mock().AddDevice("hci0", KEYBOARD, "Keyboard K380")  # found by the scan
        when(lambda: "Keyboard K380" in labels(self.menu), self.found)

    def found(self) -> None:
        say("a device found while it is open appears", "Keyboard K380" in labels(self.menu))
        choose(self.menu, "Randy's Headphones")
        when(
            lambda: self.connected_and_told("Randy's Headphones") and not discovering(),
            self.connected,
        )

    def connected_and_told(self, name: str) -> bool:
        device = self.device(name)
        return device is not None and device.connected and f"Connected to {name}" in notifications()

    def connected(self) -> None:
        headphones = self.device("Randy's Headphones")
        say("choosing a paired device connects it", headphones is not None and headphones.connected)
        say("and says so", "Connected to Randy's Headphones" in notifications())
        say("closing stops the scan", not discovering())
        self.reopen()
        when(lambda: "Desk Speaker" in labels(self.menu), self.pair)

    def pair(self) -> None:
        choose(self.menu, "Desk Speaker")
        when(self.paired_and_told, self.paired)

    def paired_and_told(self) -> bool:
        speaker = self.device("Desk Speaker")
        return (
            speaker is not None
            and speaker.paired
            and speaker.connected
            and {"Paired with Desk Speaker", "Connected to Desk Speaker"} <= set(notifications())
        )

    def paired(self) -> None:
        speaker = self.device("Desk Speaker")
        say(
            "choosing a nearby device pairs and connects it",
            speaker is not None and speaker.paired and speaker.connected,
        )
        say("each step is told", {"Paired with Desk Speaker", "Connected to Desk Speaker"} <= set(notifications()))
        self.reopen()
        when(lambda: "Forget a device…" in labels(self.menu), self.forget)

    def forget(self) -> None:
        choose(self.menu, "Forget a device…")
        when(self.forget_list_shown, self.forget_list)

    def forget_list_shown(self) -> bool:
        assert self.flyout is not None
        follow_up = self.flyout.follow_up
        return follow_up is not None and follow_up.is_open and labels(follow_up) == FORGET_ROWS

    def forget_list(self) -> None:
        assert self.flyout is not None
        follow_up = self.flyout.follow_up
        say("forget a device opens the list of paired devices", self.forget_list_shown())
        if follow_up is not None and follow_up.is_open:
            choose(follow_up, "Randy's Headphones")
        when(lambda: self.device("Randy's Headphones") is None, self.forgotten)

    def forgotten(self) -> None:
        say("choosing one forgets it", self.device("Randy's Headphones") is None)
        self.reopen()
        when(lambda: "Turn Bluetooth off" in labels(self.menu), self.power_off)

    def power_off(self) -> None:
        choose(self.menu, "Turn Bluetooth off")
        when(self.off_and_told, self.off)

    def off_and_told(self) -> bool:
        _path, adapter = self.cache.adapter()
        return not adapter.get("Powered") and "Bluetooth off" in notifications()

    def off(self) -> None:
        say("turning Bluetooth off is done and told", self.off_and_told())
        self.reopen()
        when(self.off_menu_shown, self.off_menu)

    def off_menu_shown(self) -> bool:
        return (
            not discovering() and "Bluetooth is off" in labels(self.menu) and "Turn Bluetooth on" in labels(self.menu)
        )

    def off_menu(self) -> None:
        say("while off, nothing scans and the menu says so", self.off_menu_shown())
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
    GLib.timeout_add_seconds(55, loop.quit)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
