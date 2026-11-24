"""Glass over a light, detailed wallpaper, on the owner's compositor: frosted, and nothing outside the panels.

The owner's report (2026-11-23): "I can see stuff I should not when there is a white/light backdrop". Their decision:
glass panels are frosted, what is behind them blurred and never readable through them. Every surface and state the
harness reaches is opened over the test pattern on a nested Hyprland with the owner's blur and judged
(``tests/ui/glass.py``): nothing readable through any glass, nothing drawn outside the panels (halos, stale surfaces,
blur past a rounded corner, a visible catcher), no panel over the resting orb, and only the layer surfaces the state
should have. The dimmed backdrop of All applications and Settings dims only, by design.

The bar's tooltip and its flyouts are checked against both bars: no tooltip ever stays under an open flyout.
"""

import contextlib
import os
import re
import statistics
import subprocess
import threading
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import dbus
import pytest
from dbusmock import DBusTestCase
from gi.repository import Gio, GLib

from tests.ui import glass_desk, native_bar
from tests.ui.bar_drive import bar_command
from tests.ui.glass_desk import Desk, Reopen
from tests.ui.harness import Session
from tests.ui.hyprland_nest import SCALE, Nest, nested_hyprland
from tests.ui.shell_driver import PYTHON_HOST, decode_ppm, wait_for
from tests.ui.shell_goldens import PROMPT_DEMO
from tests.ui.test_bar_outside_in import TrayApp, start_pipewire

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

MOCK = "org.freedesktop.DBus.Mock"
PSK = 0x100  # NM_802_11_AP_SEC_KEY_MGMT_PSK
WIRELESS = "org.freedesktop.NetworkManager.Device.Wireless"
TOOLTIP = "neodesk-bar-tooltip"
CLOCK = re.compile(r"\d:\d\d")  # the clock item says the time
TRAY_ROWS, TRAY_COLUMNS = 60, 240  # where the tray is: the bar's 30 logical pixels, at its right end (device pixels)
BLUE, BLUE_MARGIN = 200, 100  # the tray app's pixmap is pure blue
FLYOUTS = ("clock-menu", "audio-menu", "battery-menu", "bt-menu", "wifi-menu")
WATCH_S = 3.0  # after each step, the screen is watched this long for a tooltip under a flyout
WAIT_S = 30.0
LOWEST = re.compile(r"appearance\.glass_blur: expected a value from (\d+) to \d+, got 0")


@pytest.fixture
def services(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """BlueZ, NetworkManager and timedated mocked on a private system bus, notifications on a private session bus."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    env = {name: os.environ[name] for name in ("DBUS_SYSTEM_BUS_ADDRESS", "DBUS_SESSION_BUS_ADDRESS")}
    servers = [
        DBusTestCase.spawn_server_template(name, parameters, stdout=subprocess.DEVNULL)[0]
        for name, parameters in (
            ("bluez5", {}),
            ("networkmanager", {}),
            ("timedated", {"Timezone": "America/Los_Angeles"}),
            ("notification_daemon", {}),
        )
    ]
    system = dbus.bus.BusConnection(env["DBUS_SYSTEM_BUS_ADDRESS"])
    bluez = dbus.Interface(system.get_object("org.bluez", "/"), "org.bluez.Mock")
    bluez.AddAdapter("hci0", "laptop")
    dbus.Interface(system.get_object("org.bluez", "/org/bluez/hci0"), "org.bluez.Adapter1").SetDiscoveryFilter(
        dbus.Dictionary({}, signature="sv")
    )
    bluez.AddDevice("hci0", "AA:BB:CC:DD:EE:01", "Test Headphones")
    bluez.PairDevice("hci0", "AA:BB:CC:DD:EE:01")
    nm = dbus.Interface(system.get_object("org.freedesktop.NetworkManager", "/org/freedesktop/NetworkManager"), MOCK)
    wifi = str(nm.AddWiFiDevice("wlan0", "wlan0", 100))
    device = dbus.Interface(system.get_object("org.freedesktop.NetworkManager", wifi), MOCK)
    device.AddProperty(WIRELESS, "ActiveAccessPoint", dbus.ObjectPath("/"))
    nm.AddAccessPoint(wifi, "home", "HomeNet", "00:11:22:33:44:55", 2, 5180, 54000, 80, PSK)
    nm.AddAccessPoint(wifi, "cafe", "Cafe Free", "00:11:22:33:44:57", 2, 2412, 54000, 60, 0)
    try:
        yield env
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


def pipewire(nest: Nest) -> list[subprocess.Popen[bytes]]:
    """The test's private PipeWire, for the volume item, its tooltip and the sound flyout."""
    return [start_pipewire(Session(nest.env, nest.runtime_dir))]


def item(desk: Desk, name: str | re.Pattern[str]) -> tuple[float, float]:
    """The centre of the bar item named ``name`` (the start of its name, or a pattern found in it).

    The bar's window is the screen's top: its coordinates are the screen's.
    """

    def named(node: dict[str, object]) -> bool:
        said = str(node.get("name", ""))
        return bool(name.search(said)) if isinstance(name, re.Pattern) else said.startswith(name)

    def found() -> dict[str, object] | None:
        return next(
            (n for n in desk.nodes(desk.bar) if n.get("role") == "button" and n.get("showing") and named(n)), None
        )

    assert wait_for(lambda: found() is not None, WAIT_S), f"no bar item called {name!r}"
    node = found()
    assert node is not None
    x, y, w, h = (float(str(node[key])) for key in ("x", "y", "width", "height"))
    return x + w / 2, y + h / 2


def shell_node(desk: Desk, role: str, name: str, surface: str) -> tuple[float, float]:
    """The screen centre of the desktop process's node ``name`` on the layer surface ``surface``."""
    assert wait_for(lambda: desk.find(desk.shell, role, name) is not None, WAIT_S), name
    node = desk.find(desk.shell, role, name)
    box = desk.layer(surface)
    assert node is not None
    assert box is not None, surface
    x = box[0] + float(str(node["x"])) + float(str(node["width"])) / 2
    y = box[1] + float(str(node["y"])) + float(str(node["height"])) / 2
    return x, y


def opened(desk: Desk, namespace: str) -> None:
    assert wait_for(lambda: namespace in desk.layers(), WAIT_S), f"{namespace} did not open"


def closed(desk: Desk, namespace: str) -> None:
    assert wait_for(lambda: namespace not in desk.layers(), WAIT_S), f"{namespace} did not close"


def hover(desk: Desk, at: tuple[float, float]) -> None:
    """Rest the pointer on a bar item or button until its tooltip (or preview) shows."""
    desk.pointer(*at)
    assert wait_for(lambda: TOOLTIP in desk.layers(), WAIT_S), f"no tooltip at {at}"


def park(desk: Desk) -> None:
    """The pointer rests over bare wallpaper."""
    desk.pointer(300, 400)


# The states: each opens something, is judged, and closes it -------------------------------------------------------


def _shell_states(desk: Desk) -> None:
    resting = set(desk.layers())

    def judged(
        name: str,
        extra: set[str],
        *,
        dimmed: bool = False,
        keep: Callable[[], None] | None = None,
        reopen: Reopen | None = None,
    ) -> None:
        audit = desk.audit(name, dimmed=dimmed, keep=keep, reopen=reopen)
        assert set(audit.layers) == resting | extra, (name, audit.layers)

    desk.neodesk("osd", "volume-up")
    opened(desk, "neodesk-osd")
    judged("osd", {"neodesk-osd"}, keep=lambda: desk.neodesk("osd", "volume-up"))
    closed(desk, "neodesk-osd")

    desk.neodesk("power-menu")
    opened(desk, "neodesk-power-menu")
    judged("power-menu", {"neodesk-power-menu"})
    desk.key("Escape")
    closed(desk, "neodesk-power-menu")

    desk.neodesk("launcher")
    opened(desk, "neodesk-launcher")
    judged("launcher", {"neodesk-launcher"})
    desk.type("test")
    judged("launcher-results", {"neodesk-launcher"})
    desk.key("Escape")  # the search empties
    desk.key("Escape")  # then the launcher closes
    closed(desk, "neodesk-launcher")

    desk.neodesk("dock", "toggle")
    catcher = {"neodesk-dock-outside"}  # the open dock's click catcher: the audit proves it invisible
    judged("dock-open", catcher)
    desk.click(*shell_node(desk, "button", "Test Browser", "neodesk-dock"), button="right")
    judged("dock-menu", catcher)
    desk.key("Escape")
    desk.neodesk("dock", "toggle")
    park(desk)

    desk.neodesk("apps")
    judged("all-applications", set(), dimmed=True)
    desk.click(*shell_node(desk, "button", "Test App 03", "neodesk-dock"), button="right")
    judged("all-applications-menu", set(), dimmed=True)
    desk.key("Escape")
    sort = shell_node(desk, "combo box", "Name A", "neodesk-dock")
    desk.click(*sort)
    judged("all-applications-sort", set(), dimmed=True)
    desk.click(*sort)  # its list closes (the sheet takes Escape and Return for itself)
    desk.click(*shell_node(desk, "button", "Show favorites", "neodesk-dock"))
    judged("all-applications-favorites", set(), dimmed=True)
    desk.neodesk("apps")
    park(desk)

    desk.neodesk("switcher")
    opened(desk, "window-switcher")
    for view, key in (("grid", "1"), ("list", "2"), ("gallery", "3")):
        desk.key(key, "ctrl")
        judged(f"switcher-{view}", {"window-switcher"})
    desk.key("Escape")
    closed(desk, "window-switcher")

    desk.neodesk("settings")
    opened(desk, "neodesk-settings")
    judged("settings", {"neodesk-settings"}, dimmed=True)
    desk.click(*shell_node(desk, "combo box", "Rose Gold", "neodesk-settings"))
    judged("settings-dropdown", {"neodesk-settings"}, dimmed=True)
    desk.key("Escape")
    desk.key("Escape")
    closed(desk, "neodesk-settings")
    park(desk)

    # Screenshots (docs/native/screenshots.md). The toolbar over the frozen screen, in the lasso mode (nothing dims or
    # tints the frozen screen there: only the toolbar may differ from the desktop), opened again over each wallpaper
    # (it shows the screen as it was at its key); then the thumbnail of a whole-screen capture, kept by the pointer
    # resting on it (it goes after a few seconds otherwise).
    def screenshot_toolbar() -> None:
        desk.neodesk("screenshot", "toolbar")
        opened(desk, "neodesk-screenshot")
        desk.click(*shell_node(desk, "toggle button", "Capture Freehand Selection", "neodesk-screenshot"))
        park(desk)

    def screenshot_toolbar_closed() -> None:
        desk.key("Escape")
        closed(desk, "neodesk-screenshot")

    screenshot_toolbar()
    judged("screenshot-toolbar", {"neodesk-screenshot"}, reopen=(screenshot_toolbar_closed, screenshot_toolbar))
    screenshot_toolbar_closed()
    desk.neodesk("screenshot", "screen")
    opened(desk, "neodesk-screenshot-thumbnail")
    thumbnail = desk.layer("neodesk-screenshot-thumbnail")
    assert thumbnail is not None
    desk.pointer(thumbnail[0] + thumbnail[2] / 2, thumbnail[1] + thumbnail[3] / 2)
    judged("screenshot-thumbnail", {"neodesk-screenshot-thumbnail"})
    park(desk)
    closed(desk, "neodesk-screenshot-thumbnail")

    # The agent prompt (a VPN password), as the desktop process asks it: the same prompt, asked by its test program.
    prompt = subprocess.Popen(  # noqa: S603 - the repository's own test program
        [str(PROMPT_DEMO), "show", "rose-gold"], env=desk.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
    )
    try:
        assert wait_for(lambda: len(set(desk.layers()) - resting) == 1, WAIT_S), "the prompt shows"
        judged("prompt", set(desk.layers()) - resting, dimmed=True)
    finally:
        prompt.terminate()
        prompt.wait(timeout=WAIT_S)


def _bar_states(desk: Desk) -> None:
    resting = set(desk.layers())

    def judged(name: str, extra: set[str]) -> None:
        audit = desk.audit(name)
        assert set(audit.layers) == resting | extra, (name, audit.layers)

    hover(desk, item(desk, "Volume"))
    judged("tooltip", {TOOLTIP})
    hover(desk, item(desk, "1"))
    judged("workspace-preview", {TOOLTIP})
    flyouts: list[tuple[str | re.Pattern[str], str]] = [
        ("Volume", "audio-menu"),
        ("Bluetooth", "bt-menu"),
        ("Offline", "wifi-menu"),  # the mocked NetworkManager has Wi-Fi networks but no connection
        (CLOCK, "clock-menu"),
    ]
    if desk.find(desk.bar, "button", "Battery") is not None:  # the machine's own battery, read from sysfs
        flyouts.append(("Battery", "battery-menu"))
    for name, namespace in flyouts:
        desk.click(*item(desk, name))
        opened(desk, namespace)
        judged(f"flyout-{namespace}", {namespace, f"{namespace}-catcher"})
        desk.key("Escape")
        closed(desk, namespace)
        park(desk)

    with tray_app(desk):
        assert wait_for(lambda: tray_icon(desk) is not None, WAIT_S), "the tray icon shows"
        icon = tray_icon(desk)
        assert icon is not None
        desk.click(*icon, button="right")
        assert wait_for(lambda: any(n.get("name") == "Open" and n.get("showing") for n in desk.nodes(desk.bar)), WAIT_S)
        judged("tray-menu", set())
        desk.key("Escape")
        park(desk)


def tray_icon(desk: Desk) -> tuple[float, float] | None:
    """Where the tray app's icon is on the bar (logical pixels): its pixmap is a blue square."""
    shot = decode_ppm(desk.nest.screenshot())
    blue = [
        (x, y)
        for y in range(TRAY_ROWS)
        for x in range(shot.width - TRAY_COLUMNS, shot.width)
        if shot.at(x, y)[2] > BLUE > shot.at(x, y)[0] + BLUE_MARGIN
    ]
    if not blue:
        return None
    return statistics.fmean(x for x, _ in blue) / SCALE, statistics.fmean(y for _, y in blue) / SCALE


@contextlib.contextmanager
def tray_app(desk: Desk) -> Iterator[None]:
    """An app with a tray item and its menu (test_bar_outside_in's), answering on its own thread's main loop."""
    context, ready = GLib.MainContext(), threading.Event()
    loop = GLib.MainLoop(context)

    def serve() -> None:
        context.push_thread_default()
        flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
        bus = Gio.DBusConnection.new_for_address_sync(desk.env["DBUS_SESSION_BUS_ADDRESS"], flags, None, None)
        app = TrayApp(bus)
        app.export()
        app.register()
        ready.set()
        loop.run()
        bus.close_sync(None)

    thread = threading.Thread(target=serve, name="tray-app", daemon=True)
    thread.start()
    assert ready.wait(WAIT_S), "the tray app did not start"
    try:
        yield
    finally:
        loop.quit()
        thread.join(WAIT_S)


@pytest.mark.parametrize("part", ["desktop", "bar"])
def test_every_panel_is_frosted_and_nothing_shows_outside_the_panels(
    part: str, tmp_path: Path, services: dict[str, str]
) -> None:
    """Every state of the desktop process's surfaces (``desktop``) or of the bar (``bar``), judged over the pattern."""
    native_bar.build()
    with glass_desk.desk(tmp_path, services, pipewire) as desk:
        (_shell_states if part == "desktop" else _bar_states)(desk)
        report = {a.name: a.verdict.defects for a in desk.audits}
        sharp = {a.name: [round(share, 3) for _, share in a.verdict.sharp] for a in desk.audits}
        print(f"sharp share behind each panel: {sharp}")
        assert {name: found for name, found in report.items() if found} == {}, f"screenshots in {tmp_path}"
        assert all(a.verdict.panels for a in desk.audits), "every state shows a panel"


def lowest_blur(work: Path) -> int:
    """The lowest ``glass_blur``, as the native ``neodesk config check`` states it for a file holding 0."""
    home = work / "check-home"
    config = home / ".config" / "neodesk" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[appearance]\nglass_blur = 0\n", encoding="utf-8")
    env = os.environ | {"HOME": str(home), "XDG_CONFIG_HOME": str(home / ".config")}
    done = subprocess.run(  # noqa: S603 - the repository's own command
        [str(glass_desk.COMMAND), "config", "check"],
        env=env,
        capture_output=True,
        text=True,
        check=False,
        timeout=WAIT_S,
    )
    assert done.returncode == 1, f"glass_blur = 0 (clear glass) is refused by the check: {done.stdout}{done.stderr}"
    found = LOWEST.search(done.stderr)
    assert found is not None, done.stderr
    return int(found[1])


def test_glass_below_the_lowest_blur_is_read_as_it_and_frosts(tmp_path: Path, services: dict[str, str]) -> None:
    """Owner, 2026-11-23: "minimum blur, not 0": glass is always frosted.

    The blur's radius reaches the compositor only from GTK's threshold (on GTK 4.24.1 and Hyprland 0.57.1, 9 px and
    below were clear, 10 px and above frosted alike, whatever Hyprland's own blur size): the schema's minimum is the
    lowest that frosts. A file holding a lower value (0, clear before) is read as the minimum, with a warning naming
    the file, line and key; the bar and the desktop start on it and every glass panel is frosted.
    """
    native_bar.build()
    lowest = lowest_blur(tmp_path)
    with glass_desk.desk(tmp_path, services, pipewire, appearance="glass_blur = 0\n") as desk:
        desk.neodesk("launcher")
        opened(desk, "neodesk-launcher")
        desk.audit("launcher")
        desk.key("Escape")
        closed(desk, "neodesk-launcher")
        desk.neodesk("apps")
        desk.audit("all-applications", dimmed=True)
        desk.neodesk("apps")
        park(desk)
        desk.neodesk("settings")
        opened(desk, "neodesk-settings")
        desk.audit("settings", dimmed=True)
        sharp = {a.name: [round(share, 3) for _, share in a.verdict.sharp] for a in desk.audits}
        print(f"glass_blur = 0 read as {lowest}; sharp share behind each panel: {sharp}")
        assert {a.name: a.verdict.defects for a in desk.audits if a.verdict.defects} == {}, f"screenshots in {tmp_path}"
        assert all(a.verdict.panels for a in desk.audits), "every state shows a panel"
    warned = f"config.toml:3: appearance.glass_blur: 0 is below the minimum; {lowest} is used"  # after animations
    for log in ("shell.log", "bar.log"):
        assert warned in (tmp_path / log).read_text(encoding="utf-8"), f"{log} names the file, line and key"


def test_the_reference_power_menu_is_frosted_too(tmp_path: Path, services: dict[str, str]) -> None:
    """The Python reference's power menu has the same frost (it changed with the native one, the owner's decision)."""
    native_bar.build()
    with glass_desk.desk(tmp_path, services, pipewire, shell_command=PYTHON_HOST) as desk:
        desk.neodesk("power-menu")
        opened(desk, "neodesk-power-menu")
        audit = desk.audit("power-menu")
        assert audit.verdict.panels, "the menu is on screen"
        assert audit.verdict.defects == [], f"screenshots in {tmp_path}"


# No tooltip under a flyout, on both bars -----------------------------------------------------------------------------


@pytest.mark.parametrize("implementation", ["python", "native"])
def test_no_tooltip_stays_under_an_open_flyout(implementation: str, tmp_path: Path, services: dict[str, str]) -> None:
    """Hovering items while a flyout is open, and a click that swaps flyouts, leave no tooltip under a flyout.

    The native bar's flyouts leave the bar uncovered (one click swaps them); before the fix the swap's own pointer
    crossing re-armed the clicked item's tooltip, which then showed, as a dark smudge, through the new flyout.

    Nothing here is a timing: a tooltip is waited for (a ceiling against a hang), and after each step the screen is
    watched for WATCH_S, far longer than GTK 3's waits (500 ms, 60 ms while browsing), so a slow machine only delays
    what is watched for.
    """
    native_bar.build()
    with nested_hyprland(tmp_path) as nest:
        helpers = pipewire(nest)
        home = tmp_path / "home"
        (home / ".config" / "neodesk").mkdir(parents=True)
        (home / ".config" / "neodesk" / "config.toml").write_text("[bar]\nenabled = true\n", encoding="utf-8")
        env = nest.env | services | {"HOME": str(home), "PYTHONPATH": str(Path(__file__).parents[2] / "src")}
        env |= {"NO_AT_BRIDGE": "0", "GTK_A11Y": "atspi"}
        helpers += glass_desk._a11y(env)
        devices = subprocess.Popen(  # noqa: S603 - the repository's own test tool
            [str(glass_desk.INPUT)], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        bar = subprocess.Popen(bar_command(implementation), env=env, text=True)  # noqa: S603
        desk = Desk(nest, env, tmp_path, home, tmp_path / "unused.png", bar, bar, devices, helpers)
        try:
            assert devices.stdout is not None
            assert devices.stdout.readline().strip() == "ready"
            assert wait_for(lambda: "neodesk-bar" in desk.layers(), WAIT_S)
            seen: list[tuple[str, list[str]]] = []

            def watch(label: str) -> None:
                """For WATCH_S: never a tooltip while a flyout is open."""
                deadline = time.monotonic() + WATCH_S
                while time.monotonic() < deadline:
                    layers = desk.layers()
                    seen.append((label, layers))
                    flyout_open = any(name in layers for name in FLYOUTS)
                    assert not (flyout_open and TOOLTIP in layers), f"a tooltip under an open flyout: {seen[-3:]}"

            clock, volume = item(desk, CLOCK), item(desk, "Vol")
            desk.pointer(*volume)
            assert wait_for(lambda: TOOLTIP in desk.layers(), WAIT_S), "the volume item has its tooltip (one can show)"
            desk.click(*clock)  # the clock has no tooltip; its flyout opens
            assert wait_for(lambda: "clock-menu" in desk.layers(), WAIT_S)
            desk.pointer(*volume)
            watch("hovering the volume item with the clock's flyout open")
            desk.click(*volume)  # native: the sound flyout takes the clock's place; Python: the clock's closes
            watch("after clicking the volume item")
        finally:
            stopping: list[subprocess.Popen[Any]] = [bar, devices, *helpers]
            for process in stopping:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=10)
