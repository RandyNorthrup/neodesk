"""Bluetooth for the bar: BlueZ's adapters and devices, cached and kept current by BlueZ's own signals.

The objects are fetched once; after that every change BlueZ announces (a device appearing or going, a property
changing, a battery level) is applied to the cache, so reading it costs nothing. That matters while the Bluetooth
flyout scans: BlueZ then reports signal strengths several times a second, and re-reading every object on each one
held up the bar. When bluetoothd restarts, the cache is fetched again.

Actions (connect, disconnect, pair, forget, power, scan) are asynchronous: the bar never waits for a device. Their
outcome is told the way desktop-menus' bt-menu told it, as a notification, sent straight to the notification service.
"""

import logging
from collections.abc import Callable
from dataclasses import dataclass

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.bar import text  # noqa: E402
from neodesk.bar.notify import Notifier  # noqa: E402

log = logging.getLogger(__name__)

BLUEZ = "org.bluez"
ADAPTER, DEVICE, BATTERY = "org.bluez.Adapter1", "org.bluez.Device1", "org.bluez.Battery1"
OBJECT_MANAGER = "org.freedesktop.DBus.ObjectManager"
PROPERTIES = "org.freedesktop.DBus.Properties"
DBUS, DBUS_PATH = "org.freedesktop.DBus", "/org/freedesktop/DBus"
AGENT_MANAGER, AGENT_MANAGER_PATH = "org.bluez.AgentManager1", "/org/bluez"
CALL_TIMEOUT_MS = 3000
CONNECT_TIMEOUT_MS = 30_000
PAIR_TIMEOUT_MS = 60_000
SIGNAL_PARAMS = 5  # a D-Bus signal callback gets (connection, sender, path, interface, signal, parameters)
SIGNAL_PATH = 2
HINTS = {
    "AuthenticationFailed": "Pairing was refused. Put the device in pairing mode and try again.",
    "AuthenticationCanceled": "Pairing was cancelled.",
    "ConnectionAttemptFailed": "The device did not answer. Is it on and in range?",
    "br-connection-profile-unavailable": "No audio or input profile is available for it.",
    "Timeout": "The device did not answer in time.",
    "AlreadyExists": "It is already paired.",
}
AGENT_PATH = "/org/neodesk/bar/agent"
AGENT_XML = """<node><interface name="org.bluez.Agent1">
  <method name="Release"/>
  <method name="RequestPinCode"><arg type="o" direction="in"/><arg type="s" direction="out"/></method>
  <method name="DisplayPinCode"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="RequestPasskey"><arg type="o" direction="in"/><arg type="u" direction="out"/></method>
  <method name="DisplayPasskey"><arg type="o" direction="in"/><arg type="u" direction="in"/>
    <arg type="q" direction="in"/></method>
  <method name="RequestConfirmation"><arg type="o" direction="in"/><arg type="u" direction="in"/></method>
  <method name="RequestAuthorization"><arg type="o" direction="in"/></method>
  <method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="Cancel"/>
</interface></node>"""

type Objects = dict[str, dict[str, dict[str, object]]]
type Changed = Callable[[], None]
type Action = Callable[[], None]
type Confirm = Callable[[str, str, Action, Action], None]  # (title, question, yes, no)


@dataclass(frozen=True)
class DeviceInfo:
    """A device as the flyout shows it."""

    path: str
    name: str
    icon: str
    paired: bool
    connected: bool
    rssi: int | None
    battery: int | None


def explain(message: str) -> str:
    """A BlueZ error in plain words, when it is a known one."""
    return next((hint for key, hint in HINTS.items() if key in message), message)


def _call(  # noqa: PLR0913 - a D-Bus call's parts, each optional but the target
    bus: Gio.DBusConnection,
    target: tuple[str, str, str, str],
    params: GLib.Variant | None = None,
    reply: str | None = None,
    then: Callable[[GLib.Variant | None, str], None] | None = None,
    *,
    timeout_ms: int = CALL_TIMEOUT_MS,
) -> None:
    """Call without waiting; ``then`` gets the reply (None on failure) and the error message ("" on success)."""
    name, path, interface, method = target

    def done(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
        try:
            value: GLib.Variant | None = conn.call_finish(result)
            message = ""
        except GLib.Error as error:
            value, message = None, error.message
            log.debug("bluetooth: %s.%s failed: %s", interface, method, message)
        if then is not None:
            then(value, message)

    reply_type = GLib.VariantType(reply) if reply else None
    bus.call(name, path, interface, method, params, reply_type, Gio.DBusCallFlags.NONE, timeout_ms, None, callback=done)


class BlueZ:
    """BlueZ's objects, cached; ``listeners`` hear about every change."""

    def __init__(self, bus: Gio.DBusConnection | None, session: Gio.DBusConnection | None = None) -> None:
        """Follow BlueZ on the system ``bus``; notifications go over the ``session`` bus."""
        self.bus, self.session = bus, session
        self.notify = Notifier(session, "Bluetooth", "bluetooth")  # what bt-menu's notify-send sent
        self.objects: Objects = {}
        self.connected: list[str] = []  # connected devices' paths, in the order they connected (Waybar's order)
        self.listeners: list[Changed] = []
        if bus is None:
            return
        flags = Gio.DBusSignalFlags.NONE
        bus.signal_subscribe(BLUEZ, OBJECT_MANAGER, "InterfacesAdded", "/", None, flags, self._added)
        bus.signal_subscribe(BLUEZ, OBJECT_MANAGER, "InterfacesRemoved", "/", None, flags, self._removed)
        bus.signal_subscribe(BLUEZ, PROPERTIES, "PropertiesChanged", None, None, flags, self._changed)
        bus.signal_subscribe(DBUS, DBUS, "NameOwnerChanged", DBUS_PATH, BLUEZ, flags, lambda *_: self.fetch())
        self.fetch()

    # The cache ---------------------------------------------------------------------------------------------------

    def fetch(self) -> None:
        """Read every object again (at start, and when bluetoothd restarts)."""
        if self.bus is None:
            return

        def got(reply: GLib.Variant | None, _error: str) -> None:
            self.objects = reply.get_child_value(0).unpack() if reply is not None else {}
            # already connected: in BlueZ's own order, as Waybar lists them at start
            self.connected = [p for p, i in self.objects.items() if i.get(DEVICE, {}).get("Connected")]
            self._notify()

        _call(self.bus, (BLUEZ, "/", OBJECT_MANAGER, "GetManagedObjects"), None, "(a{oa{sa{sv}}})", got)

    def _added(self, *args: object) -> None:
        params = args[SIGNAL_PARAMS] if len(args) > SIGNAL_PARAMS else None
        if isinstance(params, GLib.Variant):
            path, interfaces = params.unpack()
            self.objects.setdefault(str(path), {}).update(interfaces)
            self._follow_connection(str(path), interfaces.get(DEVICE, {}).get("Connected"))
            self._notify()

    def _removed(self, *args: object) -> None:
        params = args[SIGNAL_PARAMS] if len(args) > SIGNAL_PARAMS else None
        if isinstance(params, GLib.Variant):
            path, interfaces = params.unpack()
            held = self.objects.get(str(path), {})
            for interface in interfaces:
                held.pop(interface, None)
            if not held:
                self.objects.pop(str(path), None)
            if DEVICE in interfaces:
                self._follow_connection(str(path), connected=False)
            self._notify()

    def _changed(self, *args: object) -> None:
        params = args[SIGNAL_PARAMS] if len(args) > SIGNAL_PARAMS else None
        path = args[SIGNAL_PATH] if len(args) > SIGNAL_PATH else None
        if not isinstance(params, GLib.Variant) or not isinstance(path, str) or path not in self.objects:
            return
        interface, changed, gone = params.unpack()
        props = self.objects[path].setdefault(interface, {})
        props.update(changed)
        for name in gone:
            props.pop(name, None)
        if interface == DEVICE and "Connected" in changed:
            self._follow_connection(path, bool(changed["Connected"]))
        self._notify()

    def _follow_connection(self, path: str, connected: object) -> None:
        """Keep ``connected`` in connection order: a device that connects goes last."""
        if path in self.connected:
            self.connected.remove(path)
        if connected:
            self.connected.append(path)

    def _notify(self) -> None:
        for listener in list(self.listeners):
            listener()

    # Reading -----------------------------------------------------------------------------------------------------

    def adapter(self) -> tuple[str | None, dict[str, object]]:
        """The first adapter's path and properties (None and {} without one)."""
        paths = sorted(path for path, interfaces in self.objects.items() if ADAPTER in interfaces)
        return (paths[0], self.objects[paths[0]][ADAPTER]) if paths else (None, {})

    def devices(self) -> list[DeviceInfo]:
        """Devices with a name (unnamed ones are beacons and other noise), as the flyout lists them."""
        found = []
        for path, interfaces in self.objects.items():
            props = interfaces.get(DEVICE)
            if not props or not props.get("Name"):
                continue
            battery = interfaces.get(BATTERY, {}).get("Percentage")
            rssi = props.get("RSSI")
            found.append(
                DeviceInfo(
                    path,
                    str(props["Name"]),
                    str(props.get("Icon") or ""),
                    paired=bool(props.get("Paired")),
                    connected=bool(props.get("Connected")),
                    rssi=rssi if isinstance(rssi, int) else None,
                    battery=battery if isinstance(battery, int) else None,
                )
            )
        return found

    def state(self) -> text.BluetoothState | None:
        """What the bar's Bluetooth item shows: power, and a connected device (None: no adapter).

        Waybar's choice: of the devices connected to the adapter, the one that connected last (those connected
        before the bar started in BlueZ's order), named by its alias.
        """
        path, adapter = self.adapter()
        if path is None:
            return None
        powered = bool(adapter.get("Powered"))
        for device in reversed(self.connected):
            interfaces = self.objects.get(device, {})
            props = interfaces.get(DEVICE, {})
            if not props.get("Connected") or str(props.get("Adapter", path)) != path:
                continue
            name = str(props.get("Alias") or props.get("Name") or props.get("Address") or "")
            battery = interfaces.get(BATTERY, {}).get("Percentage")
            return text.BluetoothState(
                powered=powered, device=name, battery=battery if isinstance(battery, int) else None
            )
        return text.BluetoothState(powered=powered)

    # Acting ------------------------------------------------------------------------------------------------------

    def scan(self, *, on: bool) -> None:
        """Start or stop looking for devices (the flyout scans while it is open)."""
        path, _adapter = self.adapter()
        if self.bus is not None and path is not None:
            _call(self.bus, (BLUEZ, path, ADAPTER, "StartDiscovery" if on else "StopDiscovery"))

    def power(self, *, on: bool, then: Callable[[], None] | None = None) -> None:
        """Turn Bluetooth on or off (unblocking it first, as bt-menu did with rfkill)."""
        path, _adapter = self.adapter()
        if self.bus is None or path is None:
            return
        bus = self.bus

        def set_power() -> None:
            params = GLib.Variant("(ssv)", (ADAPTER, "Powered", GLib.Variant("b", on)))
            _call(bus, (BLUEZ, path, PROPERTIES, "Set"), params, None, done)

        def done(_reply: GLib.Variant | None, error: str) -> None:
            if error:
                self.notify("Could not change Bluetooth power", error)
            else:
                self.notify(f"Bluetooth {'on' if on else 'off'}")
                if then is not None:
                    then()

        if on:
            _unblock(set_power)
        else:
            set_power()

    def connect(self, path: str, name: str) -> None:
        """Connect a paired device (switching Bluetooth on first if needed)."""
        _adapter_path, adapter = self.adapter()
        if not adapter.get("Powered"):
            self.power(on=True, then=lambda: self.connect(path, name))
            return
        self.scan(on=False)
        self._device_call(path, "Connect", f"Connected to {name}", f"Could not connect to {name}")

    def disconnect(self, path: str, name: str) -> None:
        """Disconnect a device."""
        self._device_call(path, "Disconnect", f"Disconnected {name}", f"Could not disconnect {name}")

    def _device_call(
        self, path: str, method: str, success: str, failure: str, then: Callable[[], None] | None = None
    ) -> None:
        if self.bus is None:
            return

        def done(_reply: GLib.Variant | None, error: str) -> None:
            if error:
                self.notify(failure, explain(error))
                return
            self.notify(success)
            if then is not None:
                then()

        _call(self.bus, (BLUEZ, path, DEVICE, method), None, None, done, timeout_ms=CONNECT_TIMEOUT_MS)

    def forget(self, path: str, name: str) -> None:
        """Unpair and remove a device."""
        adapter_path, _adapter = self.adapter()
        if self.bus is None or adapter_path is None:
            return

        def done(_reply: GLib.Variant | None, error: str) -> None:
            if error:
                self.notify(f"Could not forget {name}", explain(error))
            else:
                self.notify(f"Forgot {name}", "Pair it again from Available devices to use it.")

        _call(self.bus, (BLUEZ, adapter_path, ADAPTER, "RemoveDevice"), GLib.Variant("(o)", (path,)), None, done)

    def pair(self, path: str, name: str, confirm: Confirm) -> None:
        """Pair, then trust and connect; a pairing agent of the bar's own confirms codes through ``confirm``."""
        if self.bus is None:
            return
        self.scan(on=False)
        PairingAgent(self, path, name, confirm).pair()


def _unblock(then: Callable[[], None]) -> None:
    """``rfkill unblock bluetooth``, then ``then`` once the adapter has had a moment to come up (as bt-menu did)."""
    try:
        process = Gio.Subprocess.new(["rfkill", "unblock", "bluetooth"], Gio.SubprocessFlags.STDERR_SILENCE)
    except GLib.Error:
        then()
        return

    def settled() -> bool:
        then()
        return False

    def exited(_proc: Gio.Subprocess, _result: Gio.AsyncResult) -> None:
        GLib.timeout_add(UNBLOCK_SETTLE_MS, settled)

    process.wait_async(None, exited)


UNBLOCK_SETTLE_MS = 500


class PairingAgent:
    """A BlueZ pairing agent for one Pair() call.

    A code the device shows is confirmed in a flyout; a code to type on the device is shown as a notification.
    """

    def __init__(self, bluez: BlueZ, path: str, name: str, confirm: Confirm) -> None:
        """An agent for pairing with ``name`` at ``path``."""
        self.bluez, self.path, self.name, self.confirm = bluez, path, name, confirm
        self.registration = 0

    def serve(self, bus: Gio.DBusConnection) -> None:
        """Answer BlueZ's agent requests on ``bus`` (until ``_finish``)."""
        info = Gio.DBusNodeInfo.new_for_xml(AGENT_XML)
        self.registration = bus.register_object(AGENT_PATH, info.interfaces[0], self._method, None, None)

    def pair(self) -> None:
        """Register, pair, and clean up when BlueZ answers (all without waiting)."""
        bus = self.bluez.bus
        if bus is None:
            return
        self.serve(bus)

        def registered(_reply: GLib.Variant | None, _error: str) -> None:
            _call(bus, (BLUEZ, self.path, DEVICE, "Pair"), None, None, paired, timeout_ms=PAIR_TIMEOUT_MS)

        def paired(_reply: GLib.Variant | None, error: str) -> None:
            self._finish()
            if error and "AlreadyExists" not in error:
                self.bluez.notify(f"Could not pair with {self.name}", explain(error))
                return
            trust = GLib.Variant("(ssv)", (DEVICE, "Trusted", GLib.Variant("b", value=True)))
            _call(bus, (BLUEZ, self.path, PROPERTIES, "Set"), trust)
            self.bluez.notify(f"Paired with {self.name}")
            self.bluez.connect(self.path, self.name)

        _call(
            bus,
            (BLUEZ, AGENT_MANAGER_PATH, AGENT_MANAGER, "RegisterAgent"),
            GLib.Variant("(os)", (AGENT_PATH, "DisplayYesNo")),
            None,
            registered,
        )

    def _finish(self) -> None:
        bus = self.bluez.bus
        if bus is None:
            return
        _call(bus, (BLUEZ, AGENT_MANAGER_PATH, AGENT_MANAGER, "UnregisterAgent"), GLib.Variant("(o)", (AGENT_PATH,)))
        if self.registration:
            bus.unregister_object(self.registration)
            self.registration = 0

    def _method(
        self,
        _bus: Gio.DBusConnection,
        _sender: str,
        _path: str,
        _iface: str,
        method: str,
        params: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        args = params.unpack()
        if args and args[0] != self.path and method != "Cancel":
            invocation.return_dbus_error("org.bluez.Error.Rejected", "Not the device being paired")
            return
        if method == "RequestConfirmation":
            self._ask(f"Does {self.name} show {args[1]:06d}?", invocation, "Code did not match")
        elif method == "RequestAuthorization":
            self._ask(f"Pair with {self.name}?", invocation, "Declined")
        elif method == "DisplayPasskey":
            self.bluez.notify(f"Pairing with {self.name}", f"Type {args[1]:06d} on it, then press Enter.")
            invocation.return_value(None)
        elif method == "DisplayPinCode":
            self.bluez.notify(f"Pairing with {self.name}", f"Type {args[1]} on it, then press Enter.")
            invocation.return_value(None)
        elif method == "RequestPinCode":  # legacy devices with a fixed PIN
            invocation.return_value(GLib.Variant("(s)", ("0000",)))
        elif method == "RequestPasskey":
            self.bluez.notify(
                f"Could not pair with {self.name}", "It needs a passkey typed here: use Bluetooth settings."
            )
            invocation.return_dbus_error("org.bluez.Error.Rejected", "Passkey entry not supported")
        else:  # AuthorizeService for the device being paired, Release, Cancel
            invocation.return_value(None)

    def _ask(self, question: str, invocation: Gio.DBusMethodInvocation, refusal: str) -> None:
        self.confirm(
            f"Pair with {self.name}",
            question,
            lambda: invocation.return_value(None),
            lambda: invocation.return_dbus_error("org.bluez.Error.Rejected", refusal),
        )
