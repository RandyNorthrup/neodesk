"""In-memory backends for page and UI tests (the real ones are tested against mocks), and GSettings kept on disk."""

from collections.abc import Sequence
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any

from gi.repository import Gio

from neodesk.compositor.hyprland_settings import HyprSettings
from neodesk.settings import controls as c
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.backends import network as net
from neodesk.settings.backends.interface import SCHEMA, Interface

HOME_UUID = "11111111-1111-4111-8111-111111111111"
VPN_UUID = "22222222-2222-4222-8222-222222222222"


@dataclass
class FakeNetwork:
    """Records what the page asks for; refuses what the real backend refuses."""

    calls: list[tuple[object, ...]] = field(default_factory=list)
    enabled: bool = True
    login_page: bool = False
    vpn_active: bool = False
    nearby: list[net.WifiNetwork] = field(default_factory=list)  # more networks in range than the usual four
    saved: dict[str, net.Details] = field(
        default_factory=lambda: {
            HOME_UUID: net.Details(True, "unknown", "", "", net.IpConfig("auto"), net.IpConfig("auto")),
        }
    )

    def wifi_enabled(self) -> bool:
        return self.enabled

    def set_wifi_enabled(self, enabled: bool) -> None:  # noqa: FBT001
        self.enabled = enabled

    def networks(self) -> list[net.WifiNetwork]:
        return [
            net.WifiNetwork("HomeNet", 80, secured=True, active=True, saved=True),
            net.WifiNetwork("Library", 70, secured=True, active=False, saved=True),
            net.WifiNetwork("Cafe Secure", 60, secured=True, active=False, saved=False),
            net.WifiNetwork("Cafe Free", 50, secured=False, active=False, saved=False),
            *self.nearby,
        ]

    def wired(self) -> list[tuple[str, str]]:
        return [("eth0", "Cable unplugged")]

    def vpns(self) -> list[net.Profile]:
        return [net.Profile(VPN_UUID, "Office", "vpn", self.vpn_active)]

    def portal(self) -> bool:
        return self.login_page

    def profiles(self) -> list[net.Profile]:
        return [net.Profile(HOME_UUID, "HomeNet", "802-11-wireless", active=True), *self.vpns()]

    def details(self, uuid: str) -> net.Details:
        return self.saved[uuid]

    def _change(self, uuid: str, **changes: object) -> None:
        self.saved[uuid] = replace(self.saved[uuid], **changes)  # type: ignore[arg-type]

    def set_ip(self, uuid: str, family: int, method: str, manual: net.ManualIp | None = None) -> None:
        self.calls.append(("set_ip", uuid, family, method, manual))
        self._change(uuid, **{f"ip{family}": net.IpConfig(method, manual)})

    def set_autoconnect(self, uuid: str, enabled: bool) -> None:  # noqa: FBT001
        self._change(uuid, autoconnect=enabled)

    def set_metered(self, uuid: str, value: str) -> None:
        self._change(uuid, metered=value)

    def set_mac_policy(self, uuid: str, policy: str) -> None:
        self._change(uuid, mac_policy=policy)

    def set_proxy(self, uuid: str, url: str) -> None:
        self._change(uuid, proxy=url)

    def import_vpn(self, path: str) -> str:
        self.calls.append(("import_vpn", path))
        return "Imported"

    def connect_wifi(self, ssid: str, password: str = "", *, hidden: bool = False) -> str:
        if password and len(password) < net.MIN_PSK:
            msg = "a Wi-Fi password has 8 to 63 characters"
            raise c.SettingError(msg)
        self.calls.append(("connect_wifi", ssid, password, hidden))
        return f"Connecting to {ssid}…"

    def forget(self, ssid: str) -> str:
        self.calls.append(("forget", ssid))
        return f"Forgetting {ssid}…"

    def toggle(self, uuid: str) -> str:
        self.calls.append(("toggle", uuid))
        self.vpn_active = not self.vpn_active
        return "Connecting Office…" if self.vpn_active else "Disconnecting Office…"


PHONE = "/org/bluez/hci0/dev_AA"
SPEAKER = "/org/bluez/hci0/dev_BB"
WATCH = "/org/bluez/hci0/dev_CC"


@dataclass
class FakeBluetooth:
    """Records what the page asks for."""

    calls: list[tuple[object, ...]] = field(default_factory=list)
    on: bool = True
    visible: bool = False
    alias: str = "laptop"
    looking: bool = False
    trusted: set[str] = field(default_factory=lambda: {SPEAKER})

    def powered(self) -> bool:
        return self.on

    def set_powered(self, on: bool) -> None:  # noqa: FBT001
        self.on = on

    def discoverable(self) -> bool:
        return self.visible

    def set_discoverable(self, on: bool) -> None:  # noqa: FBT001
        self.visible = on

    def name(self) -> str:
        return self.alias

    def set_name(self, alias: str) -> None:
        self.alias = alias

    def scanning(self) -> bool:
        return self.looking

    def scan(self, on: bool) -> None:  # noqa: FBT001
        self.looking = on

    def devices(self) -> list[bt.Device]:
        return [
            bt.Device(
                SPEAKER,
                "Speaker",
                "BB",
                paired=True,
                connected=True,
                trusted=SPEAKER in self.trusted,
                icon="audio-speakers",
                battery=80,
            ),
            bt.Device(
                PHONE,
                "Phone",
                "AA",
                paired=True,
                connected=False,
                trusted=PHONE in self.trusted,
                icon="phone",
                battery=None,
            ),
            bt.Device(WATCH, "Watch", "CC", paired=False, connected=False, trusted=False, icon="watch", battery=None),
        ]

    def _record(self, what: str, path: str, result: str) -> str:
        self.calls.append((what, path))
        return result

    def pair(self, path: str) -> str:
        return self._record("pair", path, "Pairing…")

    def connect(self, path: str) -> str:
        return self._record("connect", path, "Connecting…")

    def disconnect(self, path: str) -> str:
        return self._record("disconnect", path, "Disconnecting…")

    def forget(self, path: str) -> str:
        return self._record("forget", path, "Forgotten")

    def set_trusted(self, path: str, on: bool) -> None:  # noqa: FBT001
        (self.trusted.add if on else self.trusted.discard)(path)


def controls(sections: Sequence[c.Section]) -> dict[str, Any]:  # each test knows which kind of control it reads
    """A page's controls by label."""
    return {control.label: control for section in sections for control in section.controls}


class FakeEnv:
    """The environment part of NeoDesk's Hyprland settings (Date & time sets LC_TIME there)."""

    def __init__(self) -> None:
        self.settings = HyprSettings()

    def set_env(self, name: str, value: str) -> None:
        self.settings.env[name] = value


def keyfile_interface(path: Path) -> Interface:
    """GTK's interface settings kept in a file (dconf keeps them on disk the same way); a new one is a restart."""
    return Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.keyfile_settings_backend_new(str(path), "/", None)))


PIPEWIRE_DUMP = (Path(__file__).parent / "fixtures" / "pipewire" / "dump.json").read_text(encoding="utf-8")


class Recorder:
    """Stands in for the PipeWire tools: answers pw-dump from the fixture and records every other command."""

    def __init__(self, dump: str = PIPEWIRE_DUMP) -> None:
        self.dump = dump
        self.calls: list[list[str]] = []

    def __call__(self, args: Sequence[str]) -> str:
        if list(args) == ["pw-dump"]:
            return self.dump
        self.calls.append(list(args))
        return ""


class FakePower:
    """Power without a system bus; records what the page changes."""

    def __init__(self, *, battery: bool = True, charge_limit: int | None = 80) -> None:
        self.calls: list[tuple[str, ...]] = []
        self.has_battery, self.limit = battery, charge_limit
        self.active, self.awake = "balanced", False
        self.buttons = {
            "HandleLidSwitch": "suspend",
            "HandleLidSwitchExternalPower": "lock",
            "HandlePowerKey": "custom-thing",
            "HandleSuspendKey": "suspend",
        }

    def battery(self) -> object:
        from neodesk.settings.backends.power import Battery  # noqa: PLC0415 - keeps this module light

        return Battery(64.0, "On battery", 135, 91.0) if self.has_battery else None

    def profiles(self) -> list[str]:
        return ["power-saver", "balanced", "performance"]

    def profile(self) -> str:
        return self.active

    def set_profile(self, name: str) -> None:
        self.active = name

    def keeping_awake(self) -> bool:
        return self.awake

    def keep_awake(self, on: bool) -> None:  # noqa: FBT001
        self.awake = on

    def button(self, key: str) -> str:
        return self.buttons[key]

    def set_button(self, key: str, action: str) -> None:
        self.calls.append(("button", key, action))

    def critical_action(self) -> str:
        return "Auto"

    def set_critical_action(self, action: str) -> None:
        self.calls.append(("critical", action))

    def charge_limit(self) -> int | None:
        return self.limit

    def set_charge_limit(self, percent: int) -> None:
        self.calls.append(("charge", str(percent)))


class FakeFingerprints:
    """A reader with one saved finger; enrolment finishes at once."""

    def __init__(self) -> None:
        self.saved = ["right-index-finger"]
        self.cancelled = 0

    def enrolled(self) -> list[str]:
        return list(self.saved)

    def remove(self, finger: str) -> str:
        self.saved.remove(finger)
        return f"{finger} removed"

    def next_finger(self) -> str:
        return "left-index-finger"

    def enroll(self, finger: str, progress: object, done: object) -> None:
        progress("Touch the sensor again")  # type: ignore[operator]
        self.saved.append(finger)
        done(True, "Fingerprint saved")  # type: ignore[operator]

    def cancel_enroll(self, _path: str | None = None) -> None:
        self.cancelled += 1
