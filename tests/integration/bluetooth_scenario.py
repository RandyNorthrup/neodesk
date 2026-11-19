"""Runs the Bluetooth backend and pairing agent against a mocked BlueZ (DBUS_SYSTEM_BUS_ADDRESS points at it).

Prints one result per line for tests/integration/test_backend_network.py.
"""

import sys
from collections.abc import Callable

import dbus
from gi.repository import Gio, GLib

from neodesk.settings import controls
from neodesk.settings.backends import bluetooth as bt
from neodesk.ui import prompt
from tests.integration.nm_mock import report, spin

PHONE = "AA:BB:CC:DD:EE:01"
SPEAKER = "AA:BB:CC:DD:EE:02"


def refused(action: Callable[[], object], expected: str) -> bool:
    try:
        action()
    except controls.SettingError as err:
        return expected in str(err)
    return False


def main() -> int:
    mock = dbus.Interface(dbus.SystemBus().get_object("org.bluez", "/"), "org.bluez.Mock")
    without = bt.Bluetooth()
    print(f"no adapter yet: {without.adapter() is None and not without.powered() and not without.discoverable()}")
    report(
        "switching on without an adapter is refused", refused(lambda: without.set_powered(True), "no Bluetooth adapter")
    )
    print(f"no name and no scan without an adapter: {without.name() == '' and not without.scanning()}")
    mock.AddAdapter("hci0", "laptop")
    phone = mock.AddDevice("hci0", PHONE, "Phone")
    speaker = mock.AddDevice("hci0", SPEAKER, "Speaker")
    mock.AddDevice("hci0", "AA:BB:CC:DD:EE:03", "AA-BB-CC-DD-EE-03")  # an unnamed beacon
    mock.PairDevice("hci0", SPEAKER)
    messages: list[str] = []
    backend = bt.Bluetooth(on_done=messages.append)
    print(f"adapter found: {backend.adapter() == '/org/bluez/hci0'}")
    names = [(d.name, d.paired) for d in backend.devices()]
    print(f"paired first, unnamed beacons hidden: {names == [('Speaker', True), ('Phone', False)]}")
    print(f"powered: {backend.powered()}")
    backend.set_powered(False)
    print(f"switched off: {not backend.powered()}")
    backend.set_powered(True)
    backend.set_discoverable(True)
    print(f"visible: {backend.discoverable()}")
    backend.set_name("  Randy's laptop ")
    print(f"renamed and trimmed: {backend.name() == "Randy's laptop"}")
    for bad in ("", "x" * 249):
        try:
            backend.set_name(bad)
        except controls.SettingError as err:
            print(f"bad name refused: {'1 to 248 bytes' in str(err)}")
    # The mock's StartDiscovery needs a filter set first (real BlueZ does not); an empty one changes nothing.
    adapter = dbus.Interface(dbus.SystemBus().get_object("org.bluez", "/org/bluez/hci0"), bt.ADAPTER)
    adapter.SetDiscoveryFilter(dbus.Dictionary({}, signature="sv"))
    backend.scan(True)
    print(f"scanning: {backend.scanning()}")
    backend.scan(False)
    print(f"pairing starts: {backend.pair(str(phone)) == 'Pairing…'}")
    print(f"paired, trusted and connected: {spin(lambda: 'Paired and connected' in messages)}")
    device = next(d for d in backend.devices() if d.name == "Phone")
    # The mock's Device1.Connect does not update the Connected property (real BlueZ does), so connection
    # state is checked through the outcome the backend reports; Paired and Trusted are real properties.
    print(f"paired and trusted after pairing: {(device.paired, device.trusted) == (True, True)}")
    messages.clear()
    backend.connect(str(phone))
    print(f"a failure is reported, not swallowed: {spin(lambda: bool(messages)) and 'Connect failed' in messages[0]}")
    messages.clear()
    backend.disconnect(str(phone))
    print(f"disconnecting is reported: {spin(lambda: messages == ['Disconnected'])}")
    print(
        f"forgotten: {backend.forget(str(phone)) == 'Forgotten' and 'Phone' not in [d.name for d in backend.devices()]}"
    )
    print(f"forgetting twice is reported: {refused(lambda: backend.forget(str(phone)), 'Bluetooth:')}")
    report(
        "a vanished device cannot be trusted",
        refused(lambda: backend.set_trusted(str(phone), True), "Bluetooth refused"),
    )
    print(f"a vanished device is named by its path: {backend.device_name(str(phone)) == str(phone).rsplit('/', 1)[-1]}")
    questions: list[prompt.Question] = []
    bt.Agent(backend, questions.append)
    pending = call_agent_async(backend.bus, "RequestConfirmation", GLib.Variant("(ou)", (str(phone), 42)))
    spin(lambda: bool(questions))
    print(f"the code is shown zero-padded: {bool(questions) and '000042' in questions[0].message}")
    questions[0].on_answer(prompt.Answer({}, remember=False))
    print(f"confirming accepts: {spin(lambda: bool(pending)) and pending[0] == ()}")
    questions.clear()
    pending = call_agent_async(backend.bus, "RequestConfirmation", GLib.Variant("(ou)", (str(phone), 7)))
    spin(lambda: bool(questions))
    questions[0].on_answer(None)
    print(f"dismissing rejects: {spin(lambda: bool(pending)) and pending[0] == 'org.bluez.Error.Rejected'}")
    questions.clear()
    pending = call_agent_async(backend.bus, "RequestPasskey", GLib.Variant("(o)", (str(phone),)))
    spin(lambda: bool(questions))
    questions[0].on_answer(prompt.Answer({"code": "123456"}, remember=False))
    print(f"a typed passkey is returned: {spin(lambda: bool(pending)) and pending[0] == (123456,)}")
    for typed, expected in (("12a456", "org.bluez.Error.Rejected"), ("1234567", "org.bluez.Error.Rejected")):
        questions.clear()
        pending = call_agent_async(backend.bus, "RequestPasskey", GLib.Variant("(o)", (str(speaker),)))
        spin(lambda: bool(questions))
        questions[0].on_answer(prompt.Answer({"code": typed}, remember=False))
        replied = spin(lambda: bool(pending))  # noqa: B023 - read while this iteration's call is pending
        report(f"a mistyped code {typed} gets a reply, not a hang", replied and pending[0] == expected)
    questions.clear()
    pending = call_agent_async(backend.bus, "RequestPinCode", GLib.Variant("(o)", (str(speaker),)))
    spin(lambda: bool(questions))
    questions[0].on_answer(prompt.Answer({"pin": "0000"}, remember=False))
    print(f"a typed PIN is returned: {spin(lambda: bool(pending)) and pending[0] == ('0000',)}")
    questions.clear()
    pending = call_agent_async(
        backend.bus, "AuthorizeService", GLib.Variant("(os)", (str(speaker), "0000110b-0000-1000-8000-00805f9b34fb"))
    )
    spin(lambda: bool(questions))
    questions[0].on_answer(prompt.Answer({}, remember=False))
    print(f"a service is authorised when allowed: {spin(lambda: bool(pending)) and pending[0] == ()}")
    messages.clear()
    pending = call_agent_async(backend.bus, "DisplayPasskey", GLib.Variant("(ouq)", (str(speaker), 123456, 0)))
    print(f"a code to type is shown: {spin(lambda: bool(pending)) and messages == ['Type 123456 on Speaker']}")
    pending = call_agent_async(backend.bus, "Release", None)
    print(f"Release is acknowledged: {spin(lambda: bool(pending)) and pending[0] == ()}")
    return 0


def call_agent_async(bus: Gio.DBusConnection, method: str, args: GLib.Variant | None) -> list[object]:
    """Start a call to our agent; the list fills with the reply (or error name) when it answers."""
    result: list[object] = []

    def done(conn: Gio.DBusConnection, res: Gio.AsyncResult) -> None:
        try:
            result.append(conn.call_finish(res).unpack())
        except GLib.Error as err:
            result.append(Gio.dbus_error_get_remote_error(err))

    bus.call(
        bus.get_unique_name(),
        bt.AGENT_PATH,
        "org.bluez.Agent1",
        method,
        args,
        None,
        Gio.DBusCallFlags.NONE,
        5000,
        None,
        done,
    )
    return result


sys.exit(main())
