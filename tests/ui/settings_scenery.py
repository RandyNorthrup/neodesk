# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The world Settings sees in the outside-in tests: mocked system services, stand-in tools and a prepared home.

The Python warm host (the reference) and the native desktop process are each started in the same scenery, so a
page shows the same things in both and their pictures can be compared pixel for pixel; the scenarios then act on
Settings from outside (requests, the accessibility tree, simulated input) and read what reached the services, the
tools and the files.

* A private system bus with python-dbusmock's NetworkManager (a Wi-Fi adapter with four networks in range, one
  connected; a wired adapter; a VPN), BlueZ (an adapter, a paired and connected device, a paired one and a nearby
  one), UPower (a discharging battery), power-profiles-daemon, logind, timedated and a hostnamed.
* Stand-ins first on ``PATH`` for every tool Settings runs that changes something or reads the session: PipeWire's
  (``pw-dump`` answers from ``tests/fixtures/pipewire/dump.json``), mako's, ``systemctl``, ``pkill``, ``hyprctl``
  (Hyprland's answers from ``tests/fixtures/hyprland``) and ``nmcli``. Each records how it was called.
* A stand-in Hyprland socket (``tests/ui/fake_hyprland.py``) for the desktop process's own compositor reading.
* For the pictures (``tests/ui/settings_goldens.py``), its own copies of the machine's settings and lights that
  Settings reads (``system_files``, bound over the machine's by ``tests/ui/private_system.py``), and its locale.
* In the home: a ``hyprland.lua`` with a few bindings (NeoDesk writes its settings only beside an existing one) and
  mako's configuration.

Nothing here reaches the owner's session: the bus, the tools and the home are the test's own, and every helper
action (``pkexec``) is left out of the scenarios.
"""

import contextlib
import json
import os
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any

import dbus
from dbusmock import DBusTestCase

from tests.ui.fake_hyprland import SIGNATURE, FakeHyprland

if TYPE_CHECKING:
    from collections.abc import Iterator

    from tests.ui.harness import Session

FIXTURES = Path(__file__).parents[1] / "fixtures"
PIPEWIRE_DUMP = FIXTURES / "pipewire" / "dump.json"
MONITORS = FIXTURES / "hyprland" / "monitors-laptop.json"
LAPTOP_AND_ACER = FIXTURES / "hyprland" / "monitors-laptop-acer.json"  # the owner's two screens
MOCK_IFACE = "org.freedesktop.DBus.Mock"
NM_BUS, NM_PATH = "org.freedesktop.NetworkManager", "/org/freedesktop/NetworkManager"
BLUEZ = "org.bluez"
HOSTNAMED, HOSTNAMED_PATH = "org.freedesktop.hostname1", "/org/freedesktop/hostname1"
TIMEDATE, TIMEDATE_PATH = "org.freedesktop.timedate1", "/org/freedesktop/timedate1"
UPOWER, UPOWER_PATH = "org.freedesktop.UPower", "/org/freedesktop/UPower"
DEVICE_ACTIVATED, DEVICE_UNAVAILABLE = 100, 20
INFRASTRUCTURE = 2
PSK = 0x100  # NM_802_11_AP_SEC_KEY_MGMT_PSK
ACTIVATED = 2  # NM_ACTIVE_CONNECTION_STATE_ACTIVATED
BATTERY_SECONDS = 8100  # 2 h 15 min left
RECORDING_S = 1_000_001  # the stand-in recorder sleeps this long: a process to look for
TIMEZONES = ["America/New_York", "Europe/Berlin", "Etc/UTC"]
USER_LUA = """hl.monitor({ output = "" })
hl.bind("SUPER + Return", hl.dsp.exec_cmd("kitty"))
hl.bind("SUPER + B", hl.dsp.exec_cmd("firefox"))
hl.bind("SUPER + left", hl.dsp.focus({ direction = "l" }))
"""
MAKO = "font=Inter 11\nanchor=top-right\ndefault-timeout=5000\n\n[urgency=high]\nborder-color=#e8737c\n"
MAKO_HISTORY = json.dumps(
    [
        {"app_name": "Calendar", "summary": "Standup in 5 minutes"},
        {"app_name": "Mail", "summary": "2 new messages"},
    ]
)
# PipeWire and mako as the tools change them: wpctl's mutes and makoctl's modes are kept, and read back, in files
# beside the record (Settings reads back what it set, as from the real services).
WPCTL = 'if [ "$1" = set-mute ]; then printf "%s %s\\n" "$2" "$3" >> "$NEODESK_TEST_TOOLS/muted"; fi\n'
PW_DUMP = (  # in single quotes on the stand-in's command line: no single quotes inside
    "import json, os, sys\n"
    "dump = json.load(open(sys.argv[1]))\n"
    'state = os.path.join(os.environ["NEODESK_TEST_TOOLS"], "muted")\n'
    "muted = dict(line.split() for line in open(state)) if os.path.exists(state) else {}\n"
    "for node in dump:\n"
    '    info = node.get("info") if isinstance(node, dict) else None\n'
    '    params = info.get("params") if isinstance(info, dict) else None\n'
    '    for props in (params.get("Props") or []) if isinstance(params, dict) else []:\n'
    '        if isinstance(props, dict) and str(node.get("id")) in muted and "mute" in props:\n'
    '            props["mute"] = muted[str(node["id"])] == "1"\n'
    "print(json.dumps(dump))\n"
)
MAKOCTL = (
    'modes="$NEODESK_TEST_TOOLS/modes"\n'
    'case "$1 $2" in\n'
    '  "mode -a") printf "%s\\n" "$3" >> "$modes" ;;\n'
    '  "mode -r") if [ -f "$modes" ]; then grep -vx -- "$3" "$modes" > "$modes.new"; mv "$modes.new" "$modes"; fi ;;\n'
    '  "mode ") printf \'default\\n\'; if [ -f "$modes" ]; then cat "$modes"; fi ;;\n'
    "  history*) printf '%s' 'HISTORY' ;;\n"
    "esac\n"
)
# Each stand-in tool appends its arguments (one line per call, NUL-separated) to $NEODESK_TEST_TOOLS/<name>.
RECORD = (
    'mkdir -p "$NEODESK_TEST_TOOLS"; printf "%s\\0" "$@" >> "$NEODESK_TEST_TOOLS/{name}"; '
    'printf "\\n" >> "$NEODESK_TEST_TOOLS/{name}"\n'
)


def _tool(name: str, then: str = "exit 0\n") -> str:
    return "#!/bin/sh\n" + RECORD.format(name=name) + then


def programs(monitors_file: Path = MONITORS) -> dict[str, str]:
    """The stand-in tools, by name (scripts put first on the process's PATH)."""
    monitors = monitors_file.read_text(encoding="utf-8").replace("'", "'\\''")
    hyprctl = (
        'case "$*" in\n'
        f"  '-j monitors all') printf '%s' '{monitors}' ;;\n"
        '  \'-j getoption\'*) printf \'{"option": "x", "set": false}\' ;;\n'
        "  *) printf 'ok' ;;\n"
        "esac\n"
    )
    return {
        "pw-dump": _tool("pw-dump", f"exec /usr/bin/python3 -I -c '{PW_DUMP}' '{PIPEWIRE_DUMP}'\n"),
        "wpctl": _tool("wpctl", WPCTL),
        "pactl": _tool("pactl", 'if [ "$1" = subscribe ]; then exec sleep infinity; fi\n'),
        "pw-record": _tool("pw-record", f"exec sleep {RECORDING_S}\n"),
        "makoctl": _tool("makoctl", MAKOCTL.replace("HISTORY", MAKO_HISTORY)),
        "systemctl": _tool("systemctl"),
        "pkill": _tool("pkill", "exit 1\n"),  # nothing of the session's runs here
        "hyprctl": _tool("hyprctl", hyprctl),
        "nmcli": _tool("nmcli"),
        "lpstat": _tool("lpstat", "exit 0\n"),
        "lpinfo": _tool("lpinfo", "exit 0\n"),
        "checkupdates": _tool("checkupdates", "exit 2\n"),
        "pacman": _tool("pacman", "exit 1\n"),
        "flatpak": _tool("flatpak", "exit 1\n"),
        "fwupdmgr": _tool("fwupdmgr", "exit 1\n"),
        "curl": _tool("curl", "exit 1\n"),
    }


def calls(tools: Path, name: str) -> list[list[str]]:
    """Every call of the stand-in tool ``name``, as argument lists."""
    path = tools / name
    if not path.exists():
        return []
    return [line.split("\0")[:-1] for line in path.read_text(encoding="utf-8").splitlines() if line]


# The machine's own settings and lights Settings reads (tests/ui/private_system.py), as the owner's MacBook has them
# (2026-12-02), where the goldens were taken: logind's power key and lid actions, UPower's critical action, the
# wrong-password lockout, the time servers, one screen backlight and a keyboard backlight. CI's runners have other
# settings and no lights.
LOGIND = """[Login]
HandleLidSwitch=suspend
HandleLidSwitchExternalPower=suspend
HandleLidSwitchDocked=ignore
HandlePowerKey=ignore
HandlePowerKeyLongPress=poweroff
HoldoffTimeoutSec=0
"""
UPOWER_CONF = """[UPower]
PercentageCritical=5.0
TimeCritical=300
AllowRiskyCriticalPowerAction=false
CriticalPowerAction=Auto
"""
FAILLOCK = "deny = 10\n"
TIMESYNCD = "[Time]\n"
USERS_DB_TEXT = "root:x:0:0:root:/root:/bin/bash\nalice:x:1000:1000:Alice,,,:/home/alice:/bin/bash\n"
GROUP = "wheel:x:998:alice\nusers:x:984:alice\n"
LIGHTS = {"backlight/acpi_video0": (60, 100), "leds/apple::kbd_backlight": (128, 255)}  # (brightness, maximum)
# Drop-in and installed data folders: where the machine has one, an empty one is shown in its place.
DROP_INS = (
    "/etc/systemd/logind.conf.d",
    "/etc/UPower/UPower.conf.d",
    "/etc/systemd/timesyncd.conf.d",
    "/etc/systemd/resolved.conf.d",
    "/etc/firewalld",
    "/etc/neodesk",
    "/usr/share/backgrounds/neodesk",
    "/sys/class/power_supply",
)
LOCALE = "en_US.UTF-8"  # the owner's: a 12-hour clock
# Settings lists the generated locales with `localectl list-locales`, which refuses to run where systemd is not process
# 1 (a CI container): the scenery's own says the one locale generated, as the owner's machine has it.
LOCALECTL = f"""#!/bin/sh
[ "$1" = list-locales ] && echo {LOCALE} && exit 0
echo "the test's localectl answers list-locales only" >&2
exit 1
"""


def system_files(folder: Path) -> dict[str, Path]:
    """The scenery's own copies of the machine's files Settings reads, made in ``folder``: machine path → copy."""
    files = {
        "/etc/hostname": "neodesk\n",
        "/etc/systemd/logind.conf": LOGIND,
        "/etc/UPower/UPower.conf": UPOWER_CONF,
        "/etc/security/faillock.conf": FAILLOCK,
        "/etc/systemd/timesyncd.conf": TIMESYNCD,
        "/etc/passwd": USERS_DB_TEXT,
        "/etc/group": GROUP,
        "/etc/pacman.conf": "[options]\n",
        "/usr/bin/localectl": LOCALECTL,
    }
    binds: dict[str, Path] = {}
    for target, text in files.items():
        copy = folder / target.lstrip("/")
        copy.parent.mkdir(parents=True, exist_ok=True)
        copy.write_text(text, encoding="utf-8")
        if text.startswith("#!"):
            copy.chmod(0o755)
        binds[target] = copy
    for target in DROP_INS:
        if Path(target).is_dir():
            empty = folder / target.lstrip("/")
            empty.mkdir(parents=True, exist_ok=True)
            binds[target] = empty
    for light, (level, top) in LIGHTS.items():
        device = folder / "sys" / light
        device.mkdir(parents=True)
        (device / "brightness").write_text(f"{level}\n", encoding="utf-8")
        (device / "actual_brightness").write_text(f"{level}\n", encoding="utf-8")
        (device / "max_brightness").write_text(f"{top}\n", encoding="utf-8")
    for kind in {light.split("/")[0] for light in LIGHTS}:
        binds[f"/sys/class/{kind}"] = folder / "sys" / kind
    return binds


def prepare_home(home: Path) -> None:
    """The files Settings reads in the user's home."""
    (home / ".config" / "hypr").mkdir(parents=True, exist_ok=True)
    (home / ".config" / "hypr" / "hyprland.lua").write_text(USER_LUA, encoding="utf-8")
    (home / ".config" / "mako").mkdir(parents=True, exist_ok=True)
    (home / ".config" / "mako" / "config").write_text(MAKO, encoding="utf-8")


AGENT_MANAGER = "org.freedesktop.NetworkManager.AgentManager"
AGENT_MANAGER_PATH = "/org/freedesktop/NetworkManager/AgentManager"


def _object(address: str, name: str, path: str, interface: str = MOCK_IFACE) -> Any:  # noqa: ANN401 - dbus-python
    return dbus.Interface(dbus.bus.BusConnection(address).get_object(name, path), interface)


def _network(address: str) -> None:
    nm = _object(address, NM_BUS, NM_PATH)
    wifi = nm.AddWiFiDevice("wlan0", "wlan0", DEVICE_ACTIVATED)
    home = nm.AddAccessPoint(wifi, "home", "HomeNet", "02:00:00:00:00:01", INFRASTRUCTURE, 2437, 54000, 80, PSK)
    nm.AddAccessPoint(wifi, "library", "Library", "02:00:00:00:00:02", INFRASTRUCTURE, 2412, 54000, 70, PSK)
    nm.AddAccessPoint(wifi, "secure", "Cafe Secure", "02:00:00:00:00:03", INFRASTRUCTURE, 5180, 54000, 60, PSK)
    nm.AddAccessPoint(wifi, "free", "Cafe Free", "02:00:00:00:00:04", INFRASTRUCTURE, 2462, 54000, 50, 0)
    connection = nm.AddWiFiConnection(wifi, "home_conn", "HomeNet", "wpa-psk")
    nm.AddWiFiConnection(wifi, "library_conn", "Library", "wpa-psk")
    nm.AddActiveConnection([wifi], connection, home, "home_active", ACTIVATED)
    _object(address, NM_BUS, wifi).AddProperty(
        "org.freedesktop.NetworkManager.Device.Wireless", "ActiveAccessPoint", dbus.ObjectPath(home)
    )
    nm.AddEthernetDevice("eth0", "eth0", DEVICE_UNAVAILABLE)
    # NetworkManager's agent manager (dbusmock's template has none), so that a registration is recorded. This one is
    # run by the user, not root: libnm's password agent does not register with it, and neither must the native one.
    nm.AddObject(
        AGENT_MANAGER_PATH,
        AGENT_MANAGER,
        dbus.Dictionary({}, signature="sv"),
        [("Register", "s", "", ""), ("RegisterWithCapabilities", "su", "", ""), ("Unregister", "", "", "")],
    )
    settings = _object(address, NM_BUS, f"{NM_PATH}/Settings", "org.freedesktop.NetworkManager.Settings")
    settings.AddConnection(
        dbus.Dictionary(
            {
                "connection": dbus.Dictionary(
                    {"id": "Office", "uuid": "22222222-2222-4222-8222-222222222222", "type": "vpn"}, signature="sv"
                ),
                "vpn": dbus.Dictionary({"service-type": "org.freedesktop.NetworkManager.openvpn"}, signature="sv"),
            },
            signature="sa{sv}",
        )
    )


def _bluetooth(address: str) -> None:
    bluez = _object(address, BLUEZ, "/", "org.bluez.Mock")
    bluez.AddAdapter("hci0", "Laptop")
    for mac, alias in (("11:22:33:44:55:01", "Headphones"), ("11:22:33:44:55:02", "Keyboard")):
        bluez.AddDevice("hci0", mac, alias)
        bluez.PairDevice("hci0", mac)
    bluez.ConnectDevice("hci0", "11:22:33:44:55:01")
    bluez.AddDevice("hci0", "11:22:33:44:55:03", "Speaker")


def _power(address: str) -> None:
    upower = _object(address, UPOWER, UPOWER_PATH)
    battery = upower.AddDischargingBattery("BAT0", "Battery", 64.0, BATTERY_SECONDS)
    upower.SetupDisplayDevice(2, 2, 64.0, 32.0, 50.0, 8.0, BATTERY_SECONDS, 0, True, "battery-good-symbolic", 1)
    _object(address, UPOWER, battery).AddProperty("org.freedesktop.UPower.Device", "Capacity", dbus.Double(91.0))


def _hostnamed(address: str) -> None:
    hostnamed = _object(address, HOSTNAMED, HOSTNAMED_PATH)
    hostnamed.AddProperties(
        HOSTNAMED,
        dbus.Dictionary({"Hostname": "laptop", "StaticHostname": "laptop", "PrettyHostname": "Laptop"}, signature="sv"),
    )
    setting = f"self.Set('{HOSTNAMED}', '{{}}', args[0])"
    hostnamed.AddMethods(
        HOSTNAMED,
        [
            ("SetPrettyHostname", "sb", "", setting.format("PrettyHostname")),
            ("SetStaticHostname", "sb", "", setting.format("StaticHostname")),
        ],
    )


@dataclass
class Scenery:
    """What a scenario reads and changes outside the process under test."""

    bus: str  # the private system bus's address
    tools: Path  # where the stand-in tools record their calls
    sysfs: Path  # deterministic synthetic sysfs input tree so UI goldens never depend on host hardware
    monitors: Path = MONITORS  # what Hyprland says its monitors are (hyprctl and the socket)
    hyprland: FakeHyprland | None = None

    def prepare(self, session: Session) -> None:
        """Put the stand-in Hyprland socket in ``session``'s runtime folder (before the process starts)."""
        self.hyprland = FakeHyprland(session.runtime_dir, lambda request: _hyprland_answer(request, self.monitors))

    def env(self) -> dict[str, str]:
        """What the process under test runs with (with ``programs()`` first on its PATH)."""
        return {
            "DBUS_SYSTEM_BUS_ADDRESS": self.bus,
            "NEODESK_TEST_TOOLS": str(self.tools),
            "NEODESK_DEVICES_SYSFS_ROOT": str(self.sysfs),
            "HYPRLAND_INSTANCE_SIGNATURE": SIGNATURE,
            "GSETTINGS_BACKEND": "memory",
            "LANG": LOCALE,  # not the machine's (a CI runner has none)
        }

    def mock(self, name: str, path: str) -> Any:  # noqa: ANN401 - dbus-python is untyped
        """A mocked service's control interface."""
        return _object(self.bus, name, path)

    def add_access_point(self, ap_name: str, ssid: str, strength: int) -> None:
        """Add a Wi-Fi access point to the mocked adapter so NetworkManager emits AccessPointAdded."""
        nm = _object(self.bus, NM_BUS, NM_PATH)
        wifi = f"{NM_PATH}/Devices/wlan0"
        nm.AddAccessPoint(wifi, ap_name, ssid, "02:00:00:00:00:09", INFRASTRUCTURE, 2437, 54000, strength, 0)

    def add_vpn(self, name: str, uuid: str) -> None:
        """Add a VPN profile to the mocked NetworkManager Settings service."""
        settings = _object(self.bus, NM_BUS, f"{NM_PATH}/Settings", "org.freedesktop.NetworkManager.Settings")
        settings.AddConnection(
            dbus.Dictionary(
                {
                    "connection": dbus.Dictionary({"id": name, "uuid": uuid, "type": "vpn"}, signature="sv"),
                    "vpn": dbus.Dictionary({"service-type": "org.freedesktop.NetworkManager.openvpn"}, signature="sv"),
                },
                signature="sa{sv}",
            )
        )


def _hyprland_answer(request: str, monitors: Path) -> bytes:
    if request == "j/monitors all" or request.startswith("j/monitors"):
        return monitors.read_bytes()
    return b"[]" if request.startswith("j/") else b"ok"


def _synthetic_input_sysfs(root: Path) -> Path:
    """Create a deterministic sysfs `/class/input` tree (Mouse + Trackpad + Keyboard) for hermetic UI tests."""
    sysfs = root / "sysfs"
    devices = (
        (
            "event0",
            "USB Optical Mouse",
            "0003",
            "046d",
            "c077",
            {"ev": "17", "rel": "903", "key": "70000 0 0 0 0", "abs": "0"},
            "0",
        ),
        (
            "event1",
            "Built-in Trackpad",
            "0018",
            "0000",
            "0000",
            {"ev": "b", "abs": "260800000000003", "key": "e520 10000 0 0 0 0", "rel": "0"},
            "5",
        ),
        (
            "event2",
            "Standard Keyboard",
            "0011",
            "0000",
            "0000",
            {"ev": "120013", "key": "10000000", "abs": "0", "rel": "0"},
            "0",
        ),
    )
    for ev_name, name, bustype, vid, pid, caps, props in devices:
        dev = sysfs / "class" / "input" / ev_name / "device"
        (dev / "capabilities").mkdir(parents=True, exist_ok=True)
        (dev / "id").mkdir(parents=True, exist_ok=True)
        (dev / "name").write_text(f"{name}\n", encoding="utf-8")
        (dev / "properties").write_text(f"{props}\n", encoding="utf-8")
        (dev / "id" / "bustype").write_text(f"{bustype}\n", encoding="utf-8")
        (dev / "id" / "vendor").write_text(f"{vid}\n", encoding="utf-8")
        (dev / "id" / "product").write_text(f"{pid}\n", encoding="utf-8")
        for cap_name, mask in caps.items():
            (dev / "capabilities" / cap_name).write_text(f"{mask}\n", encoding="utf-8")
    return sysfs


@contextlib.contextmanager
def scenery(tmp_path: Path, monitors: Path = MONITORS) -> Iterator[Scenery]:
    """Start the mocked services (``Scenery.prepare`` adds the Hyprland socket once the session is there)."""
    previous = os.environ.get("DBUS_SYSTEM_BUS_ADDRESS")
    DBusTestCase.start_system_bus()
    address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    servers: list[subprocess.Popen[bytes]] = []
    found: Scenery | None = None
    try:
        for template, parameters in (
            ("networkmanager", {}),
            ("bluez5", {}),
            ("upower", {"OnBattery": True}),
            ("upower_power_profiles_daemon", {}),
            ("logind", {}),
            ("timedated", {"Timezone": "Europe/Berlin"}),
        ):
            servers.append(DBusTestCase.spawn_server_template(template, parameters, stdout=subprocess.DEVNULL)[0])
        servers.append(
            DBusTestCase.spawn_server(HOSTNAMED, HOSTNAMED_PATH, HOSTNAMED, system_bus=True, stdout=subprocess.DEVNULL)
        )
        _network(address)
        _bluetooth(address)
        _power(address)
        _hostnamed(address)
        timedate = _object(address, TIMEDATE, TIMEDATE_PATH)
        timedate.AddMethod(TIMEDATE, "ListTimezones", "", "as", f"ret = {TIMEZONES!r}")
        tools = tmp_path / "tool-calls"
        tools.mkdir()
        sysfs = _synthetic_input_sysfs(tmp_path)
        found = Scenery(address, tools, sysfs, monitors)
        yield found
    finally:
        if found is not None and found.hyprland is not None:
            found.hyprland.close()
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()
        if previous is None:
            os.environ.pop("DBUS_SYSTEM_BUS_ADDRESS", None)
        else:
            os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = previous
