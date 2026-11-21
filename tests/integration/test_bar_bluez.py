"""The bar's BlueZ cache and its actions against a mocked BlueZ and notification service (private buses)."""

import os
import subprocess
from collections.abc import Iterator
from dataclasses import dataclass
from typing import Any

import dbus
import pytest
from dbusmock import DBusTestCase
from gi.repository import Gio, GLib

from neodesk.bar import bluez, text
from tests.integration import bar_native
from tests.unit.test_bar_sources import spin

pytestmark = pytest.mark.integration

HEADSET, SPEAKER = "AA:BB:CC:DD:EE:01", "AA:BB:CC:DD:EE:02"
AGENT = "org.bluez.Agent1"


@dataclass
class Mocked:
    cache: Any  # bluez.BlueZ, or the native bar's (bar_native.NativeBlueZ): the same attributes
    system_address: str
    session_address: str
    server: subprocess.Popen[bytes]

    def bluez_mock(self) -> Any:  # noqa: ANN401 - dbus-python is untyped
        return dbus.Interface(
            dbus.bus.BusConnection(self.system_address).get_object("org.bluez", "/"), "org.bluez.Mock"
        )

    def notifications(self) -> list[tuple[str, str]]:
        daemon = dbus.Interface(
            dbus.bus.BusConnection(self.session_address).get_object(
                "org.freedesktop.Notifications", "/org/freedesktop/Notifications"
            ),
            "org.freedesktop.DBus.Mock",
        )
        return [(str(c[2][3]), str(c[2][4])) for c in daemon.GetCalls() if c[1] == "Notify"]

    def device(self, name: str) -> bluez.DeviceInfo:
        found: bluez.DeviceInfo = next(d for d in self.cache.devices() if d.name == name)
        return found


def connect(address: str) -> Gio.DBusConnection:
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    return Gio.DBusConnection.new_for_address_sync(address, flags, None, None)


@pytest.fixture(params=["python", "native"])
def mocked(monkeypatch: pytest.MonkeyPatch, request: pytest.FixtureRequest) -> Iterator[Mocked]:
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    system_address, session_address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"], os.environ["DBUS_SESSION_BUS_ADDRESS"]
    server = DBusTestCase.spawn_server_template("bluez5", {}, stdout=subprocess.DEVNULL)[0]
    notifier = DBusTestCase.spawn_server_template("notification_daemon", {}, stdout=subprocess.DEVNULL)[0]
    mock = dbus.Interface(dbus.bus.BusConnection(system_address).get_object("org.bluez", "/"), "org.bluez.Mock")
    mock.AddAdapter("hci0", "laptop")
    # dbusmock's StartDiscovery reads a DiscoveryFilter that its AddAdapter never sets (real BlueZ has no such need):
    # without one it fails after setting Discovering and before announcing it.
    dbus.Interface(
        dbus.bus.BusConnection(system_address).get_object("org.bluez", "/org/bluez/hci0"), "org.bluez.Adapter1"
    ).SetDiscoveryFilter(dbus.Dictionary({}, signature="sv"))
    mock.AddDevice("hci0", HEADSET, "Headset")
    mock.PairDevice("hci0", HEADSET)
    mock.AddDevice("hci0", SPEAKER, "Speaker")
    buses = {"DBUS_SYSTEM_BUS_ADDRESS": system_address, "DBUS_SESSION_BUS_ADDRESS": session_address}
    native = request.param == "native"
    cache = bar_native.NativeBlueZ(buses) if native else bluez.BlueZ(connect(system_address), connect(session_address))
    held = Mocked(cache, system_address, session_address, server)
    assert spin(lambda: len(cache.devices()) == 2)
    try:
        yield held
    finally:
        if isinstance(cache, bar_native.NativeBlueZ):
            cache.close()
        for process in (held.server, notifier):
            process.terminate()
            process.wait()
        DBusTestCase.tearDownClass()


def test_connecting_and_disconnecting_are_told(mocked: Mocked) -> None:
    mocked.cache.connect(mocked.device("Headset").path, "Headset")
    assert spin(lambda: mocked.device("Headset").connected)
    assert spin(lambda: ("Connected to Headset", "") in mocked.notifications())
    mocked.cache.connect(mocked.device("Headset").path, "Headset")  # already connected: BlueZ refuses
    assert spin(lambda: any(s == "Could not connect to Headset" for s, _b in mocked.notifications()))
    mocked.cache.disconnect(mocked.device("Headset").path, "Headset")
    assert spin(lambda: not mocked.device("Headset").connected)
    assert spin(lambda: ("Disconnected Headset", "") in mocked.notifications())
    mocked.cache.disconnect(mocked.device("Headset").path, "Headset")  # not connected
    assert spin(lambda: any(s == "Could not disconnect Headset" for s, _b in mocked.notifications()))


def test_forgetting_removes_the_device(mocked: Mocked) -> None:
    path = mocked.device("Headset").path
    mocked.cache.forget(path, "Headset")
    assert spin(lambda: "Headset" not in [d.name for d in mocked.cache.devices()])
    assert spin(lambda: ("Forgot Headset", "Pair it again from Available devices to use it.") in mocked.notifications())
    mocked.cache.forget(path, "Headset")  # gone already
    assert spin(lambda: any(s == "Could not forget Headset" for s, _b in mocked.notifications()))


def test_power_and_scanning(mocked: Mocked) -> None:
    mocked.cache.power(on=False)
    assert spin(lambda: not mocked.cache.adapter()[1].get("Powered"))
    assert spin(lambda: ("Bluetooth off", "") in mocked.notifications())
    assert mocked.cache.state() == text.BluetoothState(powered=False)
    mocked.cache.connect(mocked.device("Headset").path, "Headset")  # switches Bluetooth on first (rfkill is a stub)
    assert spin(lambda: mocked.device("Headset").connected, 5.0)
    assert ("Bluetooth on", "") in mocked.notifications()
    mocked.cache.scan(on=True)
    assert spin(lambda: mocked.cache.adapter()[1].get("Discovering") is True)
    mocked.cache.scan(on=False)
    assert spin(lambda: mocked.cache.adapter()[1].get("Discovering") is False)


def test_bluetoothd_going_away_empties_the_cache(mocked: Mocked) -> None:
    assert mocked.cache.state() is not None
    mocked.server.terminate()
    mocked.server.wait()
    assert spin(lambda: mocked.cache.state() is None)
    assert mocked.cache.devices() == []


def ask(
    mocked: Mocked, agent: str, method: str, params: GLib.Variant, reply: str | None
) -> tuple[GLib.Variant | None, str]:
    """Call the bar's agent as BlueZ would, and wait for its answer."""
    outcome: list[tuple[GLib.Variant | None, str]] = []

    def done(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
        try:
            outcome.append((conn.call_finish(result), ""))
        except GLib.Error as error:
            outcome.append((None, error.message))

    caller = connect(mocked.system_address)
    caller.call(
        agent,
        bluez.AGENT_PATH,
        AGENT,
        method,
        params,
        GLib.VariantType(reply) if reply else None,
        Gio.DBusCallFlags.NONE,
        5000,
        None,
        callback=done,
    )
    assert spin(lambda: outcome)
    return outcome[0]


def test_the_pairing_agent_answers_as_bt_menu_did(mocked: Mocked) -> None:
    speaker = mocked.device("Speaker").path
    questions: list[tuple[str, str]] = []
    answers = iter([True, False, True])

    def confirm(title: str, question: str, yes: bluez.Action, no: bluez.Action) -> None:
        questions.append((title, question))
        (yes if next(answers) else no)()

    if isinstance(mocked.cache, bar_native.NativeBlueZ):
        agent_bus = mocked.cache.serve_agent(speaker, "Speaker", [True, False, True])
        asked = mocked.cache.questions
    else:
        bus = connect(mocked.system_address)
        bluez.PairingAgent(mocked.cache, speaker, "Speaker", confirm).serve(bus)
        agent_bus = bus.get_unique_name() or ""
        asked = lambda: questions  # noqa: E731 - the Python agent's questions, as the native probe's
    reply, error = ask(mocked, agent_bus, "RequestConfirmation", GLib.Variant("(ou)", (speaker, 42)), None)
    assert error == ""
    assert asked()[-1] == ("Pair with Speaker", "Does Speaker show 000042?")
    _reply, error = ask(mocked, agent_bus, "RequestConfirmation", GLib.Variant("(ou)", (speaker, 7)), None)
    assert "Code did not match" in error
    _reply, error = ask(mocked, agent_bus, "RequestAuthorization", GLib.Variant("(o)", (speaker,)), None)
    assert error == ""
    assert asked()[-1] == ("Pair with Speaker", "Pair with Speaker?")
    reply, _error = ask(mocked, agent_bus, "RequestPinCode", GLib.Variant("(o)", (speaker,)), "(s)")
    assert reply is not None
    assert reply.get_child_value(0).get_string() == "0000"  # legacy devices with a fixed PIN
    _reply, error = ask(mocked, agent_bus, "RequestPasskey", GLib.Variant("(o)", (speaker,)), "(u)")
    assert "not supported" in error
    _reply, error = ask(mocked, agent_bus, "DisplayPasskey", GLib.Variant("(ouq)", (speaker, 123456, 0)), None)
    assert error == ""
    assert spin(lambda: ("Pairing with Speaker", "Type 123456 on it, then press Enter.") in mocked.notifications())
    _reply, error = ask(mocked, agent_bus, "DisplayPinCode", GLib.Variant("(os)", (speaker, "1234")), None)
    assert spin(lambda: ("Pairing with Speaker", "Type 1234 on it, then press Enter.") in mocked.notifications())
    _reply, error = ask(mocked, agent_bus, "RequestConfirmation", GLib.Variant("(ou)", ("/other", 1)), None)
    assert "Not the device being paired" in error
    _reply, error = ask(mocked, agent_bus, "Cancel", GLib.Variant("()", ()), None)
    assert error == ""


def test_pairing_trusts_and_connects(mocked: Mocked) -> None:
    mocked.cache.pair(mocked.device("Speaker").path, "Speaker", lambda *_args: None)
    assert spin(lambda: mocked.device("Speaker").paired and mocked.device("Speaker").connected, 5.0)
    told = [summary for summary, _body in mocked.notifications()]
    assert "Paired with Speaker" in told
    assert "Connected to Speaker" in told
