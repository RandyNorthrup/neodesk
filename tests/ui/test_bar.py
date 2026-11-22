"""NeoDesk's bar in a real compositor: the owner's Waybar recreated, with its flyout commands and thumbnails."""

import os
import shutil
import subprocess
import sys
import time
from collections.abc import Iterator
from pathlib import Path

import dbus
import gi
import pytest
from dbusmock import DBusTestCase

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf  # noqa: E402 - must follow gi.require_version

from neodesk import config, paths  # noqa: E402
from neodesk.theme import model  # noqa: E402
from tests.ui import native_bar  # noqa: E402
from tests.ui.harness import headless_sway  # noqa: E402
from tests.ui.test_dock import run  # noqa: E402
from tests.ui.test_harness import _pixel  # noqa: E402
from tests.ui.test_uikit import accessible_tree, unreachable  # noqa: E402

START_S = 15.0
HERE = Path(__file__).parent
BAR_LEFT_EDGE = (0xB7, 0x6E, 0x79)

pytestmark = pytest.mark.ui


def test_bar_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    assert run("bar_behaviour.py", tmp_path, env) == [
        "the bar spans the output, 30 px tall: True",
        "the bar reserves its height: True",
        "the items say what Waybar said: True",
        "the active workspace is highlighted: True",
        "clicking the clock runs its command: True",
        "the command is told where the item is: True",
        "a right click runs the right-click command, an unset click nothing: True",
        "clicking a workspace button shows that workspace: True",
        "no preview before the hover wait: True",
        "moving on the button restarts the wait: True",
        "the preview shows after resting on the button: True",
        "the preview is the thumbnail at 320 px: True",
        "hovering refreshes the picture: True",
        "it hangs 4 px under the bar, slid to stay on screen: True",
        "leaving the button hides it: True",
        "the next button's preview shows at once while browsing: True",
        "a click hides the preview: True",
        "new workspaces get buttons: True",
        "an empty tray takes no room: True",
        "a tray item shows its icon: True",
        "at Waybar's 16 px: True",
        "a tooltip change keeps the icon as it is: True",
        "a passive item is hidden: True",
        "no item tooltip before the hover wait: True",
        "resting on the network item shows its text, as Waybar did: True",
        "in the tooltip's glass: True",
        "it hangs 4 px under the bar, within 32 px of the pointer: True",
        "moving on the item keeps it: True",
        "leaving the item hides it: True",
        "the next item's tooltip shows at once while browsing: True",
        "a tooltip that is up follows its item's state: True",
        "a long text wraps at GTK 3's 70 characters: True",
        "a click hides the tooltip: True",
        "the battery's tooltip is Waybar's estimate: True",
        "slid to the monitor's edge, as GTK 3 slid it: True",
        "the clock and Bluetooth have no tooltip, as in Waybar: True",
    ]


def test_bars_follow_monitors_and_sources(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}  # the script imports tests.unit
    assert run("bars_behaviour.py", tmp_path, env) == [
        "one bar per monitor: True",
        "the bar draws text as Waybar's GTK 3 did: True",
        "the rest of the process keeps GTK 4's text rendering: True",
        "the workspaces come from Hyprland: True",
        "without Bluetooth or NetworkManager the items say so: True",
        "a workspace switch moves the highlight: True",
        "a registered tray item appears on the bar: True",
        "a right click opens the item's menu under it: True",
        "the app was told the menu is about to show: True",
        "the menu has the tray menus' own style: True",
        "its items are GTK 3's 26 px: True",
        "the menu is drawn in GTK 3's RoseGold colours: True",
        "with its rose separator: True",
        "it hangs from the pointer, flipped to its left as GTK 3 flipped it: True",
        "the selected item has GTK 3's rose highlight: True",
        "choosing a menu entry tells the app: True",
        "and closes the menu: True",
        "the items refresh when their sources change: True",
        "a new monitor gets its own bar, named for its output: True",
        "an unplugged monitor's bar goes: True",
    ]


@pytest.mark.parametrize("implementation", ["python", "native"])
def test_the_tray_menu_is_waybars_gtk3_menu(xdg_env: paths.XdgDirs, tmp_path: Path, implementation: str) -> None:
    """tray_menu_behaviour.py, and its native counterpart (crates/neodesk-bar/examples/tray_menu_scenario.rs)."""
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}  # the script imports tests.unit
    if implementation == "native":
        said = native_bar.run([str(native_bar.example("tray_menu_scenario"))], tmp_path, {"HOME": str(xdg_env.home)})
    else:
        said = run("tray_menu_behaviour.py", tmp_path, env)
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


def test_neodesk_bar_runs_on_its_own(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """``neodesk bar`` shows the bar in a process of its own, with no system services, and stops on SIGTERM."""
    config.write(config.with_value(config.load(xdg_env.config_file), "bar", "enabled", value=True), xdg_env.config_file)
    grim = shutil.which("grim")
    assert grim
    nowhere = f"unix:path={tmp_path / 'no-bus'}"  # no NetworkManager, BlueZ or tray apps: the user's are not used
    with headless_sway(tmp_path) as session:
        env = session.env | {
            "HOME": str(xdg_env.home),
            "DBUS_SYSTEM_BUS_ADDRESS": nowhere,
            "DBUS_SESSION_BUS_ADDRESS": nowhere,
        }
        proc = subprocess.Popen([sys.executable, "-m", "neodesk.cli", "bar"], env=env)
        try:
            deadline = time.monotonic() + START_S
            top = (0, 0, 0)
            while top != BAR_LEFT_EDGE and time.monotonic() < deadline:
                time.sleep(0.2)
                shot = subprocess.run([grim, "-t", "ppm", "-"], env=env, capture_output=True, check=True).stdout  # noqa: S603
                top = _pixel(shot, 1, 1)
        finally:
            proc.terminate()
            status = proc.wait(timeout=10)
    assert top == BAR_LEFT_EDGE  # the gradient's first colour, #b76e79
    assert status == 0


GOLDEN = Path(__file__).parents[1] / "golden" / "bar" / "bar.png"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"
NOISE = 8  # largest per-channel difference that is rendering noise (the gradient), out of 255


def test_the_bar_looks_as_reviewed(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """The bar at 2x against the reviewed picture.

    The golden was checked against the owner's Waybar on their screen on 2026-11-20: identical, pixel for pixel
    (largest difference 4/255). Regenerate after an intended change with NEODESK_UPDATE_GOLDEN=1, and review it.
    """
    shot = tmp_path / "bar.png"
    assert run("bar_look.py", tmp_path, {"HOME": str(xdg_env.home), "NEODESK_TEST_SHOT": str(shot)}) == []
    if UPDATE:
        GOLDEN.parent.mkdir(parents=True, exist_ok=True)
        GOLDEN.write_bytes(shot.read_bytes())
    seen, reviewed = GdkPixbuf.Pixbuf.new_from_file(str(shot)), GdkPixbuf.Pixbuf.new_from_file(str(GOLDEN))
    assert seen is not None
    assert reviewed is not None
    assert (seen.get_width(), seen.get_height()) == (reviewed.get_width(), reviewed.get_height())
    assert _differing(seen, reviewed) == 0


NATIVE_GOLDEN = GOLDEN.with_name("bar-icons.png")
ICON_GOLDENS = GOLDEN.parent / "icons"


def test_the_native_bar_looks_as_reviewed(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """The native bar (crates/neodesk-bar) at 2x, with its status icons (docs/native/bar-icons.md), as reviewed.

    It matched the Python bar's golden (bar.png, Waybar's) pixel for pixel until the owner's icons replaced the
    text of four items; everything else on it is unchanged. Regenerate with NEODESK_UPDATE_GOLDEN=1, and review it.
    """
    shot = tmp_path / "bar.png"
    native_bar.run(
        [str(native_bar.look()), "bar", str(shot)], tmp_path, {"HOME": str(xdg_env.home)}, native_bar.scale_2x
    )
    if UPDATE:
        NATIVE_GOLDEN.write_bytes(shot.read_bytes())
    seen, reviewed = GdkPixbuf.Pixbuf.new_from_file(str(shot)), GdkPixbuf.Pixbuf.new_from_file(str(NATIVE_GOLDEN))
    assert seen is not None
    assert reviewed is not None
    assert (seen.get_width(), seen.get_height()) == (reviewed.get_width(), reviewed.get_height())
    assert _differing(seen, reviewed) == 0


@pytest.mark.parametrize("scale", [1, 2])
def test_the_native_status_icons_look_as_reviewed(xdg_env: paths.XdgDirs, tmp_path: Path, scale: int) -> None:
    """AC-BAR-ICONS: every status icon state in every theme, at 1x and 2x, as reviewed.

    A sheet per theme, a row per state (crates/neodesk-bar/examples/look.rs ``icon_states``). Regenerate with
    NEODESK_UPDATE_GOLDEN=1, and review every sheet.
    """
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
        seen = GdkPixbuf.Pixbuf.new_from_file(str(folder / reviewed_path.name))
        reviewed = GdkPixbuf.Pixbuf.new_from_file(str(reviewed_path))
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
        if ca == cb and pa[y * stride_a : y * stride_a + width * ca] == pb[y * stride_b : y * stride_b + width * cb]:
            continue  # an identical row (most of a whole-output picture): no pixel to look at
        for x in range(width):
            i, j = y * stride_a + x * ca, y * stride_b + x * cb
            if max(abs(pa[i + k] - pb[j + k]) for k in range(3)) > NOISE:
                count += 1
    return count


def test_the_sound_flyout(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """The built-in sound flyout against a private PipeWire (no real device is opened)."""
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    assert run("sound_behaviour.py", tmp_path, env) == [
        "the flyout opens under its item: True",
        "outputs, inputs and actions are listed: True",
        "it starts on the current output: True",
        "the sliders show the defaults' volumes: True",
        "nothing in it is GTK's blue: sliders, focus and selection use the theme: True",
        "typing filters the rows: True",
        "choosing a row closes the flyout: True",
        "and makes that output the default: True",
        "dragging the output slider sets its volume: True",
        "at once: True",
        "an open flyout follows changes made elsewhere: True",
        "Esc closes it: True",
        "and it stops following the devices: True",
        "a click anywhere else closes it: True",
        "the volume item opens the built-in flyout: True",
        "the battery item opens the built-in power flyout: True",
        "a configured command takes its place: True",
        "new settings apply to the bar at once: True",
    ]


@pytest.fixture
def mocked_bluez(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """A mocked BlueZ and notification service on private buses.

    BlueZ has an adapter, a paired headset and a speaker nearby. Nothing reaches the real adapter or the owner's
    notifications.
    """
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
    # dbusmock's StartDiscovery reads a DiscoveryFilter that its AddAdapter never sets (real BlueZ has no such need):
    # without one it fails after setting Discovering and before announcing it.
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


def test_the_bluetooth_flyout(xdg_env: paths.XdgDirs, tmp_path: Path, mocked_bluez: dict[str, str]) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"} | mocked_bluez
    assert run("bluetooth_behaviour.py", tmp_path, env) == [
        "paired and nearby devices are listed: True",
        "it scans while open: True",
        "a device found while it is open appears: True",
        "choosing a paired device connects it: True",
        "and says so: True",
        "closing stops the scan: True",
        "choosing a nearby device pairs and connects it: True",
        "each step is told: True",
        "forget a device opens the list of paired devices: True",
        "choosing one forgets it: True",
        "turning Bluetooth off is done and told: True",
        "while off, nothing scans and the menu says so: True",
        "the bluetooth item opens the built-in flyout: True",
    ]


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


def test_the_network_flyout(xdg_env: paths.XdgDirs, tmp_path: Path, mocked_nm: dict[str, str]) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"} | mocked_nm
    assert run("network_behaviour.py", tmp_path, env) == [
        "one row per network, strongest first, then VPN, wired and the actions in wifi-menu's order: True",
        "a network shows its security, band and signal: True",
        "a VPN shows its protocol: True",
        "a network found while it is open appears: True",
        "choosing a VPN connects it: True",
        "a connected VPN is marked: True",
        "choosing it again disconnects it: True",
        "choosing a saved network uses its profile: True",
        "the network in use comes first and is marked: True",
        "choosing a new network adds a profile for it and connects: True",
        "saved connections lists the profiles without a heading of their own: True",
        "forget lists every saved connection but the machine's internal links: True",
        "and asks first: True",
        "yes deletes it and says so: True",
        "the password and the settings open as before: True",
        "rescan says so and shows the networks again: True",
        "behind a login page, the login page comes first: True",
        "and opens it: True",
        "each refusal is told: True",
        "and rescan still shows the networks again: True",
        "turning Wi-Fi off is done and told: True",
        "while off, it offers Wi-Fi on and no rescan or password: True",
        "the network item opens the built-in flyout: True",
        "a second click on the item closes it: True",
        "a click on another item swaps the flyouts: True",
        "and a second click closes that one: True",
    ]


@pytest.fixture
def mocked_timedate(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """A mocked timedated on a private system bus (Los Angeles, automatic time on and synced)."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    env = {
        "DBUS_SYSTEM_BUS_ADDRESS": os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
        "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
    }
    server = DBusTestCase.spawn_server_template(
        "timedated", {"Timezone": "America/Los_Angeles"}, stdout=subprocess.DEVNULL
    )[0]
    try:
        yield env
    finally:
        server.terminate()
        server.wait()
        DBusTestCase.tearDownClass()


def test_the_clock_flyout(xdg_env: paths.XdgDirs, tmp_path: Path, mocked_timedate: dict[str, str]) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}", "TZ": "America/Los_Angeles"}
    assert run("clock_behaviour.py", tmp_path, env | mocked_timedate) == [
        "the face shows the time: True",
        "and the date and zone: True",
        "automatic time is on and synced: True",
        "the calendar shows this month with today marked: True",
        "page down shows the next month: True",
        "home goes back to today: True",
        "a day can be picked: True",
        "turning automatic time off is done and shown: True",
        "the manual time starts at now: True",
        "a focused field and its selection use the theme, no blue: True",
        "set puts the picked day and time on the clock: True",
        "the time zones are listed with the current one marked: True",
        "typing narrows the list: True",
        "choosing one changes the time zone: True",
        "esc on the zone list goes back: True",
        "a refusal is shown as timedatectl worded it: True",
        "closing stops the clock and stops following timedated: True",
        "the clock item opens the built-in flyout: True",
        "and a second click closes it: True",
    ]


def test_the_bar_follows_the_theme(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    slate = model.builtin("slate").tokens()["accent"].channels
    assert run("bar_theme.py", tmp_path, env) == [f"rose gold: {BAR_LEFT_EDGE}", f"slate: {slate}"]


def test_a_flyout_is_named_and_reachable_by_keyboard(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """AC-A11Y-1: a flyout's search, sliders and rows have names and take keyboard focus."""
    root = Path(__file__).resolve().parents[2]
    extra = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    nodes = accessible_tree(HERE / "flyout_a11y.py", tmp_path, extra=extra)
    assert any(n["role"] == "slider" for n in nodes)
    assert unreachable(nodes) == []


def test_the_bar_items_are_named(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """AC-A11Y-1: every item on the bar has a name a screen reader can say.

    The bar takes no keyboard focus, as Waybar's never did (a bar that took it would steal it from the window being
    typed in); what its items do is reachable from the keyboard through their keys and Settings.
    """
    root = Path(__file__).resolve().parents[2]
    extra = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    nodes = accessible_tree(HERE / "bar_a11y.py", tmp_path, extra=extra)
    shown = [n for n in nodes if n["interactive"] and n["showing"]]
    assert len(shown) >= 6, shown  # two workspaces and the five items
    assert [n for n in shown if not n["name"]] == []


def test_the_open_power_flyout_follows_its_sources(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}", "NEODESK_TEST_SCRATCH": str(tmp_path)}
    assert run("battery_follow.py", tmp_path, env) == [
        "the power mode follows while open: True",
        "and so does the battery: True",
        "and keep awake: True",
        "closed, it no longer listens: True",
    ]


def test_the_flyouts_open_inside_the_bars_process(
    xdg_env: paths.XdgDirs, tmp_path: Path, mocked_nm: dict[str, str]
) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"} | mocked_nm
    assert run("flyouts_in_process.py", tmp_path, env) == [
        "every item opens its built-in flyout: True",
        "and no program was started: True",
    ]
