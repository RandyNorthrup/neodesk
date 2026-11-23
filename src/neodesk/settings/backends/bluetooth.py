"""Bluetooth through BlueZ's D-Bus API: the adapter, devices, pairing (with a code-confirming agent), battery.

Long operations (pairing, connecting) are asynchronous; their outcome is reported through ``on_done``.
"""

from collections.abc import Callable
from dataclasses import dataclass

import gi

from neodesk import dbus_error

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402
from neodesk.ui import prompt  # noqa: E402

BLUEZ = "org.bluez"
ADAPTER = "org.bluez.Adapter1"
DEVICE = "org.bluez.Device1"
BATTERY = "org.bluez.Battery1"
AGENT_MANAGER = "org.bluez.AgentManager1"
PROPERTIES = "org.freedesktop.DBus.Properties"
OBJECT_MANAGER = "org.freedesktop.DBus.ObjectManager"
AGENT_PATH = "/org/neodesk/bluetooth_agent"
REJECTED = "org.bluez.Error.Rejected"
MAX_PASSKEY = 999_999
CALL_TIMEOUT_MS = 10_000
PAIR_TIMEOUT_MS = 60_000
MAX_ALIAS = 248  # bytes, the Bluetooth name limit
AGENT_XML = """
<node><interface name="org.bluez.Agent1">
  <method name="Release"/>
  <method name="RequestPinCode"><arg type="o" direction="in"/><arg type="s" direction="out"/></method>
  <method name="DisplayPinCode"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="RequestPasskey"><arg type="o" direction="in"/><arg type="u" direction="out"/></method>
  <method name="DisplayPasskey">
    <arg type="o" direction="in"/><arg type="u" direction="in"/><arg type="q" direction="in"/>
  </method>
  <method name="RequestConfirmation"><arg type="o" direction="in"/><arg type="u" direction="in"/></method>
  <method name="RequestAuthorization"><arg type="o" direction="in"/></method>
  <method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="Cancel"/>
</interface></node>
"""

type Done = Callable[[str], None]


@dataclass(frozen=True)
class Device:
    """A paired or nearby device."""

    path: str
    name: str
    address: str
    paired: bool
    connected: bool
    trusted: bool
    icon: str
    battery: int | None


class Bluetooth:
    """BlueZ for Settings (the first adapter)."""

    def __init__(self, bus: Gio.DBusConnection | None = None, on_done: Done = lambda _m: None) -> None:
        """Use ``bus`` (tests pass a private system bus) or the system bus."""
        self.bus = bus or Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        self.on_done = on_done

    def _objects(self) -> dict[str, dict[str, dict[str, object]]]:
        try:
            reply = self.bus.call_sync(
                BLUEZ,
                "/",
                OBJECT_MANAGER,
                "GetManagedObjects",
                None,
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error:
            return {}
        return dict(reply.unpack()[0])

    def adapter(self) -> str | None:
        """The adapter's object path (None: no Bluetooth hardware or BlueZ not running)."""
        return next((path for path, ifaces in sorted(self._objects().items()) if ADAPTER in ifaces), None)

    def _require_adapter(self) -> str:
        path = self.adapter()
        if path is None:
            msg = "no Bluetooth adapter (is bluetooth.service running?)"
            raise SettingError(msg)
        return path

    def _get(self, path: str, iface: str, name: str) -> object:
        try:
            reply = self.bus.call_sync(
                BLUEZ,
                path,
                PROPERTIES,
                "Get",
                GLib.Variant("(ss)", (iface, name)),
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            msg = f"Bluetooth: {err.message}"
            raise SettingError(msg) from err
        return reply.unpack()[0]

    def _set(self, path: str, iface: str, name: str, value: GLib.Variant) -> None:
        try:
            self.bus.call_sync(
                BLUEZ,
                path,
                PROPERTIES,
                "Set",
                GLib.Variant("(ssv)", (iface, name, value)),
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            msg = f"Bluetooth refused: {err.message}"
            raise SettingError(msg) from err

    def _call(self, path: str, iface: str, method: str, args: GLib.Variant | None = None) -> None:
        try:
            self.bus.call_sync(BLUEZ, path, iface, method, args, None, Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, None)
        except GLib.Error as err:
            msg = f"Bluetooth: {err.message}"
            raise SettingError(msg) from err

    def _call_async(
        self,
        path: str,
        method: str,
        done: str,
        timeout_ms: int = CALL_TIMEOUT_MS,
        then: Callable[[], None] | None = None,
    ) -> None:
        """Call ``method`` on a device; report ``done`` (or run ``then``) on success, the error otherwise."""

        def finished(bus: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
            try:
                bus.call_finish(result)
            except GLib.Error as err:
                self.on_done(f"{method} failed: {dbus_error.plain(err)}")  # without "org.bluez.Error…:"
                return
            if then is not None:
                then()
            else:
                self.on_done(done)

        self.bus.call(BLUEZ, path, DEVICE, method, None, None, Gio.DBusCallFlags.NONE, timeout_ms, None, finished)

    # Adapter --------------------------------------------------------------------------------------------------

    def powered(self) -> bool:
        """Whether Bluetooth is on."""
        path = self.adapter()
        return bool(self._get(path, ADAPTER, "Powered")) if path else False

    def set_powered(self, on: bool) -> None:  # noqa: FBT001 - a switch
        """Switch Bluetooth on or off."""
        self._set(self._require_adapter(), ADAPTER, "Powered", GLib.Variant("b", on))

    def discoverable(self) -> bool:
        """Whether other devices can find this computer."""
        path = self.adapter()
        return bool(self._get(path, ADAPTER, "Discoverable")) if path else False

    def set_discoverable(self, on: bool) -> None:  # noqa: FBT001
        """Let other devices find this computer."""
        self._set(self._require_adapter(), ADAPTER, "Discoverable", GLib.Variant("b", on))

    def name(self) -> str:
        """The adapter's name others see."""
        path = self.adapter()
        return str(self._get(path, ADAPTER, "Alias")) if path else ""

    def set_name(self, alias: str) -> None:
        """Rename the adapter."""
        if not alias.strip() or len(alias.encode()) > MAX_ALIAS:
            msg = f"the Bluetooth name has 1 to {MAX_ALIAS} bytes"
            raise SettingError(msg)
        self._set(self._require_adapter(), ADAPTER, "Alias", GLib.Variant("s", alias.strip()))

    def scanning(self) -> bool:
        """Whether the adapter is looking for devices."""
        path = self.adapter()
        return bool(self._get(path, ADAPTER, "Discovering")) if path else False

    def scan(self, on: bool) -> None:  # noqa: FBT001
        """Start or stop looking for nearby devices."""
        self._call(self._require_adapter(), ADAPTER, "StartDiscovery" if on else "StopDiscovery")

    # Devices ----------------------------------------------------------------------------------------------------

    def devices(self) -> list[Device]:
        """Paired devices first, then nearby ones with a name (unnamed beacons are left out)."""
        found = []
        for path, ifaces in self._objects().items():
            props = ifaces.get(DEVICE)
            if props is None:
                continue
            name = str(props.get("Alias") or props.get("Name") or "")
            paired = bool(props.get("Paired"))
            if not name or (not paired and name.replace("-", ":") == str(props.get("Address", ""))):
                continue
            battery = ifaces.get(BATTERY, {}).get("Percentage")
            found.append(
                Device(
                    path,
                    name,
                    str(props.get("Address", "")),
                    paired,
                    bool(props.get("Connected")),
                    bool(props.get("Trusted")),
                    str(props.get("Icon") or "bluetooth"),
                    int(battery) if isinstance(battery, int) else None,
                )
            )
        return sorted(found, key=lambda d: (not d.paired, not d.connected, d.name.lower()))

    def pair(self, path: str) -> str:
        """Pair (the agent asks to confirm the code), then trust and connect."""

        def trust_and_connect() -> None:
            try:
                self._set(path, DEVICE, "Trusted", GLib.Variant("b", True))  # noqa: FBT003
            except SettingError as err:
                self.on_done(str(err))
                return
            self._call_async(path, "Connect", "Paired and connected")

        self._call_async(path, "Pair", "Paired", PAIR_TIMEOUT_MS, then=trust_and_connect)
        return "Pairing…"

    def connect(self, path: str) -> str:
        """Connect a paired device."""
        self._call_async(path, "Connect", "Connected")
        return "Connecting…"

    def disconnect(self, path: str) -> str:
        """Disconnect a device."""
        self._call_async(path, "Disconnect", "Disconnected")
        return "Disconnecting…"

    def forget(self, path: str) -> str:
        """Unpair and remove a device."""
        self._call(self._require_adapter(), ADAPTER, "RemoveDevice", GLib.Variant("(o)", (path,)))
        return "Forgotten"

    def set_trusted(self, path: str, on: bool) -> None:  # noqa: FBT001
        """A trusted device connects without asking (and reconnects automatically)."""
        self._set(path, DEVICE, "Trusted", GLib.Variant("b", on))

    def device_name(self, path: str) -> str:
        """A device's name for prompts."""
        try:
            return str(self._get(path, DEVICE, "Alias"))
        except SettingError:
            return path.rsplit("/", 1)[-1]


def passkey(text: str) -> int:
    """A typed six-digit pairing code."""
    code = text.strip()
    # ASCII digits only: other Unicode digits slipped through (superscripts then failed int() with its own words)
    if not (code.isascii() and code.isdigit()) or int(code) > MAX_PASSKEY:
        msg = "the code is the 6 digits shown on the device"
        raise ValueError(msg)
    return int(code)


class Agent:
    """A DisplayYesNo pairing agent: shows the code and asks the user to confirm it matches."""

    def __init__(self, bluetooth: Bluetooth, ask: Callable[[prompt.Question], None]) -> None:
        """Register on ``bluetooth``'s bus as the default agent."""
        self.bluetooth = bluetooth
        self.ask = ask
        info = Gio.DBusNodeInfo.new_for_xml(AGENT_XML).interfaces[0]
        bluetooth.bus.register_object(AGENT_PATH, info, self._method, None, None)
        manager_args = GLib.Variant("(os)", (AGENT_PATH, "DisplayYesNo"))
        bluetooth.bus.call_sync(
            BLUEZ,
            "/org/bluez",
            AGENT_MANAGER,
            "RegisterAgent",
            manager_args,
            None,
            Gio.DBusCallFlags.NONE,
            CALL_TIMEOUT_MS,
            None,
        )
        bluetooth.bus.call_sync(
            BLUEZ,
            "/org/bluez",
            AGENT_MANAGER,
            "RequestDefaultAgent",
            GLib.Variant("(o)", (AGENT_PATH,)),
            None,
            Gio.DBusCallFlags.NONE,
            CALL_TIMEOUT_MS,
            None,
        )

    def _confirm(
        self,
        invocation: Gio.DBusMethodInvocation,
        title: str,
        message: str,
        reply: Callable[[prompt.Answer], GLib.Variant | None],
        fields: list[prompt.Field] | None = None,
    ) -> None:
        def answered(answer: prompt.Answer | None) -> None:
            if answer is None:
                invocation.return_dbus_error(REJECTED, "rejected by the user")
                return
            try:
                value = reply(answer)
            except ValueError as err:  # BlueZ must always get a reply, or it waits for its timeout
                invocation.return_dbus_error(REJECTED, str(err))
                self.bluetooth.on_done(f"Pairing cancelled: {err}")
                return
            invocation.return_value(value)

        self.ask(prompt.Question(title, message, fields or [], "Pair", None, answered))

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
        name = self.bluetooth.device_name(args[0]) if args else ""
        match method:
            case "RequestConfirmation":
                self._confirm(
                    invocation, f"Pair with {name}?", f"Check that {name} shows {args[1]:06d}.", lambda _a: None
                )
            case "RequestAuthorization" | "AuthorizeService":
                self._confirm(invocation, f"Allow {name}?", f"{name} wants to connect.", lambda _a: None)
            case "RequestPinCode":
                self._confirm(
                    invocation,
                    f"Pair with {name}",
                    "Enter the PIN shown on the device (often 0000).",
                    lambda a: GLib.Variant("(s)", (a.values["pin"],)),
                    [prompt.Field("pin", "PIN", secret=False)],
                )
            case "RequestPasskey":
                self._confirm(
                    invocation,
                    f"Pair with {name}",
                    "Enter the 6-digit code shown on the device.",
                    lambda a: GLib.Variant("(u)", (passkey(a.values["code"]),)),
                    [prompt.Field("code", "Code", secret=False)],
                )
            case "DisplayPinCode" | "DisplayPasskey":
                self.bluetooth.on_done(f"Type {args[1]} on {name}")
                invocation.return_value(None)
            case _:
                invocation.return_value(None)  # Release, Cancel
