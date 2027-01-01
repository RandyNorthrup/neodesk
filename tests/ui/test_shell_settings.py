# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Settings' behaviour outside-in: the native desktop process does what the reference does (settings_behaviour).

Each scenario runs against the native process and the Python warm host in the same scenery
(tests/ui/settings_scenery.py): requests through the warm socket, clicks and keys through the test's keyboard and
pointer, the accessibility tree for what is on screen, and the mocked services, the stand-in tools and the home's
files for what reached the system. The same actions must leave byte-identical files and the same calls.
"""

import contextlib
import datetime as dt
import json
import re
import time
import tomllib
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest

from tests.neodesk import ipc
from tests.ui import private_system
from tests.ui.settings_scenery import (
    AGENT_MANAGER_PATH,
    BLUEZ,
    HOSTNAMED,
    HOSTNAMED_PATH,
    LAPTOP_AND_ACER,
    MONITORS,
    NM_BUS,
    NM_PATH,
    PIPEWIRE_DUMP,
    RECORDING_S,
    TIMEDATE,
    TIMEDATE_PATH,
    Scenery,
    calls,
    prepare_home,
    programs,
    scenery,
)
from tests.ui.shell_driver import BINARY, Shell, extents, running, wait_for
from tests.ui.shell_goldens import CONFIG, PARK

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

IMPLEMENTATIONS = {"native": None}
TEXT_ROLES = ("text", "entry", "password text")
WRITTEN = (  # the files Settings writes, under the home
    ".config/neodesk/config.toml",
    ".config/neodesk/generated/hyprland-settings.lua",
    ".config/hypr/hyprland.lua",
    ".config/neodesk/idle.toml",
    ".config/neodesk/night-light.toml",
)
HYPR_SETTINGS = ".config/neodesk/generated/hyprland-settings.lua"
# Bound by the native process only, not Settings' doing: the screenshot keys (AC-ENV-SCREENSHOT),
# Super+Shift+V (Clipboard History), Super+Ctrl+V (Send Clipboard as Typed Text, AC-CLIPTYPE-1),
# Super+Alt+S (Window Snap Zones), and Super+Ctrl+K (On-Screen Keyboard).
NATIVE_KEYS = (
    '("neodesk screenshot ',
    '("neodesk clipboard")',
    '("neodesk clipboard type")',
    '("neodesk snap toggle")',
    '("neodesk keyboard toggle")',
)
NATIVE_KEY_COUNT = 8
TOOLS = ("wpctl", "pactl", "systemctl", "pkill", "hyprctl", "nmcli")
MOCKED = (  # (bus name, object path) of the services whose calls are compared
    (NM_BUS, NM_PATH),
    (BLUEZ, "/org/bluez/hci0"),
    (TIMEDATE, TIMEDATE_PATH),
    (HOSTNAMED, HOSTNAMED_PATH),
)
SPEAKER = "/org/bluez/hci0/dev_11_22_33_44_55_03"  # the nearby device
READING = ("Get", "List")  # D-Bus methods that only read (libnm asks for its permissions at start, for one)
AGENTS_AT_START_S = 1.0  # the agents answer from the start: registered this soon after the process started
TRACED = re.compile(r"(\d\d):(\d\d):(\d\d)\.(\d{3}): start \+([\d.]+) ms (.*)")  # a start-up step, traced
AGENTS_S = 2.0  # both agents start together: the password agent's registration has long been sent by then
SETTLE_S = 0.5  # what a change sets off (a refresh, a tool) has finished
MOST_TABS = 60  # more than the focusable widgets on any page


@dataclass
class Session:
    """A running implementation in its scenery."""

    shell: Shell
    world: Scenery
    home: Path


@contextlib.contextmanager
def session(tmp_path: Path, command: list[str] | None, monitors: Path = MONITORS) -> Iterator[Session]:
    """``command`` (the reference) or the native process, started in the scenery with Settings' files at hand."""
    home = tmp_path / "home"
    prepare_home(home)
    with (
        scenery(tmp_path, monitors) as world,
        running(
            tmp_path,
            CONFIG,
            command=command,
            extra_env=world.env(),
            programs=programs(monitors),
            prepare=world.prepare,
        ) as shell,
    ):
        shell.pointer(*PARK)
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))
        yield Session(shell, world, home)


def node(shell: Shell, name: str, roles: tuple[str, ...] | None = None) -> dict[str, Any] | None:
    """The first showing node called ``name`` (of one of ``roles``)."""
    return next(
        (n for n in shell.tree() if n["name"] == name and n["showing"] and (roles is None or n["role"] in roles)),
        None,
    )


def open_page(shell: Shell, page: str, shows: str) -> None:
    """Settings on ``page``, once ``shows`` (a control's name) is on screen."""
    result = shell.request("settings", page=page)
    assert result == {"open": True}, f"settings {page}: {result}"
    assert wait_for(lambda: node(shell, shows) is not None), f"{shows} is on the {page} page"


def close(shell: Shell) -> None:
    """Settings closed (if it is open)."""
    if node(shell, "Close Settings") is not None:
        assert shell.request("settings") == {"open": False}
        assert wait_for(lambda: node(shell, "Close Settings") is None)


def toggle(shell: Shell, name: str) -> None:
    """Flip the switch called ``name`` (its accessible action, as a click)."""
    assert shell.act(name, "switch"), f"the switch {name} can be flipped"
    time.sleep(SETTLE_S)


def tab_to(shell: Shell, name: str, roles: tuple[str, ...], *, forward: bool = False) -> dict[str, Any]:
    """Move the keyboard focus with Tab until it is on the node called ``name`` (of one of ``roles``); that node.

    Tab moves along the sidebar's rows (each showing its page) before it leaves them, so a page is reached from its
    row backwards (Shift+Tab: from the first row out to the close button, then up the page) or, from the last row,
    forwards. (GTK's accessibility tree gives no way to focus a widget, and its positions leave out the containers'
    padding: the keyboard is how a user gets there.)
    """
    for _ in range(MOST_TABS):
        focused = next((n for n in shell.tree() if n["focused"] and n["showing"]), None)
        if focused is not None and focused["name"] == name and focused["role"] in roles:
            return focused
        shell.key("Tab", modifier="" if forward else "shift")
    msg = f"Tab never reached {name}"
    raise AssertionError(msg)


def type_into(shell: Shell, name: str, text: str, *, forward: bool = False) -> None:
    """Replace the text of the field called ``name`` with ``text`` and press Enter."""
    field = tab_to(shell, name, TEXT_ROLES, forward=forward)
    shell.key("End")
    shell.key(*["BackSpace"] * len(str(field.get("text", ""))))
    shell.type(text)
    shell.key("Return")
    time.sleep(SETTLE_S)


def mock_calls(world: Scenery) -> dict[str, list[tuple[str, list[str]]]]:
    """Every method that changes something each compared service was called with (readings are left out)."""
    found = {}
    for name, path in MOCKED:
        try:
            raw = world.mock(name, path).GetCalls()
        except Exception as err:  # noqa: BLE001 - a service without the object answers with an error: no calls
            found[path] = [("unreachable", [type(err).__name__])]
            continue
        found[path] = [
            (str(call[1]), [str(arg) for arg in call[2]]) for call in raw if not str(call[1]).startswith(READING)
        ]
    return found


def written(home: Path) -> dict[str, str]:
    """The files Settings writes, as they are now ("" for one that does not exist), the home's path as ``~``.

    (Each implementation runs in a home of its own; hyprland.lua names the home's generated settings.)
    """
    return {
        name: (home / name).read_text(encoding="utf-8").replace(str(home), "~") if (home / name).exists() else ""
        for name in WRITTEN
    }


def tool_calls(world: Scenery) -> dict[str, list[list[str]]]:
    """Every call of each stand-in tool that changes something, in order.

    Questions are left out (hyprctl's ``-j`` queries, makoctl's mode and history): how often a page reads a value
    is not a change, and each implementation reads when it refreshes.
    """
    return {name: [c for c in calls(world.tools, name) if not is_question(c)] for name in TOOLS}


def is_question(call: list[str]) -> bool:
    """Whether a tool call only reads."""
    return call[:1] == ["-j"] or call in (["mode"], ["history", "-j"])


def changes(run: Session) -> None:
    """One change on each page, through the controls the user has: switches and typed fields."""
    shell = run.shell
    for page, switch in (
        ("privacy", "Web suggestions"),
        ("dock", "Magnify on hover"),
        ("network", "Wi-Fi"),
        ("bluetooth", "Bluetooth"),
        ("sound", "Mute output"),
        ("display", "Night light"),
        ("lock", "Lock when going to sleep"),
        ("notifications", "Do not disturb"),
        ("keyboard", "Natural scrolling"),
        ("datetime", "Set the time automatically"),
    ):
        open_page(shell, page, switch)
        toggle(shell, switch)
    close(shell)  # opened afresh, the keyboard starts on the sidebar's selected row
    open_page(shell, "wallpaper", "Backdrop color")
    type_into(shell, "Backdrop color", "#102030")
    open_page(shell, "about", "Device name")  # the keyboard goes to About's row, the sidebar's last
    type_into(shell, "Device name", "Study Laptop", forward=True)


def outcome(tmp_path: Path, command: list[str] | None, act: Callable[[Session], None]) -> dict[str, object]:
    """What ``act`` left in the files, the tools and the services."""
    with session(tmp_path, command) as run:
        act(run)
        time.sleep(SETTLE_S)
        dnd_state = run.shell.request("notifications", action="state")
        return {
            "files": written(run.home),
            "tools": tool_calls(run.world),
            "services": mock_calls(run.world),
            "notifications_dnd": isinstance(dnd_state, dict) and dnd_state.get("dnd") is True,
        }


CHANGES_GOLDEN = Path(__file__).parents[1] / "golden" / "settings_changes.json"


def test_changes_reach_the_same_files_tools_and_services(tmp_path: Path) -> None:
    reference = json.loads(CHANGES_GOLDEN.read_text(encoding="utf-8"))
    native = outcome(tmp_path / "native", None, changes)
    assert reference["files"] != dict.fromkeys(WRITTEN, ""), "the reference changed files"
    files = dict(native["files"])  # type: ignore[call-overload]
    lua = files[HYPR_SETTINGS].splitlines(keepends=True)
    files[HYPR_SETTINGS] = "".join(line for line in lua if not any(key in line for key in NATIVE_KEYS))
    assert len(lua) - files[HYPR_SETTINGS].count("\n") == NATIVE_KEY_COUNT, "the native process's own keys"
    assert files == reference["files"], "the same files, byte for byte"
    tools = dict(native["tools"])  # type: ignore[call-overload]
    assert tools["hyprctl"][:5] == [["reload"]] * 5, (
        "at start: the dock's key, screenshot keys, clipboard keys, Super+Alt+S, and Super+Ctrl+K"
    )
    tools["hyprctl"] = tools["hyprctl"][4:]
    assert tools == reference["tools"], "the same tools, with the same arguments, in the same order"
    services = {path: [[method, args] for method, args in calls] for path, calls in native["services"].items()}  # type: ignore[attr-defined]
    assert services == reference["services"], "the same calls reached the services"
    assert native["notifications_dnd"] is True, "Do not disturb reached NeoDesk's native notification daemon"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_agents_register_as_the_references_and_a_page_opened_at_once_shows_no_message(
    implementation: str, tmp_path: Path
) -> None:
    """The pairing agent registers with BlueZ; the password agent only with a NetworkManager run by root.

    The scenery's NetworkManager is run by the user. libnm's agent does not register with it; the native agent did,
    was refused (the scenery had no agent manager), and the refusal landed on the page asked for straight after
    start (the request itself had started Settings): pages grew by a message the reference never showed.
    """
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        shell = run.shell
        open_page(shell, "installed-apps", "Search apps")  # at once: the request itself may start Settings

        def bluetooth() -> list[str]:
            return [str(call[1]) for call in run.world.mock(BLUEZ, "/org/bluez").GetCalls()]

        assert wait_for(lambda: "RegisterAgent" in bluetooth()), "the pairing agent registered with BlueZ"
        time.sleep(AGENTS_S)
        network = [str(call[1]) for call in run.world.mock(NM_BUS, AGENT_MANAGER_PATH).GetCalls()]
        assert network == [], "no password agent registered with a NetworkManager that is not root's"
        labels = [n["name"] for n in shell.tree() if n["showing"] and n["role"] == "label"]
        heading = labels.index("Installed apps", labels.index("About") + 1)  # the page's, after the sidebar's rows
        # Header shows the page title, its category pill ("Apps & Gaming"), then the pinned Search apps bar.
        assert labels[heading + 2] == "Search apps", (
            f"the page starts with its pinned search bar: {labels[heading + 1 : heading + 3]!r}"
        )


def started_steps(output: str) -> tuple[float, dict[str, float]]:
    """When the process started (seconds since the epoch) and the start-up steps it traced (seconds after it)."""
    steps: dict[str, float] = {}
    began: float | None = None
    for match in TRACED.finditer(output):
        hours, minutes, seconds, millis, after_ms, step = match.groups()
        today = dt.datetime.now().astimezone().replace(hour=0, minute=0, second=0, microsecond=0)
        clock = today.timestamp() + int(hours) * 3600 + int(minutes) * 60 + int(seconds) + int(millis) / 1000
        began = began if began is not None else clock - float(after_ms) / 1000
        steps.setdefault(step, float(after_ms) / 1000)
    assert began is not None, "the process traced its start"
    return began, steps


def test_the_agents_answer_from_the_start_before_the_overlay_is_made(tmp_path: Path) -> None:
    """Settings' thread and its agents start with the process, as the Python host's did.

    Only the overlay waits for the start-up queue (after the merge e2b6f58 the agents waited for the queue to reach
    Settings, seconds later). The pairing agent is the one the scenery can show: its NetworkManager is not root's,
    so no password agent registers with it (the native one registers with a NetworkManager of the test's own
    account in crates/neodesk-shell/tests/settings_connected_dbus.rs).
    """
    home = tmp_path / "home"
    prepare_home(home)
    env = {"NEODESK_TRACE": "1"}
    with (
        scenery(tmp_path) as world,
        running(
            tmp_path, CONFIG, extra_env=world.env() | env, programs=programs(), prepare=world.prepare, wait=False
        ) as shell,
    ):

        def registered() -> list[float]:
            return [float(c[0]) for c in world.mock(BLUEZ, "/org/bluez").GetCalls() if str(c[1]) == "RegisterAgent"]

        assert wait_for(registered), "the pairing agent registered"
        assert wait_for(lambda: "warm-up: Settings" in shell.output()), "the start-up queue reached Settings"
        began, steps = started_steps(shell.output())
        at = registered()[0] - began
        assert at <= AGENTS_AT_START_S, f"the pairing agent registered {at:.2f} s after start"
        assert at < steps["warm-up: Settings"], (
            f"registered at {at:.2f} s, the overlay made at {steps['warm-up: Settings']:.2f} s"
        )


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_opening_switching_and_closing(implementation: str, tmp_path: Path) -> None:
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        shell = run.shell
        open_page(shell, "privacy", "Web suggestions")
        assert node(shell, "Security & privacy", ("label",)) is not None, "opens on the requested page"
        assert shell.request("settings", page="privacy") == {"open": False}, "the same page again closes it"
        assert wait_for(lambda: node(shell, "Close Settings") is None)
        with pytest.raises(
            ipc.RemoteError, match=r"^settings: no Settings page 'nope' \(pages: appearance, wallpaper, dock,"
        ):
            shell.request("settings", page="nope")
        time.sleep(SETTLE_S)
        assert node(shell, "Close Settings") is None, "an unknown page opens nothing"
        open_page(shell, "privacy", "Web suggestions")
        shell.key("End")  # the keyboard starts on the sidebar: End moves to its last page, About
        assert wait_for(lambda: node(shell, "Device name", TEXT_ROLES) is not None), "the sidebar switches pages"
        shell.key("Escape")
        assert wait_for(lambda: node(shell, "Close Settings") is None), "Esc closes Settings"
        assert shell.request("settings") == {"open": True}, "it opens again on the page shown last"
        assert wait_for(lambda: node(shell, "Device name", TEXT_ROLES) is not None)


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_refused_value_is_explained_and_not_saved(implementation: str, tmp_path: Path) -> None:
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        shell = run.shell
        open_page(shell, "wallpaper", "Backdrop color")
        before = (run.home / WRITTEN[0]).read_text(encoding="utf-8")
        type_into(shell, "Backdrop color", "teal")
        assert wait_for(lambda: node(shell, "teal is not a color like #0d0809", ("label",)) is not None)
        assert (run.home / WRITTEN[0]).read_text(encoding="utf-8") == before, "nothing was saved"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_secured_network_asks_for_its_password_in_place(implementation: str, tmp_path: Path) -> None:
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        shell = run.shell
        open_page(shell, "network", "Cafe Secure")
        assert node(shell, "Password for Cafe Secure") is None, "the password field stays hidden until needed"
        assert shell.act_after("Cafe Secure", "Connect")
        assert wait_for(lambda: node(shell, "Password for Cafe Secure") is not None), "Connect asks for it"
        type_into(shell, "Password for Cafe Secure", "short")
        assert wait_for(lambda: node(shell, "a Wi-Fi password has 8 to 63 characters", ("label",)) is not None)
        assert node(shell, "Password for Cafe Secure") is not None, "refused password field stays open for correction"
        type_into(shell, "Password for Cafe Secure", "correct horse")

        def added() -> list[tuple[str, list[str]]]:
            return [c for c in mock_calls(run.world)[NM_PATH] if c[0] == "AddAndActivateConnection"]

        assert wait_for(lambda: len(added()) == 1), "the network was added, once, with its password"
        assert "correct horse" in added()[0][1][0]
        assert wait_for(lambda: node(shell, "Password for Cafe Secure") is None), "successful action hides its field"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_nearby_device_can_be_paired(implementation: str, tmp_path: Path) -> None:
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        shell = run.shell
        open_page(shell, "bluetooth", "Speaker")
        assert shell.act_after("Speaker", "Pair")
        device = run.world.mock(BLUEZ, SPEAKER)
        assert wait_for(lambda: "Pair" in [str(call[1]) for call in device.GetCalls()]), "BlueZ was asked to pair"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_input_meter_listens_only_while_its_page_is_shown(implementation: str, tmp_path: Path) -> None:
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        shell = run.shell
        assert calls(run.world.tools, "pw-record") == []
        open_page(shell, "sound", "Input level")
        assert wait_for(lambda: len(calls(run.world.tools, "pw-record")) == 1), "shown: it listens"
        open_page(shell, "about", "Device name")
        shell.request("settings")  # closed
        assert wait_for(lambda: node(shell, "Close Settings") is None)
        time.sleep(SETTLE_S)
        assert len(calls(run.world.tools, "pw-record")) == 1, "hidden: it does not listen again"


def recorders() -> list[int]:
    """The stand-in recorders running (``sleep RECORDING_S``)."""
    found = []
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            with contextlib.suppress(OSError):
                if (entry / "cmdline").read_bytes() == f"sleep\0{RECORDING_S}\0".encode():
                    found.append(int(entry.name))
    return found


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_input_meter_stops_with_the_desktop_process(implementation: str, tmp_path: Path) -> None:
    """A recorder left behind when the process ended went on listening to the microphone (fixed in both)."""
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        open_page(run.shell, "sound", "Input level")
        assert wait_for(lambda: len(recorders()) == 1), "shown: it listens"
        run.shell.process.kill()  # however it ends
        run.shell.process.wait()
        assert wait_for(lambda: recorders() == []), "the recorder went with it"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_keyboard_follows_to_the_page_shown(implementation: str, tmp_path: Path) -> None:
    """The keyboard stayed in a page that went away, and typing changed a field no one could see (fixed in both)."""
    with session(tmp_path, IMPLEMENTATIONS[implementation]) as run:
        shell = run.shell
        open_page(shell, "wallpaper", "Backdrop color")
        tab_to(shell, "Backdrop color", TEXT_ROLES)
        open_page(shell, "about", "Device name")

        def focused() -> list[tuple[object, object]]:
            return [(n["role"], n["name"]) for n in shell.tree() if n["focused"] and n["showing"]]

        assert wait_for(lambda: focused() == [("list item", "About")]), focused()


SYSFS_BACKLIGHTS = Path("/sys/class/backlight")  # bound over in the brightness test so runners without a panel run it


VALUE_LABEL = ("label",)


def choose(shell: Shell, menu: str, key: str) -> None:
    """In the menu named ``menu``, move to the next choice ``key`` (Down or Up) from it and take it."""
    tab_to(shell, menu, ("toggle button",))
    shell.key("Return")  # the menu opens on its choice
    shell.key(key)
    shell.key("Return")


def test_brightness_shows_only_for_the_screen_it_lights(tmp_path: Path) -> None:
    """The Screen section changes the screen chosen in it; Brightness is the backlight's (the owner's Acer has none).

    With the Acer V226HQL on DP-1 chosen, a Brightness row read as the Acer's brightness and changed the laptop's.
    A fake ``/sys/class/backlight`` is bound over the machine's so the test exercises the built-in panel's backlight
    on runners without a laptop screen too.
    """
    lights = tmp_path / "backlight"
    panel = lights / "intel_backlight"
    panel.mkdir(parents=True)
    (panel / "brightness").write_text("50\n", encoding="utf-8")
    (panel / "max_brightness").write_text("100\n", encoding="utf-8")
    command = private_system.seeing({str(SYSFS_BACKLIGHTS): lights}, [str(BINARY)])
    with session(tmp_path, command, LAPTOP_AND_ACER) as run:
        shell = run.shell
        open_page(shell, "display", "Resolution")

        def brightness() -> bool:
            return node(shell, "Brightness", ("slider",)) is not None

        assert wait_for(brightness), "the built-in screen is chosen first"
        choose(shell, "Display", "Down")
        assert wait_for(lambda: node(shell, "1920 \u00d7 1080", VALUE_LABEL) is not None), "the Acer is chosen"
        time.sleep(SETTLE_S)
        assert not brightness(), "no Brightness row for the Acer"
        choose(shell, "Display", "Up")
        assert wait_for(lambda: node(shell, "2560 \u00d7 1600", VALUE_LABEL) is not None), "the built-in screen again"
        assert wait_for(brightness), "its Brightness row is back"


def focused_node(shell: Shell) -> dict[str, Any] | None:
    """The currently focused showing node in ``shell``'s accessibility tree."""
    return next((n for n in shell.tree() if n["focused"] and n["showing"]), None)


def test_list_refresh_keeps_password_focus_and_scroll_position(tmp_path: Path) -> None:
    """Live refreshes keep half-typed row passwords, Remove keeps focus/scroll, and Move repeats cleanly (#362)."""
    with session(tmp_path, None) as run:
        shell = run.shell
        # 1. Half-typed password survives a live NetworkManager refresh (another AP's strength changes).
        run.world.add_vpn("Work", "33333333-3333-4333-8333-333333333333")
        open_page(shell, "network", "Cafe Secure")
        assert shell.act_after("Cafe Secure", "Connect")
        assert wait_for(lambda: node(shell, "Password for Cafe Secure") is not None)
        assert wait_for(lambda: (f := focused_node(shell)) is not None and f["name"] == "Password for Cafe Secure")
        shell.type("correct ")
        run.world.add_access_point("nearby", "Nearby Guest", 95)
        assert wait_for(lambda: node(shell, "Nearby Guest", ("label",)) is not None), "Network page refreshed live"
        after_refresh = focused_node(shell)
        assert after_refresh is not None, "live refresh cleared keyboard focus"
        assert after_refresh["name"] == "Password for Cafe Secure", (
            f"live refresh stole focus from password field: {after_refresh!r}"
        )
        shell.type("horse")
        shell.key("Return")

        def added() -> list[tuple[str, list[str]]]:
            return [c for c in mock_calls(run.world)[NM_PATH] if c[0] == "AddAndActivateConnection"]

        assert wait_for(lambda: len(added()) == 1), "password split across a live refresh succeeded whole"
        assert "correct horse" in added()[0][1][0], f"password lost characters across refresh: {added()[0][1][0]!r}"
        assert wait_for(lambda: node(shell, "Password for Cafe Secure") is None), "accepted password field hides"

        # 2. Removing from a 2-row list keeps focus on the replacement Remove button; removing the last row
        # keeps focus at the list (not jumping into Import a VPN file) without scrolling the page.
        assert wait_for(lambda: node(shell, "Office", ("label",)) is not None)
        assert wait_for(lambda: node(shell, "Work", ("label",)) is not None)
        tab_to(shell, "Remove", ("button",), forward=True)
        shell.key("Return")
        assert wait_for(lambda: node(shell, "Office", ("label",)) is None), "first VPN removed"
        assert wait_for(lambda: (f := focused_node(shell)) is not None and f["name"] == "Remove"), (
            f"focus did not move to replacement Remove button: {focused_node(shell)!r}"
        )
        vpn_heading = node(shell, "VPNs", ("label",))
        assert vpn_heading is not None
        vpn_y_before = extents(vpn_heading)[1]

        shell.key("Return")
        assert wait_for(lambda: node(shell, "No VPN set up", ("label",)) is not None), "last VPN removed"
        empty_focus = focused_node(shell)
        assert empty_focus is not None, "removing last row cleared keyboard focus"
        assert empty_focus["role"] != "text", f"removing last row jumped focus into a text field: {empty_focus!r}"
        assert empty_focus["name"] == "VPNs", f"removing last row did not keep focus at the VPNs list: {empty_focus!r}"
        vpn_heading_after = node(shell, "VPNs", ("label",))
        assert vpn_heading_after is not None
        assert abs(extents(vpn_heading_after)[1] - vpn_y_before) <= 8, (
            f"page scrolled unexpectedly after removing last row: {vpn_y_before} -> {extents(vpn_heading_after)[1]}"
        )

        # 3. Reordering an Items list twice with the keyboard keeps focus on the Move button across both presses.
        shell.configure(
            CONFIG.replace(
                'pinned = ["test-browser.desktop", "test-calculator.desktop"]',
                'pinned = ["test-browser.desktop", "test-calculator.desktop", "test-terminal.desktop"]',
            )
        )
        open_page(shell, "dock", "Pinned apps, left to right")
        assert wait_for(lambda: node(shell, "Move test-terminal.desktop up", ("button",)) is not None)
        tab_to(shell, "Move test-terminal.desktop up", ("button",))
        shell.key("Return")

        def pinned() -> list[str]:
            return list(tomllib.loads((run.home / WRITTEN[0]).read_text(encoding="utf-8"))["dock"]["pinned"])

        assert wait_for(
            lambda: pinned() == ["test-browser.desktop", "test-terminal.desktop", "test-calculator.desktop"]
        ), f"first Move up press reordered list: {pinned()!r}"
        after_move = focused_node(shell)
        assert after_move is not None, "Move up cleared keyboard focus after first press"
        assert after_move["name"] == "Move test-terminal.desktop up", (
            f"Move up lost focus after first press: {after_move!r}"
        )
        shell.key("Return")
        assert wait_for(
            lambda: pinned() == ["test-terminal.desktop", "test-browser.desktop", "test-calculator.desktop"]
        ), f"second Move up press worked without re-focusing: {pinned()!r}"


def test_held_enter_on_uninstall_does_not_confirm_really_uninstall(tmp_path: Path) -> None:
    """Holding Return or double-clicking Uninstall never auto-confirms Really uninstall (#362, #363)."""
    home = tmp_path / "home"
    prepare_home(home)
    uninstall_log = tmp_path / "compat-uninstall.log"
    fake_compat = (
        f'#!/bin/sh\nprintf "%s\\n" "$*" >> "{uninstall_log}"\n'
        'for arg in "$@"; do\n'
        '  case "$arg" in\n'
        '    *.viewer) rm -f "$XDG_DATA_HOME/applications/neodesk-android-$arg.desktop" ;;\n'
        "  esac\n"
        "done\n"
        "exit 0\n"
    )
    demo_desktop = "[Desktop Entry]\nType=Application\nName=Demo Viewer\nExec=/bin/true\n"
    second_desktop = "[Desktop Entry]\nType=Application\nName=Second Viewer\nExec=/bin/true\n"
    with (
        scenery(tmp_path) as world,
        running(
            tmp_path,
            CONFIG,
            extra_env=world.env(),
            apps={
                "neodesk-android-demo.viewer.desktop": demo_desktop,
                "neodesk-android-second.viewer.desktop": second_desktop,
            },
            programs=programs() | {"neodesk-compat": fake_compat},
            prepare=world.prepare,
        ) as shell,
    ):
        shell.pointer(*PARK)
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))
        open_page(shell, "installed-apps", "Search apps")
        assert wait_for(lambda: node(shell, "Demo Viewer", ("label",)) is not None)
        assert wait_for(lambda: node(shell, "Second Viewer", ("label",)) is not None)
        # Backward Tab reaches the last row ("Second Viewer") first.
        tab_to(shell, "Uninstall Second Viewer", ("button",))

        # 1. Hold Return down past Sway's 600 ms key-repeat delay: repeat events must NOT confirm Really uninstall.
        shell.key_down("Return")
        try:
            assert wait_for(lambda: node(shell, "Really uninstall Second Viewer", ("button",)) is not None), (
                "first press armed Really uninstall"
            )
            time.sleep(1.0)
        finally:
            shell.key_up("Return")

        assert not uninstall_log.exists(), f"held Return auto-confirmed uninstall: {uninstall_log.read_text()}"
        cur = focused_node(shell)
        assert cur is not None, "Really uninstall cleared keyboard focus"
        assert cur["name"] == "Really uninstall Second Viewer", f"Really uninstall lost keyboard focus: {cur!r}"
        # The notice belongs to the question, which waits as long as its button has the keyboard (#391): both stay
        # longer than a notice does on its own.
        question = "Press Really uninstall to remove Second Viewer"
        assert wait_for(lambda: node(shell, question, ("label",)) is not None)
        time.sleep(6.0)
        assert node(shell, question, ("label",)) is not None, "the notice went while its button still asks"
        assert node(shell, "Really uninstall Second Viewer", ("button",)) is not None, (
            "the focused button stopped asking"
        )

        # A fresh Return press after release confirms the uninstall.
        shell.key("Return")
        assert wait_for(
            lambda: uninstall_log.exists() and "second.viewer" in uninstall_log.read_text(encoding="utf-8")
        ), "fresh Return press did not confirm Really uninstall"
        assert wait_for(lambda: node(shell, "Second Viewer", ("label",)) is None), (
            "Second Viewer row left after uninstall"
        )
        # What was done is said, and the notice dismisses itself after ~4.3 s (#363).
        assert wait_for(lambda: node(shell, "Second Viewer was removed", ("label",)) is not None)
        assert wait_for(
            lambda: node(shell, "Second Viewer was removed", ("label",)) is None,
            timeout=8.0,
        ), "informational banner did not auto-dismiss (#363)"

        # 2. Double-clicking Uninstall (two follow-up clicks at 80 ms and 180 ms with 1 px pointer jitter so GTK4
        # immediately re-picks the newly inserted Really uninstall button, well within GTK's 400 ms
        # gtk-double-click-time) must NOT confirm Really uninstall; a deliberate click after the window confirms it.
        time.sleep(0.55)
        shot = shell.screen()
        red_pts = [
            (x, y)
            for y in range(120, 740, 2)
            for x in range(380, 1140, 2)
            if (px := shot.at(x, y))[0] > 180 and px[0] - px[1] > 50 and px[0] - px[2] > 50
        ]
        assert red_pts, "Demo Viewer red Uninstall button pixels were not found on screen"
        bx0, bx1 = min(x for x, _ in red_pts), max(x for x, _ in red_pts)
        by0, by1 = min(y for _, y in red_pts), max(y for _, y in red_pts)
        cx, cy = (bx0 + bx1) / 2, (by0 + by1) / 2

        shell.click(cx, cy)
        time.sleep(0.08)
        shell.click(cx + 1, cy)
        time.sleep(0.10)
        shell.click(cx + 2, cy)
        time.sleep(0.25)
        assert "demo.viewer" not in uninstall_log.read_text(encoding="utf-8"), (
            f"double-click auto-confirmed uninstall: {uninstall_log.read_text(encoding='utf-8')!r}"
        )
        assert wait_for(lambda: node(shell, "Really uninstall Demo Viewer", ("button",)) is not None), (
            "double-click cleared Really uninstall"
        )
        time.sleep(0.45)
        shell.click(cx + 2, cy)
        assert wait_for(lambda: "demo.viewer" in uninstall_log.read_text(encoding="utf-8")), (
            "deliberate click after double-click window did not confirm Really uninstall"
        )


def test_the_app_list_follows_the_search_while_typing(tmp_path: Path) -> None:
    """The list narrows with every letter, without Enter; Esc empties the search, and once more closes (#443)."""
    home = tmp_path / "home"
    prepare_home(home)
    apps = {
        f"neodesk-android-{name.split()[0].lower()}.viewer.desktop": (
            f"[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/true\n"
        )
        for name in ("Demo Viewer", "Second Viewer")
    }
    with (
        scenery(tmp_path) as world,
        running(
            tmp_path, CONFIG, extra_env=world.env(), apps=apps, programs=programs(), prepare=world.prepare
        ) as shell,
    ):
        open_page(shell, "installed-apps", "Demo Viewer")
        assert node(shell, "Second Viewer", ("label",)) is not None
        tab_to(shell, "Search apps", TEXT_ROLES, forward=True)
        shell.type("s")  # both are found by it: the search looks at the names of their files too ("neodesk-…")
        for typed in ("se", "sec"):
            shell.type(typed[-1])
            assert wait_for(lambda: node(shell, "Demo Viewer", ("label",)) is None), f"{typed!r} still lists the others"
            found = focused_node(shell)
            assert found is not None, "the search lost the keyboard"
            assert (found["name"], found.get("text")) == ("Search apps", typed), f"what was typed changed: {found!r}"
        assert node(shell, "Second Viewer", ("label",)) is not None, "the app that was searched is gone"
        shell.type("zz")
        assert wait_for(lambda: node(shell, "No app matches", ("label",)) is not None), "nothing says that none matches"
        shell.key("Escape")
        assert wait_for(lambda: node(shell, "Demo Viewer", ("label",)) is not None), "Esc did not bring the list back"
        assert node(shell, "Close Settings") is not None, "the first Esc closed Settings"
        shell.key("Escape")
        assert wait_for(lambda: node(shell, "Close Settings") is None), "the second Esc did not close Settings"


def test_messages_clear_and_saved_text_field_updates_while_focused(tmp_path: Path) -> None:
    """Saved focused fields update in place (#364), refused text stays, and errors clear on close/switch (#363)."""
    with session(tmp_path, None) as run:
        shell = run.shell
        # 1. Saved value updates focused text field (#364): surrounding whitespace trimmed by backend shows at once.
        open_page(shell, "about", "Device name")
        type_into(shell, "Device name", "  Study Laptop  ", forward=True)
        assert wait_for(
            lambda: (
                (f := focused_node(shell)) is not None
                and f["name"] == "Device name"
                and f.get("text") == "Study Laptop"
            )
        ), f"saved value did not update focused field: {focused_node(shell)!r}"

        # 2. Refused text stays in focused field (#364), and error clears on page switch and on close/reopen (#363).
        open_page(shell, "wallpaper", "Backdrop color")
        type_into(shell, "Backdrop color", "teal")
        assert wait_for(lambda: node(shell, "teal is not a color like #0d0809", ("label",)) is not None)
        focused = focused_node(shell)
        assert focused is not None, "refused value cleared keyboard focus"
        assert focused["name"] == "Backdrop color", f"refused value moved focus: {focused!r}"
        assert focused.get("text") == "teal", f"refused text did not remain in focused field: {focused!r}"

        # Switching to another page and back clears the old error.
        open_page(shell, "about", "Device name")
        open_page(shell, "wallpaper", "Backdrop color")
        time.sleep(SETTLE_S)
        assert node(shell, "teal is not a color like #0d0809", ("label",)) is None, (
            "error survived switching to another page and back (#363)"
        )

        # Closing Settings and reopening on the same page also clears the old error.
        type_into(shell, "Backdrop color", "teal")
        assert wait_for(lambda: node(shell, "teal is not a color like #0d0809", ("label",)) is not None)
        close(shell)
        open_page(shell, "wallpaper", "Backdrop color")
        time.sleep(SETTLE_S)
        assert node(shell, "teal is not a color like #0d0809", ("label",)) is None, (
            "error came back after closing and reopening Settings (#363)"
        )


def test_settings_search_finds_individual_rows_in_any_word_order_and_opens_them(tmp_path: Path) -> None:
    """Settings search finds individual settings by name/description in any word order and opens their row (#314)."""
    with session(tmp_path, None) as run:
        shell = run.shell
        open_page(shell, "appearance", "Theme")

        # 1. Setting name search: "text size" -> Accessibility -> Text size
        tab_to(shell, "Search settings", TEXT_ROLES)
        shell.type("text size")
        assert wait_for(lambda: node(shell, "Text size, Accessibility", ("list item",)) is not None), (
            "search finds the Text size row on Accessibility"
        )
        shell.key("Return")
        assert wait_for(lambda: node(shell, "Text size") is not None), "activating the result opens Accessibility"

        # 2. Multi-word description search in reversed word order: "rotation screen" -> Display -> Orientation
        tab_to(shell, "Search settings", TEXT_ROLES)
        shell.key("Escape")
        shell.type("rotation screen")
        assert wait_for(lambda: node(shell, "Orientation, Display", ("list item",)) is not None), (
            "multi-word any-order search matches Orientation via its 'Screen rotation' description"
        )
        shell.key("Return")
        assert wait_for(lambda: node(shell, "Orientation") is not None), "activating the result opens Display"

        # 3. Advanced setting search: expands Advanced section automatically and shows the row
        tab_to(shell, "Search settings", TEXT_ROLES)
        shell.key("Escape")
        shell.type("login screen theme")
        assert wait_for(lambda: node(shell, "Login screen theme, Lock & login", ("list item",)) is not None), (
            "search finds settings inside Advanced sections"
        )
        shell.key("Return")
        assert wait_for(lambda: node(shell, "Login screen theme") is not None), (
            "activating an Advanced search result opens Lock & login and expands Advanced"
        )

        # 4. Clearing search restores the grouped page list
        tab_to(shell, "Search settings", TEXT_ROLES)
        shell.key("Escape")
        assert wait_for(lambda: node(shell, "Appearance", ("list item",)) is not None), (
            "clearing search returns to the normal sidebar page list"
        )


def test_dropdown_fields_announce_name_and_value_to_screen_readers(tmp_path: Path) -> None:
    """Every drop-down exposes its field name via LabelledBy and its current value via its child label (#315)."""
    with session(tmp_path, None, LAPTOP_AND_ACER) as run:
        shell = run.shell
        open_page(shell, "display", "Resolution")
        for field_name, value in (
            ("Display", "Apple Computer Inc Color LCD"),
            ("Resolution", "2560 \u00d7 1600"),
            ("Refresh rate", "60 Hz"),
            ("Scale", "200%"),
            ("Orientation", "Landscape (Normal)"),
        ):

            def has_named_dropdown(name: str = field_name) -> bool:
                return (
                    node(shell, name, ("combo box",)) is not None and node(shell, name, ("toggle button",)) is not None
                )

            def has_value_label(text: str = value) -> bool:
                return node(shell, text, VALUE_LABEL) is not None

            assert wait_for(has_named_dropdown), (
                f"combo box / toggle button {field_name!r} missing from AT-SPI2 tree: "
                f"{[n['name'] for n in shell.tree() if n['role'] == 'combo box' and n['showing']]}"
            )
            assert node(shell, value, ("combo box",)) is None, (
                f"{field_name} combo box must report field name, not bare value {value!r}"
            )
            assert wait_for(has_value_label), f"{field_name} value label {value!r} missing from AT-SPI2 tree"
        choose(shell, "Display", "Down")
        assert wait_for(lambda: node(shell, "1920 \u00d7 1080", VALUE_LABEL) is not None), (
            "Resolution value label did not update after switching monitor"
        )
        assert node(shell, "Resolution", ("combo box",)) is not None, (
            "Resolution combo box must retain its field name after switching monitor"
        )


def test_sound_app_volumes_keep_focus_on_same_stream_when_earlier_stream_ends(tmp_path: Path) -> None:
    """When an earlier stream of the same app ends, focus and keyboard edits stay on the same stream (#362)."""
    home = tmp_path / "home"
    prepare_home(home)
    tools = tmp_path / "tools"
    tools.mkdir()
    dump_path = tmp_path / "pw-dump.json"
    events_path = tmp_path / "pactl-events"
    events_path.write_text("", encoding="utf-8")

    base_nodes = [
        n
        for n in json.loads(PIPEWIRE_DUMP.read_text(encoding="utf-8"))
        if not (
            isinstance(n, dict)
            and ((n.get("info") or {}).get("props") or {}).get("media.class") == "Stream/Output/Audio"
        )
    ]

    def stream_node(node_id: int) -> dict[str, Any]:
        return {
            "id": node_id,
            "type": "PipeWire:Interface:Node",
            "info": {
                "props": {
                    "media.class": "Stream/Output/Audio",
                    "node.name": f"player-{node_id}",
                    "application.name": "Player",
                },
                "params": {"Props": [{"volume": 1.0}, {"channelVolumes": [1.0, 1.0], "mute": False}]},
            },
        }

    def write_streams(ids: list[int]) -> None:
        tmp = dump_path.with_suffix(".tmp")
        tmp.write_text(json.dumps(base_nodes + [stream_node(i) for i in ids]), encoding="utf-8")
        tmp.replace(dump_path)

    write_streams([71, 72, 73])
    stand_ins = programs()
    stand_ins["pw-dump"] = f"#!/bin/sh\ncat '{dump_path}'\n"
    stand_ins["pactl"] = (
        "#!/bin/sh\n"
        'if [ "$1" = subscribe ]; then exec /usr/bin/python3 -u -c '
        '\'import sys, time; f = open(sys.argv[1], encoding="utf-8")\n'
        "while True:\n"
        "    line = f.readline()\n"
        '    if line: print(line, end="", flush=True)\n'
        "    else: time.sleep(0.05)' "
        f"'{events_path}'; fi\n"
        "exit 0\n"
    )
    with (
        scenery(tmp_path) as world,
        running(
            tmp_path,
            CONFIG,
            extra_env=world.env() | {"NEODESK_TEST_TOOLS": str(tools)},
            programs=stand_ins,
            prepare=world.prepare,
        ) as shell,
    ):
        open_page(shell, "sound", "Output device")
        assert wait_for(lambda: node(shell, "Advanced Sound settings") is not None)
        assert shell.act("Advanced Sound settings")
        assert wait_for(lambda: node(shell, "Player 2", ("slider",)) is not None)
        assert wait_for(lambda: node(shell, "Player 3", ("slider",)) is not None)

        # Focus Player 2 (stream 72) and nudge its volume down once.
        tab_to(shell, "Player 2", ("slider",))
        shell.key("Left")

        def vol_targets() -> list[str]:
            return [c[1] for c in calls(tools, "wpctl") if len(c) >= 3 and c[0] == "set-volume"]

        assert wait_for(lambda: vol_targets() == ["72"]), f"expected stream 72 first: {vol_targets()!r}"

        # Wait past SoundPage's 250 ms pw-dump snapshot TTL, then end stream 71 so streams 72 and 73 renumber.
        time.sleep(0.35)
        write_streams([72, 73])
        with events_path.open("a", encoding="utf-8") as fh:
            fh.write("Event 'remove' on sink-input #71\n")
            fh.flush()

        assert wait_for(lambda: node(shell, "Player 3", ("slider",)) is None), "Player 3 row disappeared"
        assert wait_for(lambda: (f := focused_node(shell)) is not None and f["name"] == "Player 1"), (
            f"focus did not stay on stream 72 as Player 1: {focused_node(shell)!r}"
        )

        # Pressing Left again with zero clicks must keep adjusting stream 72, never jumping to stream 73.
        shell.key("Left")
        assert wait_for(lambda: len(vol_targets()) >= 2), f"second Left never invoked wpctl: {vol_targets()!r}"
        assert vol_targets() == ["72", "72"], (
            f"after earlier stream ended, keyboard adjusted wrong stream: {vol_targets()!r}"
        )


def test_installed_apps_really_uninstall_disarms_and_keeps_modify_aligned(tmp_path: Path) -> None:
    """Installed apps disarms Really uninstall on page switch, close, and expiry without shifting Modify (#391)."""
    with session(tmp_path, None) as run:
        shell = run.shell
        apps_dir = tmp_path / "data" / "applications"
        apps_dir.mkdir(parents=True, exist_ok=True)
        (apps_dir / "neodesk-win-demo.desktop").write_text(
            "[Desktop Entry]\nType=Application\nName=Demo App\nExec=/usr/bin/true\nIcon=application-x-executable\n",
            encoding="utf-8",
        )

        open_page(shell, "installed-apps", "Uninstall Demo App")
        modify_before = node(shell, "Modify", ("button",))
        uninstall_before = node(shell, "Uninstall Demo App", ("button",))
        assert modify_before is not None
        assert uninstall_before is not None
        assert modify_before["extents"][1] == uninstall_before["extents"][1]
        assert node(shell, "Really uninstall", ("label",)) is None, "hidden sizing label must not show in AT-SPI"

        # 1. Arming Really uninstall keeps Modify at the exact same x/width and preserves button width.
        assert shell.act("Uninstall Demo App", "button")
        assert wait_for(lambda: node(shell, "Really uninstall Demo App", ("button",)) is not None)
        assert wait_for(lambda: node(shell, "Press Really uninstall to remove Demo App", ("label",)) is not None)
        modify_after = node(shell, "Modify", ("button",))
        really_btn = node(shell, "Really uninstall Demo App", ("button",))
        assert modify_after is not None
        assert really_btn is not None
        assert modify_after["extents"][0] == modify_before["extents"][0], (
            f"Modify shifted horizontally: before={modify_before['extents']} after={modify_after['extents']}"
        )
        assert really_btn["extents"][2] == uninstall_before["extents"][2], (
            f"Uninstall button width changed: before={uninstall_before['extents']} after={really_btn['extents']}"
        )

        # 2. Switching away to another page and back disarms Really uninstall and clears the banner.
        open_page(shell, "about", "Device name")
        open_page(shell, "installed-apps", "Uninstall Demo App")
        assert node(shell, "Really uninstall Demo App", ("button",)) is None
        assert node(shell, "Press Really uninstall to remove Demo App", ("label",)) is None

        # 3. Closing and reopening Settings disarms Really uninstall and clears the banner.
        assert shell.act("Uninstall Demo App", "button")
        assert wait_for(lambda: node(shell, "Really uninstall Demo App", ("button",)) is not None)
        shell.key("Escape")
        assert wait_for(lambda: node(shell, "Close Settings") is None)
        open_page(shell, "installed-apps", "Uninstall Demo App")
        assert node(shell, "Really uninstall Demo App", ("button",)) is None
        assert node(shell, "Press Really uninstall to remove Demo App", ("label",)) is None

        # 4. Clicking Modify on the row also disarms Really uninstall immediately.
        assert shell.act("Uninstall Demo App", "button")
        assert wait_for(lambda: node(shell, "Really uninstall Demo App", ("button",)) is not None)
        assert shell.act("Modify", "button")
        assert wait_for(lambda: node(shell, "Uninstall Demo App", ("button",)) is not None)
        assert node(shell, "Really uninstall Demo App", ("button",)) is None

        # 5. Letting the confirmation notice expire (pointer parked & focus elsewhere) disarms automatically.
        assert shell.act("Uninstall Demo App", "button")
        assert wait_for(lambda: node(shell, "Really uninstall Demo App", ("button",)) is not None)
        assert wait_for(lambda: node(shell, "Press Really uninstall to remove Demo App", ("label",)) is not None)
        assert wait_for(lambda: node(shell, "Uninstall Demo App", ("button",)) is not None, timeout=8.0), (
            "Really uninstall did not disarm automatically after confirmation expiry"
        )
        assert node(shell, "Really uninstall Demo App", ("button",)) is None
        assert wait_for(lambda: node(shell, "Press Really uninstall to remove Demo App", ("label",)) is None)

        # 6. Rapidly clicking Uninstall three times 350 ms apart arms Really uninstall and must NOT uninstall (#391).
        # Locate the rendered .settings-danger button directly on screen (GTK AT-SPI extents omit CSS padding).
        screen = shell.screen()
        danger_px = [
            (x, y)
            for y in range(200, 450)
            for x in range(800, 1200)
            if screen.at(x, y)[0] > 200 and screen.at(x, y)[1] < 150 and screen.at(x, y)[2] < 160
        ]
        assert danger_px, "could not locate rendered Uninstall button on screen"
        cx = (min(x for x, _ in danger_px) + max(x for x, _ in danger_px)) // 2
        cy = (min(y for _, y in danger_px) + max(y for _, y in danger_px)) // 2
        shell.click(cx, cy)
        time.sleep(0.35)
        shell.click(cx, cy)
        time.sleep(0.35)
        shell.click(cx, cy)
        assert wait_for(lambda: node(shell, "Really uninstall Demo App", ("button",)) is not None)
        assert wait_for(lambda: node(shell, "Press Really uninstall to remove Demo App", ("label",)) is not None)
        time.sleep(0.6)
        assert node(shell, "Really uninstall Demo App", ("button",)) is not None, (
            "three rapid clicks 350 ms apart must leave Really uninstall armed without starting uninstall"
        )
        assert (apps_dir / "neodesk-win-demo.desktop").is_file()

        # 7. Moving the pointer away after mouse clicks still auto-disarms (mouse focus is not FOCUS_VISIBLE).
        shell.pointer(*PARK)
        assert wait_for(lambda: node(shell, "Uninstall Demo App", ("button",)) is not None, timeout=8.0), (
            "mouse focus after quick clicks must not prevent Really uninstall from auto-disarming"
        )

        # 8. Arming with a single click and clicking deliberately after gtk-double-click-time proceeds normally.
        shell.click(cx, cy)
        assert wait_for(lambda: node(shell, "Really uninstall Demo App", ("button",)) is not None)
        time.sleep(0.6)
        shell.click(cx, cy)
        shell.pointer(*PARK)
        assert wait_for(lambda: node(shell, "Really uninstall Demo App", ("button",)) is None), (
            "deliberate click after double-click threshold did not invoke Really uninstall"
        )
