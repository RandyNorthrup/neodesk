"""Runs the Network backend against a mocked NetworkManager (DBUS_SYSTEM_BUS_ADDRESS points at it).

Prints one result per line for tests/integration/test_backend_network.py. argv[1] is a scratch home folder.
"""

import sys
from collections.abc import Callable
from pathlib import Path

import dbus

from neodesk.settings import controls
from neodesk.settings.backends import network as net
from tests.integration.nm_mock import NM_BUS, PORTAL, PSK, give_update2, mock_object, report, spin


def refused(action: Callable[[], object], expected: str) -> bool:
    """Whether ``action`` is refused with a message containing ``expected``."""
    try:
        action()
    except controls.SettingError as err:
        return expected in str(err)
    return False


def reading_and_joining(backend: net.Network, messages: list[str]) -> None:
    spin(lambda: len(backend.networks()) == 2)
    networks = backend.networks()
    strongest = [(n.ssid, n.strength) for n in networks]
    print(f"one entry per network, strongest access point: {strongest == [('HomeNet', 80), ('Cafe Free', 60)]}")
    flags = (networks[0].saved, networks[0].secured, networks[1].secured)
    print(f"saved and secured flags: {flags == (True, True, False)}")
    print(f"wired adapter listed: {backend.wired()[0][0] == 'eth0'}")
    print(f"wifi switch reads the state: {backend.wifi_enabled()}")
    backend.set_wifi_enabled(False)
    print(f"wifi switch turns it off: {spin(lambda: not backend.wifi_enabled())}")
    backend.set_wifi_enabled(True)
    spin(backend.wifi_enabled)
    print(f"connecting a saved network uses it: {backend.connect_wifi('HomeNet') == 'Connecting to HomeNet…'}")
    print(f"the result is reported: {spin(lambda: bool(messages))}")
    report("a long name is refused", refused(lambda: backend.connect_wifi("x" * 40), "1 to 32 bytes"))
    report("an empty name is refused", refused(lambda: backend.connect_wifi(""), "1 to 32 bytes"))
    report("a short password is refused", refused(lambda: backend.connect_wifi("Cafe Free", "short"), "8 to 63"))
    before = len(backend.profiles())
    backend.connect_wifi("Cafe Free")
    print(f"a new network is added: {spin(lambda: len(backend.profiles()) == before + 1)}")
    messages.clear()
    backend.connect_wifi("Cafe Free", "a new password")
    replaced = spin(lambda: "Connected" in messages)
    names = [p.name for p in backend.profiles()]
    report("a new password replaces the saved network", replaced and names.count("Cafe Free") == 1)


def editing(backend: net.Network, uuid: str, messages: list[str]) -> None:
    """Valid changes are saved (and only then shown); refused ones never reach NetworkManager."""
    give_update2(backend.connection(uuid).get_path())

    def shown() -> net.Details:  # re-read after NetworkManager reports the save
        return backend.details(uuid)

    fixed = net.IpConfig("manual", net.ManualIp("192.168.7.20/24", "192.168.7.1", "1.1.1.1 9.9.9.9"))

    messages.clear()
    backend.set_ip(uuid, 4, "manual", net.ManualIp("192.168.7.20/24", "192.168.7.1", "1.1.1.1, 9.9.9.9"))
    report("a fixed address is saved", spin(lambda: shown().ip4 == fixed))
    report("saving is reported", spin(lambda: "Saved" in messages))
    backend.set_ip(uuid, 4, "auto")
    report("back to automatic drops the address and gateway", spin(lambda: shown().ip4 == net.IpConfig("auto")))
    other_family = net.ManualIp("192.168.7.20/24", "2001:db8::1")
    other_dns = net.ManualIp("2001:db8::5/64", "", "1.1.1.1")
    for label, action, expected in (
        ("a gateway of the other family", lambda: backend.set_ip(uuid, 4, "manual", other_family), "not an IPv4"),
        ("a DNS server of the other family", lambda: backend.set_ip(uuid, 6, "manual", other_dns), "not an IPv6"),
        ("a bad address", lambda: backend.set_ip(uuid, 4, "manual", net.ManualIp("nope")), "not a valid address"),
        ("manual without an address", lambda: backend.set_ip(uuid, 4, "manual"), "needs the address"),
        ("an unknown method", lambda: backend.set_ip(uuid, 4, "dhcp-please"), "must be one of"),
        ("a bad metered value", lambda: backend.set_metered(uuid, "sometimes"), "metered must be one of"),
        ("a bad hardware address policy", lambda: backend.set_mac_policy(uuid, "sometimes"), "must be one of"),
        ("a non-web proxy address", lambda: backend.set_proxy(uuid, "file:///etc/passwd"), "http://"),
        ("a vanished connection", lambda: backend.details("00000000-0000-0000-0000-000000000000"), "no longer exists"),
    ):
        report(f"{label} is refused", refused(action, expected))
    backend.set_autoconnect(uuid, False)
    report("auto-join off is saved", spin(lambda: not shown().autoconnect))
    backend.set_metered(uuid, "yes")
    report("metered is saved", spin(lambda: shown().metered == "yes"))
    backend.set_mac_policy(uuid, "random")
    report("a random hardware address is saved", spin(lambda: shown().mac_policy == "random"))
    backend.set_mac_policy(uuid, "")
    report("the default hardware address is restored", spin(lambda: shown().mac_policy == ""))
    backend.set_proxy(uuid, "http://proxy.example/proxy.pac")
    report("a proxy is saved", spin(lambda: shown().proxy == "http://proxy.example/proxy.pac"))
    backend.set_proxy(uuid, "")
    report("the proxy is removed", spin(lambda: shown().proxy == ""))
    to_disk = int(net.NM.SettingsUpdate2Flags.TO_DISK)
    saves = [call for call in mock_object(backend.connection(uuid).get_path()).GetCalls() if call[1] == "Update2"]
    report(
        "every edit is saved to disk, so it survives a restart",
        len(saves) >= 8 and all(int(c[2][1]) == to_disk for c in saves),
    )


def vpns_and_portal(backend: net.Network, home: Path) -> None:
    settings = dbus.Interface(
        dbus.SystemBus().get_object(NM_BUS, "/org/freedesktop/NetworkManager/Settings"),
        "org.freedesktop.NetworkManager.Settings",
    )
    settings.AddConnection(
        dbus.Dictionary(
            {
                "connection": dbus.Dictionary({"id": "Office", "type": "vpn"}, signature="sv"),
                "vpn": dbus.Dictionary({"service-type": "org.freedesktop.NetworkManager.openvpn"}, signature="sv"),
            },
            signature="sa{sv}",
        )
    )
    print(f"a VPN is listed: {spin(lambda: [v.name for v in backend.vpns()] == ['Office'])}")
    office = backend.vpns()[0]
    print(f"connecting a VPN starts: {backend.toggle(office.uuid) == 'Connecting Office…'}")
    print(f"the VPN is active: {spin(lambda: backend.vpns()[0].active)}")
    print(f"disconnecting it starts: {backend.toggle(office.uuid) == 'Disconnecting Office…'}")
    print(f"the VPN is inactive: {spin(lambda: not backend.vpns()[0].active)}")

    def settings_now() -> list[str]:
        return sorted(x.get_name() for x in backend.connection(office.uuid).get_settings())

    before = settings_now()
    shown = backend.details(office.uuid)
    print(f"reading changes nothing: {settings_now() == before and shown.ip6.method in {'auto', 'ignore', 'disabled'}}")
    report(
        "a VPN setting is not a Wi-Fi setting",
        refused(lambda: backend.set_mac_policy(office.uuid, "random"), "only Wi-Fi"),
    )
    (home / "notes.txt").write_text("not a VPN", encoding="utf-8")
    report(
        "a file that is not a VPN is refused", refused(lambda: backend.import_vpn("~/notes.txt"), "choose an existing")
    )
    report("a missing file is refused", refused(lambda: backend.import_vpn("~/missing.ovpn"), "choose an existing"))
    report("a relative path is refused", refused(lambda: backend.import_vpn("office.ovpn"), "must be absolute"))
    print(f"no login page on a full connection: {not backend.portal()}")
    mock_object("/org/freedesktop/NetworkManager").SetConnectivity(PORTAL)
    print(f"a login page is detected: {spin(backend.portal)}")


def main() -> int:
    mock = mock_object("/org/freedesktop/NetworkManager")
    wifi = mock.AddWiFiDevice("wlan0", "wlan0", 100)
    mock.AddAccessPoint(wifi, "home", "HomeNet", "00:11:22:33:44:55", 2, 2437, 54000, 80, PSK)
    mock.AddAccessPoint(wifi, "home_weak", "HomeNet", "00:11:22:33:44:56", 2, 2437, 54000, 20, PSK)
    mock.AddAccessPoint(wifi, "cafe", "Cafe Free", "00:11:22:33:44:57", 2, 2412, 54000, 60, 0)
    mock.AddWiFiConnection(wifi, "home_conn", "HomeNet", "wpa-psk")
    mock.AddEthernetDevice("eth0", "eth0", 100)
    messages: list[str] = []
    home = Path(sys.argv[1])
    backend = net.Network(home, on_done=messages.append)
    reading_and_joining(backend, messages)
    home_profile = next(p for p in backend.profiles() if p.name == "HomeNet")  # the mock names it after the SSID
    editing(backend, home_profile.uuid, messages)
    vpns_and_portal(backend, home)
    print(f"forgetting starts: {backend.forget('HomeNet') == 'Forgetting HomeNet…'}")
    print(f"forgotten: {spin(lambda: not any(n.saved for n in backend.networks() if n.ssid == 'HomeNet'))}")
    report("forgetting an unknown network is refused", refused(lambda: backend.forget("Nowhere"), "not saved"))
    return 0


sys.exit(main())
