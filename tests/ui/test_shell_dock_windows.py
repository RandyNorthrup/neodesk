"""The dock shows the open apps and is where minimised windows wait (owner, 2026-11-29), on Hyprland itself.

The desktop process runs on the real Hyprland nested in the test's Sway (``running(hyprland=…)``, never the owner's);
the open apps are test windows (``pictured_windows.py app``) whose classes name desktop entries, and File Explorer.
What the dock shows is read from its accessibility tree (each tile's description says "Open" or "Minimised") and the
screen (the running badge); where windows are, from Hyprland.

A window is asked to be minimised the ways Hyprland 0.57.1 reports (``minimized>>ADDRESS,1``): a taskbar's request over
wlr-foreign-toplevel-management (``examples/test_foreign_minimise.rs``; an X11 app's own request takes the same path,
and the test session has no X server). A Wayland app's own request (xdg-toplevel ``set_minimized``) is not reported at
all by Hyprland 0.57.1, so nothing outside the compositor can act on it.
"""

import contextlib
import functools
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk import ipc
from neodesk.theme import model
from tests.ui import explorer_driver, hyprland_nest
from tests.ui.explorer_driver import explorer_built
from tests.ui.orb_states import FULLSCREEN_CLASS, fullscreen, locked, orb
from tests.ui.shell_driver import INPUT, Screen, Shell, extents, running, wait_for
from tests.ui.test_shell_dock import QUIET, config, frame

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

pytestmark = [pytest.mark.ui, pytest.mark.gpu, pytest.mark.usefixtures("native_built", "explorer_built")]
__all__ = ["explorer_built"]

ROOT = Path(__file__).resolve().parents[2]
FOREIGN_MINIMISE = INPUT.with_name("test_foreign_minimise")
MINIMISED = "special:minimized"
EDITOR = "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=/usr/bin/true\nIcon=accessories-text-editor\n"
EXPLORER_ENTRY = ROOT / "data" / "applications" / "org.neodesk.FileExplorer.desktop"
APPS = {"test-editor.desktop": EDITOR, EXPLORER_ENTRY.name: EXPLORER_ENTRY.read_text(encoding="utf-8")}
PINS = '[dock]\npinned = ["test-calculator.desktop", "test-browser.desktop"]\n'
GREY = '[wallpaper]\nmode = "colour"\ncolour = "#808080"\n'
CALCULATOR, BROWSER, EDITOR_NAME, EXPLORER = "Calculator", "Test Browser", "Text Editor", "File Explorer"
NAMES = {CALCULATOR, BROWSER, EDITOR_NAME, EXPLORER, FULLSCREEN_CLASS, "All applications"}
OPEN, HIDDEN = "Open", "Minimised"
ACCENT = model.builtin("rose-gold").accent
BADGE_BELOW_CENTRE = 22  # logical pixels from a 56 px tile's centre to its badge's (half the tile, less inset and half)
NEAR, FAR = 40, 80  # a colour this close to the accent is the badge; this far, not
TILE_SIZES = (40, 72)  # the [dock] tile_size range's ends (default 56)
BADGE_WIDTH, BADGE_HEIGHT = 0.25, 0.07  # the running badge's share of its tile (crates/neodesk-shell dock/window.rs)
LOWER_PART = 0.75  # the badge is in the tile's lowest quarter (the icon above it)
ICON_WHITE = 200  # every channel at least this: the test icon's white page
SHARE_SLACK = 0.04  # a share measured on screen is this close (edges anti-aliased over two screen pixels)
SETTLE_S = 1.0  # the burst is over; a key had time to act
SUPER = 64  # Hyprland's modmask for Super (Mod4)
# The desktop process binds its own keys in its generated file and asks Hyprland to reload: the nested Hyprland loads
# that file as the owner's hyprland.lua does (once it is there), and hyprctl is the real one, for this Hyprland only.
REAL_HYPRCTL = {"hyprctl": f'#!/bin/sh\nexec {hyprland_nest.HYPRCTL} "$@"\n'}


type Tree = list[dict[str, object]]


def clients(shell: Shell) -> list[dict[str, object]]:
    return list(json.loads(shell.hyprctl("-j", "clients")))


def workspace_of(shell: Shell, address: str) -> str | None:
    found = [c for c in clients(shell) if c["address"] == address]
    return str(found[0]["workspace"]["name"]) if found else None  # type: ignore[index]


def active(shell: Shell) -> str:
    return str(json.loads(shell.hyprctl("-j", "activewindow")).get("address", ""))


def is_active(shell: Shell, address: str) -> bool:
    return active(shell) == address


def dispatch(shell: Shell, code: str) -> None:
    assert shell.hyprctl("dispatch", code).strip() == "ok", code


def show_workspace(shell: Shell, number: int) -> None:
    dispatch(shell, f"hl.dsp.focus({{ workspace = {number} }})")
    assert wait_for(lambda: json.loads(shell.hyprctl("-j", "activeworkspace"))["name"] == str(number))


def focus(shell: Shell, address: str) -> None:
    dispatch(shell, f'hl.dsp.focus({{ window = "address:{address}" }})')
    assert wait_for(lambda: active(shell) == address)


@contextlib.contextmanager
def app_window(shell: Shell, klass: str, title: str) -> Iterator[str]:
    """A window of app ``klass`` called ``title`` while inside: its address."""
    window = subprocess.Popen(  # noqa: S603 - our interpreter and our own test client
        [sys.executable, "-m", "tests.ui.pictured_windows", "app", klass, title],
        env=shell.env | {"PYTHONPATH": f"{ROOT}:{ROOT / 'src'}"},
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert window.stdout is not None
        assert window.stdout.readline().strip() == "ready"
        assert wait_for(lambda: any(c["title"] == title for c in clients(shell)))
        yield next(str(c["address"]) for c in clients(shell) if c["title"] == title)
    finally:
        assert window.stdin is not None
        window.stdin.close()
        window.wait(timeout=hyprland_nest.START_S)


def taskbar_minimises(shell: Shell, klass: str, title: str | None = None) -> None:
    """A taskbar asks Hyprland to minimise app ``klass``'s windows (only the one called ``title``, if given)."""
    done = subprocess.run(  # noqa: S603 - the repository's own test tool
        [str(FOREIGN_MINIMISE), klass, *([title] if title else [])],
        env=shell.env,
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    assert (done.returncode, done.stdout.strip()) == (0, "ok"), done


def tiles(tree: Tree) -> list[tuple[str, str]]:
    """The open dock's tiles, left to right: each one's name and description."""
    shown = [n for n in tree if n["showing"] and n["role"] == "button" and n["name"] in NAMES]
    return [(str(n["name"]), str(n["description"])) for n in sorted(shown, key=lambda n: extents(n)[0])]


def opened(shell: Shell, wanted: list[tuple[str, str]]) -> bool:
    """Open the dock and see whether it shows ``wanted``; closed again if not."""
    if shell.request("dock", action="toggle") != {"open": True}:
        assert shell.request("dock", action="toggle") == {"open": True}
    if wait_for(lambda: tiles(shell.tree()) == wanted, timeout=5):
        return True
    assert shell.request("dock", action="toggle") == {"open": False}
    return False


def arc_shows(shell: Shell, wanted: list[tuple[str, str]]) -> None:
    """The open dock shows ``wanted`` (once Hyprland's events have reached it); left open."""
    assert wait_for(lambda: opened(shell, wanted)), f"the arc: {tiles(shell.tree())}, not {wanted}"


def close_dock(shell: Shell) -> None:
    if shell.request("dock", action="toggle") != {"open": False}:
        assert shell.request("dock", action="toggle") == {"open": False}
    assert wait_for(lambda: tiles(shell.tree()) == [])


def own_keys(tmp_path: Path) -> str:
    """The nested Hyprland's configuration line that loads NeoDesk's generated settings of the test's home.

    The home gets a hyprland.lua, as the owner's has (NeoDesk changes Hyprland's settings only beside one); the nested
    Hyprland reads its own configuration, which loads the generated file once it is there.
    """
    config = tmp_path / "home" / ".config" / "hypr" / "hyprland.lua"
    config.parent.mkdir(parents=True)
    config.write_text("-- the test home's\n", encoding="utf-8")
    generated = tmp_path / "home" / ".config" / "neodesk" / "generated" / "hyprland-settings.lua"
    return f'pcall(dofile, "{generated}")\n'


def super_m_bound(shell: Shell) -> bool:
    return any(b.get("key") == "M" and b.get("modmask") == SUPER for b in json.loads(shell.hyprctl("-j", "binds")))


def active_workspace(shell: Shell) -> str:
    return str(json.loads(shell.hyprctl("-j", "activeworkspace"))["name"])


def badge_colour(shell: Shell, screen: Screen, name: str) -> tuple[int, int, int]:
    """The colour where tile ``name``'s running badge goes (the open dock, on the scale-2 screen)."""
    tree = shell.tree()
    fx, fy, _w, _h = frame(tree)
    node = next(n for n in tree if n["showing"] and n["role"] == "button" and n["name"] == name)
    x, y, width, height = extents(node)
    centre_x, centre_y = fx + x + width / 2, fy + y + height / 2 + BADGE_BELOW_CENTRE
    return screen.at(round(centre_x * hyprland_nest.SCALE), round(centre_y * hyprland_nest.SCALE))


def distance(colour: tuple[int, int, int]) -> int:
    return max(abs(colour[0] - ACCENT.r), abs(colour[1] - ACCENT.g), abs(colour[2] - ACCENT.b))


def test_open_apps_have_tiles_with_badges_and_minimised_ones_come_back_onto_the_workspace_shown(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, GREY), hyprland="", apps=APPS) as shell:
        arc_shows(shell, [(CALCULATOR, ""), ("All applications", ""), (BROWSER, "")])
        close_dock(shell)
        with app_window(shell, "test-calculator", "Sums") as sums, app_window(shell, "test-editor", "Notes") as notes:
            # pinned apps keep their places; the open editor takes the left end (a tie); both carry the badge
            arc_shows(shell, [(EDITOR_NAME, OPEN), (CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            time.sleep(SETTLE_S)  # past the burst
            screen = shell.screen()
            assert distance(badge_colour(shell, screen, CALCULATOR)) <= NEAR, "a pinned open app has the badge"
            assert distance(badge_colour(shell, screen, EDITOR_NAME)) <= NEAR, "so does an unpinned one"
            assert distance(badge_colour(shell, screen, BROWSER)) >= FAR, "a pinned app with no window has none"
            close_dock(shell)

            taskbar_minimises(shell, "test-editor")
            assert wait_for(lambda: workspace_of(shell, notes) == MINIMISED), "hidden into the dock"
            arc_shows(shell, [(EDITOR_NAME, HIDDEN), (CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            close_dock(shell)

            show_workspace(shell, 2)
            arc_shows(shell, [(EDITOR_NAME, HIDDEN), (CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            assert shell.act(EDITOR_NAME, "button")
            assert wait_for(lambda: workspace_of(shell, notes) == "2"), "back onto the workspace shown, not 1"
            assert wait_for(lambda: active(shell) == notes), "with the keyboard"
            assert wait_for(lambda: tiles(shell.tree()) == []), "the dock folds"

            arc_shows(shell, [(EDITOR_NAME, OPEN), (CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            assert shell.act(CALCULATOR, "button")
            assert wait_for(lambda: active(shell) == sums), "an open app's window is focused"
            assert workspace_of(shell, sums) == "1", "where it is"
            assert shell.launches() == [], "nothing was started"
        arc_shows(shell, [(CALCULATOR, ""), ("All applications", ""), (BROWSER, "")])  # the editor closed: gone
        assert shell.act(CALCULATOR, "button")
        assert wait_for(lambda: len(shell.launches()) == 1), "an app with no window starts"


def test_an_app_with_several_windows_brings_back_the_one_used_last(tmp_path: Path) -> None:
    # all on one workspace: showing another workspace focuses its last window, which counts as using it
    with (
        running(tmp_path, config(PINS, QUIET, GREY), hyprland="", apps=APPS) as shell,
        app_window(shell, "test-editor", "Elsewhere") as other,
        app_window(shell, "test-calculator", "First") as first,
        app_window(shell, "test-calculator", "Second") as second,
    ):
        for used_last in (first, second, first):
            focus(shell, used_last)
            focus(shell, other)  # another app has the keyboard: the dock picks the calculator used last
            arc_shows(shell, [(EDITOR_NAME, OPEN), (CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            assert shell.act(CALCULATOR, "button")
            assert wait_for(functools.partial(is_active, shell, used_last)), f"the one used last ({used_last})"
        # the one not focused first, so the one used last stays so (minimising the focused one focuses another)
        taskbar_minimises(shell, "test-calculator", "Second")
        assert wait_for(lambda: workspace_of(shell, second) == MINIMISED)
        taskbar_minimises(shell, "test-calculator", "First")
        assert wait_for(lambda: workspace_of(shell, first) == MINIMISED)
        arc_shows(shell, [(EDITOR_NAME, OPEN), (CALCULATOR, HIDDEN), ("All applications", ""), (BROWSER, "")])
        show_workspace(shell, 4)
        assert shell.act(CALCULATOR, "button")
        assert wait_for(lambda: workspace_of(shell, first) == "4"), "the minimised one used last comes back"
        assert workspace_of(shell, second) == MINIMISED, "the other waits"


type Box = tuple[int, int, int, int]  # left, top, right, bottom (inclusive), in screen pixels


def bounds(screen: Screen, area: Box, wanted: Callable[[tuple[int, int, int]], bool]) -> Box | None:
    """The smallest box around the pixels in ``area`` whose colour is ``wanted`` (None: there are none)."""
    left, top, right, bottom = area
    found = [(x, y) for y in range(top, bottom + 1) for x in range(left, right + 1) if wanted(screen.at(x, y))]
    if not found:
        return None
    xs, ys = [x for x, _y in found], [y for _x, y in found]
    return min(xs), min(ys), max(xs), max(ys)


def shares(shell: Shell, name: str) -> dict[str, float]:
    """Tile ``name`` of the open dock, measured on screen as a share of its width: its icon's and badge's sizes.

    The tile's box is its accessible extents; the icon is the white of the test icon (the theme's missing-image page:
    the test session has no icon theme), the badge is the accent pill in the tile's lower part.
    """
    tree, screen = shell.tree(), shell.screen()
    fx, fy, _w, _h = frame(tree)
    node = next(n for n in tree if n["showing"] and n["role"] == "button" and n["name"] == name)
    x, y, width, height = extents(node)
    scale = hyprland_nest.SCALE
    left, top = round((fx + x) * scale), round((fy + y) * scale)
    area = (left, top, left + round(width * scale) - 1, top + round(height * scale) - 1)
    lower = (left, top + round(height * scale * LOWER_PART), area[2], area[3])
    icon = bounds(screen, area, lambda c: min(c) >= ICON_WHITE)
    badge = bounds(screen, lower, lambda c: distance(c) <= NEAR)
    assert icon is not None, f"{name} shows its icon"
    assert badge is not None, f"{name} shows its badge"
    across = width * scale
    return {
        "tile": float(width),
        "icon": (icon[2] - icon[0] + 1) / across,
        "icon centre": ((icon[0] + icon[2]) / 2 - area[0]) / across,
        "badge": (badge[2] - badge[0] + 1) / across,
        "badge height": (badge[3] - badge[1] + 1) / across,
    }


def test_the_tile_size_sizes_each_tile_as_a_whole(tmp_path: Path) -> None:
    """Owner, 2026-11-30: the tile size is the whole tile's: its icon and running badge keep their share of it."""
    sized = functools.partial(config, PINS, QUIET, GREY, "[dock]\nmagnify = false\n")
    with (
        running(tmp_path, sized("[dock]\ntile_size = 40\n"), hyprland="", apps=APPS) as shell,
        app_window(shell, "test-calculator", "Sums"),
    ):
        measured = {}
        for size in TILE_SIZES:
            shell.configure(sized(f"[dock]\ntile_size = {size}\n"))
            arc_shows(shell, [(CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            time.sleep(SETTLE_S)  # past the burst
            measured[size] = shares(shell, CALCULATOR)
            close_dock(shell)
        small, large = (measured[size] for size in TILE_SIZES)
        for size, found in measured.items():
            assert abs(found["tile"] - size) <= 1, f"the tile is {size} px wide: {found}"
            assert abs(found["badge"] - BADGE_WIDTH) <= SHARE_SLACK, f"at {size} the badge is a quarter: {found}"
            assert abs(found["badge height"] - BADGE_HEIGHT) <= SHARE_SLACK, f"at {size}: {found}"
            assert abs(found["icon centre"] - 0.5) <= SHARE_SLACK, f"at {size} the icon is centred: {found}"
        assert abs(small["icon"] - large["icon"]) <= SHARE_SLACK, f"the icon keeps its share: {small} {large}"
        assert abs(small["badge"] - large["badge"]) <= SHARE_SLACK, f"so does the badge: {small} {large}"


@contextlib.contextmanager
def explorer(shell: Shell, tmp_path: Path) -> Iterator[subprocess.Popen[bytes]]:
    """File Explorer on the session's Hyprland while inside."""
    explorer_driver.lay_out_home(shell.home)
    # File Explorer asks Hyprland where its window is through hyprctl: the real one, in front of the test's stub, for
    # this private nested Hyprland only
    tools = tmp_path / "nest-tools"
    tools.mkdir()
    assert hyprland_nest.HYPRCTL is not None
    (tools / "hyprctl").symlink_to(hyprland_nest.HYPRCTL)
    env = shell.env | {
        "PATH": f"{tools}{os.pathsep}{shell.env['PATH']}",
        "XDG_DATA_DIRS": f"{shell.data}{os.pathsep}{explorer_driver.SYSTEM_DATA}",
        "GDK_BACKEND": "wayland",
    }
    process = subprocess.Popen([str(explorer_driver.BINARY), "--open"], env=env)  # noqa: S603 - our binary
    try:
        yield process
    finally:
        process.terminate()
        process.wait(timeout=hyprland_nest.START_S)


def explorers(shell: Shell) -> list[str]:
    return [str(c["address"]) for c in clients(shell) if c["class"] == "org.neodesk.FileExplorer"]


def test_file_explorer_minimises_into_the_dock_and_follows_its_restore(tmp_path: Path) -> None:
    with (
        running(tmp_path, config(PINS, QUIET, GREY), hyprland="", apps=APPS) as shell,
        explorer(shell, tmp_path) as process,
    ):
        assert wait_for(lambda: len(explorers(shell)) == 1), "File Explorer opened"
        [window] = explorers(shell)
        minimise = subprocess.run(  # noqa: S603 - our interpreter and the repository's own script
            [sys.executable, str(explorer_driver.ATSPI_CLI), str(process.pid), "act", "Minimize"],
            env=shell.env,
            capture_output=True,
            text=True,
            timeout=explorer_driver.REQUEST_TIMEOUT_S * 3,
            check=False,
        )
        assert minimise.returncode == 0, minimise.stderr
        assert wait_for(lambda: workspace_of(shell, window) == MINIMISED), "its own button hides it"
        explorer_tile = (EXPLORER, HIDDEN)
        arc_shows(shell, [explorer_tile, (CALCULATOR, ""), ("All applications", ""), (BROWSER, "")])
        close_dock(shell)
        show_workspace(shell, 2)
        arc_shows(shell, [explorer_tile, (CALCULATOR, ""), ("All applications", ""), (BROWSER, "")])
        assert shell.act(EXPLORER, "button")
        assert wait_for(lambda: workspace_of(shell, window) == "2"), "the dock brings it onto the workspace shown"
        # File Explorer knows it is back: `neodesk explorer` opens a new window, it does not take this one away again
        socket = shell.session.runtime_dir / explorer_driver.SOCKET
        ipc.call(socket, ipc.Request("open", {"paths": []}), timeout=explorer_driver.REQUEST_TIMEOUT_S)
        assert wait_for(lambda: len(explorers(shell)) == 2), "a new window"
        assert workspace_of(shell, window) == "2", "the restored one stays"


def test_super_m_minimises_the_focused_window_into_the_dock(tmp_path: Path) -> None:
    """AC-DOCK-10: any window, the last of its workspace or a fullscreen one; never in a locked session."""
    with running(
        tmp_path, config(PINS, QUIET, GREY), hyprland=own_keys(tmp_path), apps=APPS, programs=REAL_HYPRCTL
    ) as shell:
        assert wait_for(functools.partial(super_m_bound, shell)), "the desktop process bound Super+M"
        with app_window(shell, "test-calculator", "Sums") as sums, app_window(shell, "test-editor", "Notes") as notes:
            focus(shell, notes)
            shell.key("m", modifier="super")
            assert wait_for(lambda: workspace_of(shell, notes) == MINIMISED), "the focused window goes into the dock"
            assert workspace_of(shell, sums) == "1", "and only it"
            arc_shows(shell, [(EDITOR_NAME, HIDDEN), (CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            close_dock(shell)
            show_workspace(shell, 2)
            arc_shows(shell, [(EDITOR_NAME, HIDDEN), (CALCULATOR, OPEN), ("All applications", ""), (BROWSER, "")])
            assert shell.act(EDITOR_NAME, "button")
            assert wait_for(lambda: workspace_of(shell, notes) == "2"), "its tile brings it onto the workspace shown"
            assert wait_for(lambda: active(shell) == notes)
            shell.key("m", modifier="super")
            assert wait_for(lambda: workspace_of(shell, notes) == MINIMISED), "the last window of its workspace too"
            assert active_workspace(shell) == "2", "the view stays"
        with fullscreen(shell):
            [covering] = [str(c["address"]) for c in clients(shell) if c["class"] == FULLSCREEN_CLASS]
            focus(shell, covering)
            shell.key("m", modifier="super")
            assert wait_for(lambda: workspace_of(shell, covering) == MINIMISED), "a fullscreen window too"
            arc_shows(shell, [(FULLSCREEN_CLASS, HIDDEN), (CALCULATOR, ""), ("All applications", ""), (BROWSER, "")])
            assert shell.act(FULLSCREEN_CLASS, "button")
            assert wait_for(lambda: workspace_of(shell, covering) == active_workspace(shell)), "and it comes back"
        with app_window(shell, "test-calculator", "Kept") as kept, locked(shell, tmp_path):
            assert wait_for(lambda: orb(shell)["seen"] is False), "the session is locked"
            shell.key("m", modifier="super")
            time.sleep(SETTLE_S)
            assert workspace_of(shell, kept) != MINIMISED, "no key reaches Hyprland's bindings while locked"
