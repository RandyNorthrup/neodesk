# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native bar's tray menu, pixel goldens, and shared D-Bus mock fixtures."""

import os
import subprocess
from collections.abc import Iterator
from pathlib import Path

import dbus
import gi
import pytest
from dbusmock import DBusTestCase

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf  # noqa: E402 - must follow gi.require_version

from tests.images import load_png  # noqa: E402
from tests.neodesk import paths  # noqa: E402
from tests.ui import native_bar  # noqa: E402

pytestmark = pytest.mark.ui

GOLDEN = Path(__file__).resolve().parents[1] / "golden" / "bar" / "bar.png"
NATIVE_GOLDEN = GOLDEN.with_name("bar-icons.png")
ICON_GOLDENS = GOLDEN.parent / "icons"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"
NOISE = 2  # cairo rounding between runs


@pytest.mark.parametrize("implementation", ["native"])
def test_the_tray_menu_is_waybars_gtk3_menu(xdg_env: paths.XdgDirs, tmp_path: Path, implementation: str) -> None:
    """Native tray menu scenario (crates/neodesk-bar/examples/tray_menu_scenario.rs)."""
    _ = implementation
    said = native_bar.run([str(native_bar.example("tray_menu_scenario"))], tmp_path, {"HOME": str(xdg_env.home)})
    assert said == [
        "the menu is GTK 3's size for this layout: True",
        "its items sit where GTK 3 put them: True",
        "the separator is a 1 px line across the menu: True",
        "labels start after the toggle space: True",
        "an icon shows before its label: True",
        "a submenu's arrow ends the item: True",
        "nothing is selected when the menu opens: True",
        "Down selects the first item: True",
        "the next Down skips the separator and the disabled item: True",
        "Up wraps around to the last item: True",
        "Right opens the submenu: True",
        "and the app is told it opened: True",
        "its first item is selected: True",
        "its item stays selected in the menu: True",
        "Left closes the submenu: True",
        "and the app is told it closed: True",
        "Enter chooses the selected item: True",
        "and choosing closes the menu: True",
        "a disabled item cannot be chosen: True",
        "Esc closes the menu without choosing: True",
        "a check item is a checkbox menu item for screen readers: True",
        "the pointer over an item selects it: True",
        "a disabled item under the pointer selects nothing: True",
        "leaving before the delay opens no submenu and drops the selection: True",
        "resting on an item with a submenu opens it after GTK 3's delay: True",
        "leaving keeps an open submenu's item selected: True",
        "moving onto a separator closes the submenu and selects nothing: True",
    ]


def test_the_native_bar_looks_as_reviewed(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """The native bar (crates/neodesk-bar) at 2x, with its status icons (docs/native/bar-icons.md), as reviewed."""
    shot = tmp_path / "bar.png"
    native_bar.run(
        [str(native_bar.look()), "bar", str(shot)], tmp_path, {"HOME": str(xdg_env.home)}, native_bar.scale_2x
    )
    if UPDATE:
        NATIVE_GOLDEN.write_bytes(shot.read_bytes())
    seen, reviewed = load_png(shot), load_png(NATIVE_GOLDEN)
    assert seen is not None
    assert reviewed is not None
    assert (seen.get_width(), seen.get_height()) == (reviewed.get_width(), reviewed.get_height())
    assert _differing(seen, reviewed) == 0


@pytest.mark.parametrize("scale", [1, 2])
def test_the_native_status_icons_look_as_reviewed(xdg_env: paths.XdgDirs, tmp_path: Path, scale: int) -> None:
    """AC-BAR-ICONS: every status icon state in every theme, at 1x and 2x, as reviewed."""
    folder = tmp_path / "icons"
    folder.mkdir()
    before = native_bar.scale_2x if scale == 2 else None  # the owner's scale
    native_bar.run([str(native_bar.look()), "icons", str(folder)], tmp_path, {"HOME": str(xdg_env.home)}, before)
    goldens = ICON_GOLDENS / f"{scale}x"
    if UPDATE:
        goldens.mkdir(parents=True, exist_ok=True)
        for sheet in folder.iterdir():
            (goldens / sheet.name).write_bytes(sheet.read_bytes())
    assert sorted(p.name for p in folder.iterdir()) == sorted(p.name for p in goldens.iterdir())
    differing = {}
    for reviewed_path in sorted(goldens.iterdir()):
        seen = load_png(folder / reviewed_path.name)
        reviewed = load_png(reviewed_path)
        assert seen is not None
        assert reviewed is not None
        assert (seen.get_width(), seen.get_height()) == (reviewed.get_width(), reviewed.get_height())
        differing[reviewed_path.stem] = _differing(seen, reviewed)
    assert {theme: count for theme, count in differing.items() if count} == {}


def _differing(a: GdkPixbuf.Pixbuf, b: GdkPixbuf.Pixbuf) -> int:
    """Pixels where a channel differs by more than NOISE (the sizes must match)."""
    pa, pb = a.get_pixels(), b.get_pixels()
    stride_a, stride_b, ca, cb = a.get_rowstride(), b.get_rowstride(), a.get_n_channels(), b.get_n_channels()
    width, count = a.get_width(), 0
    for y in range(a.get_height()):
        ra, rb = pa[y * stride_a : y * stride_a + width * ca], pb[y * stride_b : y * stride_b + width * cb]
        for x in range(width):
            ia, ib = x * ca, x * cb
            if max(abs(ra[ia + c] - rb[ib + c]) for c in range(3)) > NOISE:
                count += 1
    return count


@pytest.fixture
def mocked_bluez(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """A mocked BlueZ and notification service on private buses."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    env = {
        "DBUS_SYSTEM_BUS_ADDRESS": os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
        "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
    }
    servers = [
        DBusTestCase.spawn_server_template("bluez5", {}, stdout=subprocess.DEVNULL)[0],
        DBusTestCase.spawn_server_template("notification_daemon", {}, stdout=subprocess.DEVNULL)[0],
    ]
    bluez_mock = dbus.Interface(
        dbus.bus.BusConnection(env["DBUS_SYSTEM_BUS_ADDRESS"]).get_object("org.bluez", "/"), "org.bluez.Mock"
    )
    bluez_mock.AddAdapter("hci0", "laptop")
    dbus.Interface(
        dbus.bus.BusConnection(env["DBUS_SYSTEM_BUS_ADDRESS"]).get_object("org.bluez", "/org/bluez/hci0"),
        "org.bluez.Adapter1",
    ).SetDiscoveryFilter(dbus.Dictionary({}, signature="sv"))
    bluez_mock.AddDevice("hci0", "AA:BB:CC:DD:EE:01", "Randy's Headphones")
    bluez_mock.PairDevice("hci0", "AA:BB:CC:DD:EE:01")
    bluez_mock.AddDevice("hci0", "AA:BB:CC:DD:EE:02", "Desk Speaker")
    try:
        yield env
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


@pytest.fixture
def mocked_nm(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """A mocked NetworkManager and notification service on private buses (the scenario adds its devices)."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    env = {
        "DBUS_SYSTEM_BUS_ADDRESS": os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
        "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
    }
    servers = [
        DBusTestCase.spawn_server_template("networkmanager", {}, stdout=subprocess.DEVNULL)[0],
        DBusTestCase.spawn_server_template("notification_daemon", {}, stdout=subprocess.DEVNULL)[0],
    ]
    try:
        yield env
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


@pytest.fixture
def mocked_timedate(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """A mocked timedated on a private system bus (Los Angeles, automatic time on and synced)."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    env = {"DBUS_SYSTEM_BUS_ADDRESS": os.environ["DBUS_SYSTEM_BUS_ADDRESS"]}
    server = DBusTestCase.spawn_server_template(
        "timedated", {"Timezone": "America/Los_Angeles"}, stdout=subprocess.DEVNULL
    )[0]
    try:
        yield env
    finally:
        server.terminate()
        server.wait()
        DBusTestCase.tearDownClass()
