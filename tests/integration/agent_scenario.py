"""The session's connectivity services against mocked NetworkManager and BlueZ, with a real keyring.

The mock plays NetworkManager's part: it calls the registered password agent over D-Bus as the daemon does.
Runs inside dbus-run-session with a private gnome-keyring (the Secret Service). Prints one result per line for
tests/integration/test_backend_network.py; argv[1] is a scratch home folder.
"""

import sys
from pathlib import Path
from typing import Any

import dbus
from gi.repository import Gio, GLib

from neodesk import connectivity, launching
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.backends import network as net
from neodesk.settings.backends import password_agent as pa
from neodesk.ui import prompt
from tests.integration.nm_mock import NM_BUS, NM_PATH, PORTAL, PSK, give_update2, mock_object, report, spin

NM: Any = pa.NM
TEST_IFACE = "org.neodesk.Test"
AGENT_IFACE = "org.freedesktop.NetworkManager.SecretAgent"
AGENT_PATH = "/org/freedesktop/NetworkManager/SecretAgent"
AGENT_MANAGER_PATH = "/org/freedesktop/NetworkManager/AgentManager"
KEYRING_WAIT_S = 10.0
CALL_TIMEOUT_MS = 20_000


class Asker:
    """Stands in for the on-screen prompt."""

    def __init__(self) -> None:
        self.asked: list[prompt.Question] = []
        self.withdrawn: list[prompt.Question] = []

    def ask(self, question: prompt.Question) -> None:
        self.asked.append(question)

    def withdraw(self, question: prompt.Question) -> None:
        self.withdrawn.append(question)


def give_agent_manager() -> None:
    """The mock has no AgentManager; give it one, and a way to call agents the way NetworkManager does."""
    mock = mock_object()
    mock.AddObject(
        AGENT_MANAGER_PATH,
        "org.freedesktop.NetworkManager.AgentManager",
        dbus.Dictionary({}, signature="sv"),
        [("Register", "s", "", ""), ("RegisterWithCapabilities", "su", "", ""), ("Unregister", "", "", "")],
    )
    agent = f"dbus.SystemBus().get_object(args[0], '{AGENT_PATH}')"
    mock.AddMethod(
        TEST_IFACE,
        "AgentGet",
        "sa{sa{sv}}osu",
        "a{sa{sv}}",
        f"ret = {agent}.GetSecrets(args[1], args[2], args[3], dbus.Array([], signature='s'), args[4], "
        f"dbus_interface='{AGENT_IFACE}', timeout=20)",
    )
    mock.AddMethod(
        TEST_IFACE,
        "AgentDelete",
        "sa{sa{sv}}o",
        "",
        f"{agent}.DeleteSecrets(args[1], args[2], dbus_interface='{AGENT_IFACE}')",
    )


def as_networkmanager(method: str, *args: GLib.Variant) -> list[object]:
    """Have the mock call our agent; the list fills with the secrets or the error's D-Bus name."""
    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    result: list[object] = []

    def done(conn: Gio.DBusConnection, res: Gio.AsyncResult) -> None:
        try:
            result.append(conn.call_finish(res).unpack())
        except GLib.Error as err:
            result.append(Gio.dbus_error_get_remote_error(err) or err.message)

    params = GLib.Variant.new_tuple(GLib.Variant("s", bus.get_unique_name()), *args)
    bus.call(NM_BUS, NM_PATH, TEST_IFACE, method, params, None, Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, None, done)
    return result


def wait_for_keyring(keyring: pa.Keyring) -> bool:
    """gnome-keyring creates the login collection shortly after it starts."""

    def ready() -> bool:
        try:
            keyring.put("probe", "probe", "probe", "probe", "probe")
        except GLib.Error:
            return False
        keyring.clear("probe")
        return True

    return spin(ready, KEYRING_WAIT_S)


def secrets_flow(network: net.Network, asker: Asker, agent: Any, messages: list[str]) -> None:  # noqa: ANN401
    remote = next(c for c in network.client.get_connections() if c.get_id() == "HomeNet")
    give_update2(remote.get_path())
    keyring = pa.Keyring()
    report("the keyring is available", wait_for_keyring(keyring))
    as_dict = remote.to_dbus(NM.ConnectionSerializationFlags.ALL)
    path, setting = GLib.Variant("o", remote.get_path()), GLib.Variant("s", pa.WIFI_SECURITY)

    def get(flags: int) -> list[object]:
        return as_networkmanager("AgentGet", as_dict, path, setting, GLib.Variant("u", flags))

    report("the password agent registers", spin(agent.get_registered))
    quiet = get(0)
    spin(lambda: bool(quiet))
    report("unsaved and not allowed to ask: refused", quiet == ["org.freedesktop.NetworkManager.SecretAgent.NoSecrets"])
    report("nothing was asked", asker.asked == [])
    interactive = get(int(NM.SecretAgentGetSecretsFlags.ALLOW_INTERACTION))
    report("allowed to ask: the prompt appears", spin(lambda: bool(asker.asked)))
    asker.asked[0].on_answer(prompt.Answer({"psk": "correct horse"}, remember=True))
    report(
        "the answer reaches NetworkManager",
        spin(lambda: bool(interactive)) and interactive[0] == ({pa.WIFI_SECURITY: {"psk": "correct horse"}},),
    )
    report("the password is in the keyring", keyring.get(remote.get_uuid(), pa.WIFI_SECURITY, "psk") == "correct horse")
    owned = int(NM.SettingSecretFlags.AGENT_OWNED)

    def flags() -> int:
        return int(remote.get_setting_wireless_security().get_psk_flags())

    report("the connection says the agent keeps it", spin(lambda: flags() == owned))
    again = get(0)
    report(
        "next time it comes from the keyring",
        spin(lambda: bool(again))
        and again[0] == ({pa.WIFI_SECURITY: {"psk": "correct horse"}},)
        and len(asker.asked) == 1,
    )
    deleted = as_networkmanager("AgentDelete", as_dict, path)
    report(
        "deleting the connection forgets the password",
        spin(lambda: bool(deleted)) and keyring.get(remote.get_uuid(), pa.WIFI_SECURITY, "psk") is None,
    )
    report("nothing went wrong", messages == [])


def main() -> int:
    mock = mock_object()
    wifi = mock.AddWiFiDevice("wlan0", "wlan0", 100)
    mock.AddAccessPoint(wifi, "home", "HomeNet", "00:11:22:33:44:55", 2, 2437, 54000, 80, PSK)
    mock.AddWiFiConnection(wifi, "home_conn", "HomeNet", "wpa-psk")
    give_agent_manager()
    messages: list[str] = []
    opened: list[str] = []
    launching.open_target = opened.append  # type: ignore[assignment]  # the browser is not part of this test
    network = net.Network(Path(sys.argv[1]), on_done=messages.append)
    bluetooth = bt.Bluetooth(on_done=messages.append)
    asker = Asker()
    changes: list[int] = []
    services = connectivity.Connectivity(network, bluetooth, asker, lambda: changes.append(1), lambda: True)  # type: ignore[arg-type]
    report("the pairing agent registers", services.bluetooth_agent is not None)
    secrets_flow(network, asker, services.password_agent, messages)
    changes.clear()
    mock.SetConnectivity(PORTAL)
    report("a network change refreshes Settings", spin(lambda: bool(changes)))
    report("a login page opens the browser once", spin(lambda: opened == [net.PORTAL_PAGE]))
    changes.clear()
    network.set_wifi_enabled(False)
    report("later changes refresh again", spin(lambda: bool(changes)))
    report("but do not reopen the login page", opened == [net.PORTAL_PAGE])
    changes.clear()
    dbus.Interface(dbus.SystemBus().get_object("org.bluez", "/"), "org.bluez.Mock").AddAdapter("hci0", "laptop")
    report("a Bluetooth change refreshes Settings", spin(lambda: bool(changes)))
    without = connectivity.Connectivity(None, None, asker, lambda: None, lambda: True)  # type: ignore[arg-type]
    report(
        "without the services nothing is registered", (without.password_agent, without.bluetooth_agent) == (None, None)
    )
    return 0


sys.exit(main())
