"""AC-NETWORK-1/2, AC-BLUETOOTH-1/2: the Network and Bluetooth pages offer the right action for each row.

They edit the chosen connection, and without the service they say so instead of failing.
"""

from pathlib import Path
from typing import Any

import pytest

from neodesk import connectivity, launching
from neodesk.settings import controls as c
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.backends import network as net
from neodesk.settings.pages import bluetooth as bluetooth_page
from neodesk.settings.pages import network as network_page
from tests.settings_fakes import HOME_UUID, PHONE, SPEAKER, VPN_UUID, WATCH, FakeBluetooth, FakeNetwork


def controls(spec: c.PageSpec) -> dict[str, Any]:
    return {control.label: control for s in [*spec.basic(), *spec.advanced()] for control in s.controls}


def rows(control: c.Rows) -> dict[str, c.Row]:
    return {row.title: row for row in control.rows()}


def actions(row: c.Row) -> dict[str, c.RowAction]:
    return {a.label: a for a in row.actions}


@pytest.fixture
def network() -> FakeNetwork:
    return FakeNetwork()


@pytest.fixture
def page(network: FakeNetwork) -> network_page.NetworkPage:
    return network_page.NetworkPage(network)  # type: ignore[arg-type]


def test_each_network_offers_what_fits_its_state(page: network_page.NetworkPage, network: FakeNetwork) -> None:
    found = rows(controls(page.spec())["Networks"])
    assert {t: (r.detail, list(actions(r))) for t, r in found.items()} == {
        "HomeNet": ("Connected", ["Forget"]),
        "Library": ("Saved · 70%", ["Connect", "Forget"]),
        "Cafe Secure": ("Secured · 60%", ["Connect"]),
        "Cafe Free": ("Open · 50%", ["Connect"]),
    }
    assert actions(found["HomeNet"])["Forget"].destructive
    secure = actions(found["Cafe Secure"])["Connect"]
    assert (secure.text_hint, secure.secret) == ("Password", True)
    assert actions(found["Cafe Free"])["Connect"].text_hint is None
    assert secure.run("correct horse") == "Connecting to Cafe Secure…"
    assert actions(found["Library"])["Connect"].run("ignored") == "Connecting to Library…"
    actions(found["Library"])["Forget"].run("")
    assert network.calls == [
        ("connect_wifi", "Cafe Secure", "correct horse", False),
        ("connect_wifi", "Library", "", False),
        ("forget", "Library"),
    ]


def test_wired_vpn_and_wifi_switch(page: network_page.NetworkPage, network: FakeNetwork) -> None:
    found = controls(page.spec())
    assert [(r.title, r.detail) for r in found["Wired connections"].rows()] == [("eth0", "Cable unplugged")]
    office = found["VPNs"].rows()[0]
    assert (office.detail, list(actions(office))) == ("Not connected", ["Connect"])
    assert actions(office)["Connect"].run("") == "Connecting Office…"
    assert network.calls == [("toggle", VPN_UUID)]
    assert list(actions(found["VPNs"].rows()[0])) == ["Disconnect"]
    found["Wi-Fi"].set(False)
    assert found["Wi-Fi"].get() is False


def test_login_page_button_opens_the_test_page(
    page: network_page.NetworkPage, network: FakeNetwork, monkeypatch: pytest.MonkeyPatch
) -> None:
    opened: list[str] = []
    monkeypatch.setattr(launching, "open_target", opened.append)
    button = controls(page.spec())["Open the Wi-Fi login page"]
    assert "No login page detected" in button.run()
    network.login_page = True
    assert button.run() == "Opened the login page"
    assert opened == [net.PORTAL_PAGE, net.PORTAL_PAGE]


def test_advanced_needs_a_connection_chosen_first(page: network_page.NetworkPage) -> None:
    found = controls(page.spec())
    assert found["Connection to change"].options()[0] == ("", "Choose a connection")
    assert found["IPv4"].get() == "auto"
    assert found["Fixed IPv4 address"].get() == ""
    with pytest.raises(c.SettingError, match="choose a connection first"):
        found["Join automatically"].set(False)


def test_editing_the_chosen_connection(page: network_page.NetworkPage, network: FakeNetwork) -> None:
    found = controls(page.spec())

    def last_call() -> tuple[object, ...]:  # a function, so each check reads the list afresh
        return network.calls[-1]

    assert (HOME_UUID, "HomeNet") in found["Connection to change"].options()
    found["Connection to change"].set(HOME_UUID)
    found["Fixed IPv4 address"].set("192.168.1.20/24, 192.168.1.1, 1.1.1.1, 9.9.9.9")
    assert last_call() == (
        "set_ip",
        HOME_UUID,
        4,
        "manual",
        net.ManualIp("192.168.1.20/24", "192.168.1.1", "1.1.1.1 9.9.9.9"),
    )
    assert found["IPv4"].get() == "manual"
    assert found["Fixed IPv4 address"].get() == "192.168.1.20/24, 192.168.1.1, 1.1.1.1, 9.9.9.9"
    found["Fixed IPv4 address"].set("  ")
    assert last_call() == ("set_ip", HOME_UUID, 4, "auto", None)
    with pytest.raises(c.SettingError, match="type the fixed address below"):
        found["IPv6"].set("manual")
    found["IPv6"].set("disabled")
    assert found["IPv6"].get() == "disabled"
    found["Fixed IPv6 address"].set("2001:db8::20/64")
    assert last_call() == ("set_ip", HOME_UUID, 6, "manual", net.ManualIp("2001:db8::20/64", "", ""))
    for label, value in (("Metered", "yes"), ("Wi-Fi hardware address", "random")):
        assert value in dict(found[label].options())
        found[label].set(value)
        assert found[label].get() == value
    found["Join automatically"].set(False)
    assert found["Join automatically"].get() is False
    found["Proxy configuration URL"].set("http://proxy.example/p.pac")
    assert found["Proxy configuration URL"].get() == "http://proxy.example/p.pac"


def test_hidden_network_and_vpn_import(page: network_page.NetworkPage, network: FakeNetwork) -> None:
    found = controls(page.spec())
    join = actions(found["Join it"].rows()[0])["Join"]
    with pytest.raises(c.SettingError, match="hidden network's name first"):
        join.run("password1")
    found["Hidden network name"].set("  Attic  ")
    assert found["Join it"].rows()[0].title == "Attic"
    assert join.run("password1") == "Connecting to Attic…"
    assert network.calls[-1] == ("connect_wifi", "Attic", "password1", True)
    found["Import a VPN file"].set("")
    found["Import a VPN file"].set("~/office.ovpn")
    assert [call for call in network.calls if call[0] == "import_vpn"] == [("import_vpn", "~/office.ovpn")]


def test_fixed_address_text_round_trips() -> None:
    manual = net.ManualIp("10.0.0.2/8", "10.0.0.1", "1.1.1.1 8.8.8.8")
    assert network_page.parse_fixed(network_page.format_fixed(manual)) == manual
    assert network_page.parse_fixed("10.0.0.2/8") == net.ManualIp("10.0.0.2/8", "", "")
    assert network_page.format_fixed(None) == ""


@pytest.mark.parametrize(
    ("make", "message"),
    [
        (lambda: network_page.NetworkPage(None), network_page.SERVICE_MISSING),
        (lambda: bluetooth_page.BluetoothPage(None), bluetooth_page.SERVICE_MISSING),
    ],
)
def test_without_the_service_the_page_says_so(make: Any, message: str) -> None:  # noqa: ANN401
    page = make()
    spec = page.spec()
    assert [s.title for s in spec.basic()] == ["Not available"]
    assert spec.basic()[0].controls[0].get() == message
    assert list(spec.advanced()) == []
    with pytest.raises(c.SettingError, match=message.split(" (", maxsplit=1)[0]):
        _ = page.service


@pytest.fixture
def bluetooth() -> FakeBluetooth:
    return FakeBluetooth()


def test_each_device_offers_what_fits_its_state(bluetooth: FakeBluetooth) -> None:
    found = controls(bluetooth_page.BluetoothPage(bluetooth).spec())  # type: ignore[arg-type]
    devices = rows(found["Devices"])
    assert {t: (r.detail, list(actions(r))) for t, r in devices.items()} == {
        "Speaker": ("Connected · battery 80%", ["Disconnect", "Forget"]),
        "Phone": ("Paired", ["Connect", "Forget"]),
        "Watch": ("Nearby", ["Pair"]),
    }
    assert devices["Speaker"].icon == "audio-speakers-symbolic"
    assert actions(devices["Phone"])["Forget"].destructive
    for title, label in (("Speaker", "Disconnect"), ("Phone", "Connect"), ("Watch", "Pair"), ("Phone", "Forget")):
        actions(devices[title])[label].run("")
    assert bluetooth.calls == [("disconnect", SPEAKER), ("connect", PHONE), ("pair", WATCH), ("forget", PHONE)]


def test_bluetooth_switches_name_and_scanning(bluetooth: FakeBluetooth) -> None:
    found = controls(bluetooth_page.BluetoothPage(bluetooth).spec())  # type: ignore[arg-type]
    found["Bluetooth"].set(False)
    found["Visible to other devices"].set(True)
    found["Bluetooth name"].set("desk")
    assert (bluetooth.on, bluetooth.visible, bluetooth.alias) == (False, True, "desk")
    assert "Looking for devices" in found["Look for devices"].run()
    assert bluetooth.looking
    assert found["Look for devices"].run() == "Stopped looking"
    assert not bluetooth.looking


def test_trust_is_toggled_per_paired_device(bluetooth: FakeBluetooth) -> None:
    found = controls(bluetooth_page.BluetoothPage(bluetooth).spec())  # type: ignore[arg-type]
    trust = rows(found["Paired devices"])
    assert set(trust) == {"Speaker", "Phone"}  # nearby devices cannot be trusted yet
    assert (trust["Speaker"].detail, list(actions(trust["Speaker"]))) == ("Connects automatically", ["Don't trust"])
    assert actions(trust["Phone"])["Trust"].run("") == "Trusted"
    assert actions(trust["Speaker"])["Don't trust"].run("") == "No longer trusted"
    assert bluetooth.trusted == {PHONE}


def test_a_browser_that_cannot_start_is_reported(
    page: network_page.NetworkPage, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Defect fixed: the OSError of a missing systemd-run escaped the login page button."""

    def broken(_target: str) -> None:
        msg = "Failed to execute child process “systemd-run” (No such file or directory)"
        raise OSError(msg)

    monkeypatch.setattr(launching, "open_target", broken)
    with pytest.raises(c.SettingError, match=r"^the login page could not be opened: Failed to execute"):
        controls(page.spec())["Open the Wi-Fi login page"].run()


ASKER: Any = object()  # without NetworkManager or BlueZ no agent asks anything


class PortalNetwork:
    """What Connectivity reads of the network: the portal and where messages go."""

    def __init__(self) -> None:
        self.messages: list[str] = []

    def portal(self) -> bool:
        return True

    def on_done(self, message: str) -> None:
        self.messages.append(message)


def services(open_login_pages: Any, changes: list[int]) -> connectivity.Connectivity:  # noqa: ANN401
    found = connectivity.Connectivity(None, None, ASKER, lambda: changes.append(1), open_login_pages)
    found.network = PortalNetwork()  # type: ignore[assignment]
    return found


def test_an_unreadable_config_still_refreshes_settings(monkeypatch: pytest.MonkeyPatch) -> None:
    """Defect fixed: a config that could not be read raised in the refresh, so Settings never refreshed."""
    opened: list[str] = []
    monkeypatch.setattr(launching, "open_target", opened.append)
    changes: list[int] = []

    def unreadable() -> bool:
        msg = "config.toml: unknown key"
        raise c.SettingError(msg)

    services(unreadable, changes)._refresh()  # the timeout's callback
    assert (changes, opened) == ([1], [])


def test_a_login_page_that_cannot_open_is_reported_and_settings_refreshes(monkeypatch: pytest.MonkeyPatch) -> None:
    def broken(_target: str) -> None:
        msg = "no browser"
        raise OSError(msg)

    monkeypatch.setattr(launching, "open_target", broken)
    changes: list[int] = []
    found = services(lambda: True, changes)
    found._refresh()  # the timeout's callback
    assert changes == [1]
    assert found.network.messages == ["the login page could not be opened: no browser"]  # type: ignore[union-attr]


class Client:
    """Records the signals Connectivity connects."""

    def __init__(self) -> None:
        self.handlers: dict[str, list[Any]] = {}

    def connect(self, signal: str, handler: Any) -> None:  # noqa: ANN401
        self.handlers.setdefault(signal, []).append(handler)


def test_a_wifi_adapter_added_later_is_followed() -> None:
    """Defect fixed: only the Wi-Fi adapters present at start had their access points followed."""
    found = connectivity.Connectivity(None, None, ASKER, lambda: None, lambda: False)
    client = Client()
    network = type("Network", (), {"client": client, "wifi_devices": lambda _self: []})()
    found._watch_networkmanager(network)  # what the constructor runs with a network
    plugged = net.NM.DeviceWifi()
    scheduled: list[int] = []
    found._schedule = lambda: scheduled.append(1)  # type: ignore[method-assign]
    for handler in client.handlers["device-added"]:
        handler(client, plugged)
    assert scheduled == [1]  # the new device itself
    plugged.emit("access-point-added", net.NM.AccessPoint())
    assert scheduled == [1, 1]  # and a network it finds
    wired = net.NM.DeviceEthernet()
    found._watch_device(wired)  # only Wi-Fi adapters have access points
    assert not net.is_wifi(wired)


@pytest.mark.parametrize(
    ("manual", "refused"),
    [
        (net.ManualIp("2001:db8::2/64", "fe80::1%eth0"), "ipv6.gateway: gateway is invalid"),
        (
            net.ManualIp("2001:db8::2/64", "", "2001:db8::53 fe80::1%eth0"),
            'ipv6.dns: 2. DNS server address is invalid: "fe80::1%eth0" is not a valid IP address or a supported URI',
        ),
    ],
)
def test_libnm_refuses_a_gateway_or_server_with_a_zone(tmp_path: Path, manual: net.ManualIp, refused: str) -> None:
    """What the native page reproduces of libnm's checks (an address's zone is dropped, as ipaddress drops it)."""
    connection = net.NM.SimpleConnection.new()
    base = net.NM.SettingConnection.new()
    base.set_property("id", "Wired")
    base.set_property("uuid", HOME_UUID)
    base.set_property("type", "802-3-ethernet")
    connection.add_setting(base)
    connection.add_setting(net.NM.SettingWired.new())
    client = type("Client", (), {"get_connection_by_uuid": lambda _self, _uuid: connection})()
    with pytest.raises(c.SettingError, match=f"^NetworkManager would not accept that: {refused}$"):
        net.Network(tmp_path, client).set_ip(HOME_UUID, 6, "manual", manual)


@pytest.mark.parametrize("typed", ["\uff11\uff12\uff13\uff14\uff15\uff16", "12³456", "1234567", "", "12a456"])
def test_a_pairing_code_is_six_ascii_digits(typed: str) -> None:
    """Defect fixed: other Unicode digits passed isdigit() (a superscript then failed int() with its own words)."""
    with pytest.raises(ValueError, match=r"^the code is the 6 digits shown on the device$"):
        bt.passkey(typed)
    assert bt.passkey(" 000042 ") == 42


def test_a_hung_nmcli_is_reported(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Defect fixed: an nmcli that never answered escaped as subprocess.TimeoutExpired."""
    nmcli = tmp_path / "bin" / "nmcli"
    nmcli.parent.mkdir()
    nmcli.write_text("#!/bin/sh\nexec /usr/bin/sleep 30\n", encoding="utf-8")
    nmcli.chmod(0o755)
    (tmp_path / "office.ovpn").write_text("client\n", encoding="utf-8")
    monkeypatch.setenv("PATH", str(nmcli.parent))
    monkeypatch.setattr(net, "IMPORT_TIMEOUT_S", 0.2)
    backend = net.Network(tmp_path, object())
    with pytest.raises(c.SettingError, match=r"^the VPN was not imported: nmcli did not answer$"):
        backend.import_vpn("~/office.ovpn")
