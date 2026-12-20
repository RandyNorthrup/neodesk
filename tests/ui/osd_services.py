# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The services the key OSD talks to, as mocks: a backlight tree, logind that writes it, an MPRIS player.

Nothing here reaches the computer's own lights, sound or players: the lights are files in a scratch folder (logind's
SetBrightness writes them, as the real one writes sysfs) and the buses are the test's private ones.
"""

import os
import subprocess
from pathlib import Path

import dbus
from dbusmock import DBusTestCase

SCREEN, KEYBOARD = ("backlight", "acpi_video0"), ("leds", "apple::kbd_backlight")  # the MacBook's names
SCREEN_TOP, KEYBOARD_TOP = 80, 512  # its ranges
LOGIND, SESSION = "org.freedesktop.login1", "/org/freedesktop/login1/session/auto"
SESSION_IFACE = "org.freedesktop.login1.Session"
MOCK_IFACE = "org.freedesktop.DBus.Mock"
PLAYER_NAME = "org.mpris.MediaPlayer2.neodesktest"
PLAYER_PATH = "/org/mpris/MediaPlayer2"
PLAYER_IFACE, ROOT_IFACE = "org.mpris.MediaPlayer2.Player", "org.mpris.MediaPlayer2"
TEST_UID = 1000
# PlayPause flips the status; Next and Previous change the track. Each reports it with PropertiesChanged, as players do.
PLAY_PAUSE = (
    'now = self.Get("org.mpris.MediaPlayer2.Player", "PlaybackStatus")\n'
    'self.UpdateProperties("org.mpris.MediaPlayer2.Player", '
    '{"PlaybackStatus": "Paused" if now == "Playing" else "Playing"})'
)
TRACK = (
    'self.UpdateProperties("org.mpris.MediaPlayer2.Player", {{"Metadata": dbus.Dictionary('
    '{{"xesam:title": "{title}", "xesam:artist": dbus.Array(["Test Artist"], signature="s")}}, signature="sv")}})'
)


def light_tree(root: Path, screen: int, keyboard: int) -> Path:
    """Backlight folders as sysfs has them (``root``/backlight/acpi_video0 …) at the given raw levels."""
    for (subsystem, device), top, level in ((SCREEN, SCREEN_TOP, screen), (KEYBOARD, KEYBOARD_TOP, keyboard)):
        folder = root / subsystem / device
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "max_brightness").write_text(f"{top}\n", encoding="utf-8")
        (folder / "brightness").write_text(f"{level}\n", encoding="utf-8")
    return root


def level(root: Path, light: tuple[str, str]) -> int:
    """A light's raw level in the tree."""
    return int((root / light[0] / light[1] / "brightness").read_text(encoding="utf-8"))


def start_logind(root: Path) -> subprocess.Popen[bytes]:
    """Logind on the private system bus, whose session's SetBrightness writes the tree under ``root``."""
    server: subprocess.Popen[bytes] = DBusTestCase.spawn_server_template("logind", {}, stdout=subprocess.DEVNULL)[0]
    bus = dbus.bus.BusConnection(os.environ["DBUS_SYSTEM_BUS_ADDRESS"])
    manager = dbus.Interface(bus.get_object(LOGIND, "/org/freedesktop/login1"), MOCK_IFACE)
    manager.AddSession("auto", "seat0", dbus.UInt32(TEST_UID), "tester", True)
    session = dbus.Interface(bus.get_object(LOGIND, SESSION), MOCK_IFACE)
    session.AddMethod(
        SESSION_IFACE,
        "SetBrightness",
        "ssu",
        "",
        f'open(f"{root}/{{args[0]}}/{{args[1]}}/brightness", "w").write(f"{{args[2]}}\\n")',
    )
    return server


def brightness_calls() -> list[tuple[str, str, int]]:
    """Every SetBrightness logind was asked for, in order."""
    session = dbus.Interface(
        dbus.bus.BusConnection(os.environ["DBUS_SYSTEM_BUS_ADDRESS"]).get_object(LOGIND, SESSION), MOCK_IFACE
    )
    return [(str(a[0]), str(a[1]), int(a[2])) for _t, a in session.GetMethodCalls("SetBrightness")]


def start_player(status: str = "Playing", title: str = "First song") -> subprocess.Popen[bytes]:
    """An MPRIS player on the private session bus ("Test Player", by Test Artist)."""
    server: subprocess.Popen[bytes] = DBusTestCase.spawn_server(
        PLAYER_NAME, PLAYER_PATH, PLAYER_IFACE, stdout=subprocess.DEVNULL
    )
    player = dbus.Interface(
        dbus.bus.BusConnection(os.environ["DBUS_SESSION_BUS_ADDRESS"]).get_object(PLAYER_NAME, PLAYER_PATH), MOCK_IFACE
    )
    player.AddProperties(ROOT_IFACE, {"Identity": "Test Player"})
    player.AddProperties(
        PLAYER_IFACE,
        {
            "PlaybackStatus": status,
            "Metadata": dbus.Dictionary(
                {"xesam:title": title, "xesam:artist": dbus.Array(["Test Artist"], signature="s")}, signature="sv"
            ),
        },
    )
    player.AddMethods(
        PLAYER_IFACE,
        [
            ("PlayPause", "", "", PLAY_PAUSE),
            ("Next", "", "", TRACK.format(title="Second song")),
            ("Previous", "", "", TRACK.format(title="First song")),
        ],
    )
    return server


def player_status() -> str:
    """The mock player's PlaybackStatus."""
    proxy = dbus.bus.BusConnection(os.environ["DBUS_SESSION_BUS_ADDRESS"]).get_object(PLAYER_NAME, PLAYER_PATH)
    return str(dbus.Interface(proxy, "org.freedesktop.DBus.Properties").Get(PLAYER_IFACE, "PlaybackStatus"))
