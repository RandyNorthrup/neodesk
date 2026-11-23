"""Session services for networking and Bluetooth: the agents, live refresh of Settings, login pages."""

from collections.abc import Callable

from gi.repository import Gio, GLib

from neodesk import launching
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.backends import network as net
from neodesk.settings.backends import password_agent
from neodesk.settings.controls import SettingError
from neodesk.ui import prompt

REFRESH_DELAY_MS = 300  # NetworkManager and BlueZ change many properties at once; refresh once
NM_SIGNALS = (
    "notify::connectivity",
    "notify::wireless-enabled",
    "notify::active-connections",
    "device-added",
    "device-removed",
    "connection-added",
    "connection-removed",
)


class Connectivity:
    """Keeps the agents registered and tells Settings when network or Bluetooth state changes.

    Either service may be missing (no NetworkManager, no BlueZ); the rest still works.
    """

    def __init__(
        self,
        network: net.Network | None,
        bluetooth: bt.Bluetooth | None,
        asker: prompt.Prompt,
        changed: Callable[[], None],
        open_login_pages: Callable[[], bool],
    ) -> None:
        """Register the agents and watch for changes."""
        self.network, self.bluetooth, self.changed = network, bluetooth, changed
        self.open_login_pages = open_login_pages
        self._pending: int | None = None
        self._portal_opened = False
        self.password_agent = (
            password_agent.start(network.client, asker, network.on_done) if network is not None else None
        )
        self.bluetooth_agent: bt.Agent | None = None
        if network is not None:
            self._watch_networkmanager(network)
        if bluetooth is not None:
            try:
                self.bluetooth_agent = bt.Agent(bluetooth, asker.ask)
            except GLib.Error:
                self.bluetooth_agent = None  # BlueZ is not running; the Bluetooth page says so
            self._watch_bluez(bluetooth)

    def _watch_networkmanager(self, network: net.Network) -> None:
        for signal in NM_SIGNALS:
            network.client.connect(signal, lambda *_: self._schedule())
        # A Wi-Fi adapter plugged in later is followed too (only the adapters present at start used to be).
        network.client.connect("device-added", lambda _client, device: self._watch_device(device))
        for device in network.wifi_devices():
            self._watch_device(device)

    def _watch_device(self, device: net.NMDevice) -> None:
        if net.is_wifi(device):
            device.connect("access-point-added", lambda *_: self._schedule())
            device.connect("access-point-removed", lambda *_: self._schedule())

    def _watch_bluez(self, bluetooth: bt.Bluetooth) -> None:
        for iface, member in (("org.freedesktop.DBus.Properties", "PropertiesChanged"), (bt.OBJECT_MANAGER, None)):
            bluetooth.bus.signal_subscribe(
                bt.BLUEZ, iface, member, None, None, Gio.DBusSignalFlags.NONE, lambda *_: self._schedule()
            )

    def _schedule(self) -> None:
        if self._pending is None:
            self._pending = GLib.timeout_add(REFRESH_DELAY_MS, self._refresh)

    def _wants_login_pages(self) -> bool:
        try:
            return self.open_login_pages()
        except SettingError:  # a config that cannot be read opens nothing; Settings is still refreshed
            return False

    def _refresh(self) -> bool:
        self._pending = None
        portal = self.network is not None and self.network.portal()
        if self.network is not None and portal and not self._portal_opened and self._wants_login_pages():
            try:
                launching.open_target(net.PORTAL_PAGE)  # the network redirects it to its sign-in page
            except OSError as err:  # no browser could start: say so, and still refresh
                self.network.on_done(f"the login page could not be opened: {err}")
        self._portal_opened = portal
        self.changed()
        return False
