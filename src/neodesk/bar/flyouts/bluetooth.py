"""The Bluetooth flyout of the bluetooth item, recreated from desktop-menus' bt-menu.

  MY DEVICES         paired devices: type, name, battery and status; choose one to connect or disconnect
  AVAILABLE DEVICES  devices found by the scan that runs while the flyout is open; choose one to pair, trust and
                     connect (a pairing code, if the device shows one, is confirmed in the same style)
  ACTIONS            turn Bluetooth on/off, forget a device, open bluetui for anything else

It reads the bar's BlueZ cache and follows it while open (bt-menu read every object again every 1.5 s). The scan it
starts is stopped when it closes; results are reported as notifications.
"""

from collections.abc import Callable

from neodesk import launching
from neodesk.bar import bluez
from neodesk.bar.flyouts.frame import Action, Anchor, Column, Item, Menu, MenuSpec, Section

NAME = "bt-menu"
TITLE, PLACEHOLDER = "Bluetooth", "Search Bluetooth devices"
SETTINGS_COMMAND = ["kitty", "-e", "bluetui"]
NO_SIGNAL = -200
KINDS = {  # BlueZ Icon property -> what the Type column says
    "audio-headset": "Headset",
    "audio-headphones": "Headphones",
    "audio-card": "Speaker",
    "input-mouse": "Mouse",
    "input-keyboard": "Keyboard",
    "input-gaming": "Controller",
    "input-tablet": "Tablet",
    "phone": "Phone",
    "computer": "Computer",
    "camera-photo": "Camera",
    "camera-video": "Camera",
    "printer": "Printer",
    "video-display": "Display",
    "multimedia-player": "Media",
    "modem": "Modem",
    "network-wireless": "Network",
}
COLUMNS = [
    Column("type", dim=True),
    Column("name", name=True),
    Column("battery", meter=True),
    Column("status", dim=True),
]
HEADERS = {"type": "Type", "name": "Device", "battery": "Battery", "status": "Status"}
PLAIN_HEADERS = {"type": "Type", "name": "Device", "battery": "", "status": ""}


def kind(device: bluez.DeviceInfo) -> str:
    """What the Type column says for a device."""
    return KINDS.get(device.icon, "Device")


def settings() -> None:
    """Open bluetui (in its own scope, so it stays open if the bar restarts)."""
    launching.spawn(SETTINGS_COMMAND)


class BluetoothFlyout:
    """The Bluetooth flyout, scanning and following BlueZ while it is open."""

    def __init__(self, bus: bluez.BlueZ, anchor: Anchor | None) -> None:
        """The flyout for ``bus``'s devices, hanging from ``anchor``."""
        self.bluez, self.anchor = bus, anchor
        self.menu = Menu(NAME, anchor, MenuSpec(TITLE, PLACEHOLDER, COLUMNS, self.build()))
        self.menu.flyout.on_close = self._closed
        self.follow_up: Menu | None = None  # "Forget a device" or a pairing question, opened after this one

    def build(self) -> list[Section]:
        """The flyout's sections as BlueZ is now."""
        path, adapter = self.bluez.adapter()
        if path is None:
            return [
                Section("BLUETOOTH", items=[Item({"label": "No Bluetooth adapter found"})]),
                Section("ACTIONS", items=[Item({"label": "Bluetooth settings (bluetui)…"}, settings)]),
            ]
        powered = bool(adapter.get("Powered"))
        devices = self.bluez.devices()
        known = sorted((d for d in devices if d.paired), key=lambda d: (not d.connected, d.name.lower()))
        new = sorted((d for d in devices if not d.paired), key=lambda d: -(d.rssi if d.rssi is not None else NO_SIGNAL))
        mine = Section("MY DEVICES", HEADERS)
        for device in known:
            action = self._disconnect(device) if device.connected else self._connect(device)
            cells = {
                "type": kind(device),
                "name": device.name,
                "battery": f"{device.battery}%" if device.battery is not None else "",
                "status": "Connected" if device.connected else "Not connected",
            }
            mine.items.append(Item(cells, action, device.connected, {"battery": device.battery}, key=device.path))
        if not known:
            mine.headers = None
            mine.items.append(Item({"label": "No paired devices yet"}))
        available = Section("AVAILABLE DEVICES", PLAIN_HEADERS)
        if powered:
            for device in new:
                cells = {"type": kind(device), "name": device.name, "battery": "", "status": "Pair"}
                available.items.append(Item(cells, self._pair(device), key=device.path))
            if not new:
                available.headers = None
                available.items.append(
                    Item({"label": "Searching for devices… (put the device in pairing mode)"}, key="searching")
                )
        else:
            available.headers = None
            available.items.append(Item({"label": "Bluetooth is off"}, key="off"))
        actions = Section("ACTIONS")
        actions.items.append(
            Item(
                {"label": "Turn Bluetooth off" if powered else "Turn Bluetooth on"},
                self._power(on=not powered),
                key="power",
            )
        )
        if known:
            actions.items.append(Item({"label": "Forget a device…"}, self.forget, key="forget"))
        actions.items.append(Item({"label": "Bluetooth settings (bluetui)…"}, settings, key="settings"))
        return [mine, available, actions]

    def _connect(self, device: bluez.DeviceInfo) -> Action:
        return lambda: self.bluez.connect(device.path, device.name)

    def _disconnect(self, device: bluez.DeviceInfo) -> Action:
        return lambda: self.bluez.disconnect(device.path, device.name)

    def _pair(self, device: bluez.DeviceInfo) -> Action:
        return lambda: self.bluez.pair(device.path, device.name, self.confirm)

    def _power(self, *, on: bool) -> Action:
        return lambda: self.bluez.power(on=on)

    def open(self) -> None:
        """Show it; scan while it is open (BlueZ is followed, nothing is read again on a timer)."""
        self.bluez.listeners.append(self._changed)
        _path, adapter = self.bluez.adapter()
        if adapter.get("Powered"):
            self.bluez.scan(on=True)
        self.menu.open()

    def _changed(self) -> None:
        self.menu.update(self.build())

    def _closed(self, action: Action | None) -> None:
        if self._changed in self.bluez.listeners:
            self.bluez.listeners.remove(self._changed)
        # Always: bt-menu's scan ended with its process, and the bar's connection outlives the flyout.
        self.bluez.scan(on=False)
        if action is not None:
            action()

    def forget(self) -> None:
        """A second flyout listing the paired devices; choosing one forgets it."""
        paired = sorted((d for d in self.bluez.devices() if d.paired), key=lambda d: d.name.lower())
        items = [
            Item({"type": kind(d), "name": d.name, "battery": "", "status": "Forget"}, self._forget(d), key=d.path)
            for d in paired
        ]
        spec = MenuSpec("Forget a device", "Search devices", COLUMNS, [Section("PAIRED DEVICES", PLAIN_HEADERS, items)])
        self.follow_up = Menu(NAME, self.anchor, spec)
        self.follow_up.open()

    def _forget(self, device: bluez.DeviceInfo) -> Action:
        return lambda: self.bluez.forget(device.path, device.name)

    def confirm(self, title: str, question: str, yes: Callable[[], None], no: Callable[[], None]) -> None:
        """Ask a pairing question in a flyout of the same style; dismissing it says no."""
        items = [Item({"label": "Yes, pair"}, yes, key="yes"), Item({"label": "No, cancel"}, no, key="no")]
        question_menu = Menu(
            f"{NAME}-confirm", self.anchor, MenuSpec(title, "", COLUMNS, [Section(question.upper(), items=items)])
        )

        def closed(action: Action | None) -> None:
            (action or no)()  # dismissed: no

        question_menu.flyout.on_close = closed
        self.follow_up = question_menu
        question_menu.open()
