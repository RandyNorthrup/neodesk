# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer on Hyprland itself, nested in the test's Sway (never the owner's): minimise and Mica.

Minimise goes through the shared helper (WIN-02, Q17); Mica is drawn from the wallpaper at the window's place
(THEME-03, Q4).

Minimise moves the window to Hyprland's hidden ``special:minimized`` workspace (``neodesk-core::compositor``);
``neodesk explorer`` with nothing to open brings it back onto the workspace shown now, as the dock does (owner,
2026-11-29; ``test_shell_dock_windows.py`` has the dock's side). Mica: with a
wallpaper red on the left and blue on the right, the backdrop of a floating window on the left is reddish and on the
right bluish, so it shows the part of the wallpaper behind the window.
"""

import contextlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

from tests.images import save_png
from tests.neodesk import ipc
from tests.ui import explorer_driver, hyprland_nest, shell_driver
from tests.ui.explorer_driver import explorer_built
from tests.ui.shell_driver import decode_ppm, wait_for

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = [pytest.mark.ui, pytest.mark.gpu, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

APP_ID = "org.neodesk.FileExplorer"
MINIMISED = "special:minimized"
WALLPAPER = (hyprland_nest.SCREEN[0], hyprland_nest.SCREEN[1])
WINDOW = (560, 420)
LEFT, RIGHT = (40, 200), (680, 200)
SAMPLE = (40, 360)  # a point of the window's backdrop (below the sidebar's items), logical pixels in the window
HUE_MARGIN = 2  # the dominant channel leads by at least this


def wallpaper(path: Path) -> None:
    """Red on the left, blue on the right."""
    width, height = WALLPAPER
    line = bytearray()
    for x in range(width):
        t = x / (width - 1)
        line += bytes((round(255 * (1 - t)), 0, round(255 * t)))
    save_png(width, height, bytes(line) * height, path)


def clients(nest: hyprland_nest.Nest) -> list[dict[str, Any]]:
    """File Explorer's windows, as Hyprland lists them."""
    return [c for c in json.loads(nest.hyprctl("-j", "clients")) if c.get("class") == APP_ID and c["mapped"]]


def client(nest: hyprland_nest.Nest) -> dict[str, Any] | None:
    return next(iter(clients(nest)), None)


def answers(nest: hyprland_nest.Nest) -> bool:
    try:
        return send(nest, "ping") is not None
    except OSError:
        return False


def atspi(process: subprocess.Popen[bytes], env: dict[str, str], *words: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - our interpreter and the repository's own script
        [sys.executable, str(explorer_driver.ATSPI_CLI), str(process.pid), *words],
        env=env,
        capture_output=True,
        text=True,
        timeout=explorer_driver.REQUEST_TIMEOUT_S * 3,
        check=False,
    )


def act(process: subprocess.Popen[bytes], env: dict[str, str], name: str) -> None:
    done = atspi(process, env, "act", name)
    assert done.returncode == 0, done.stderr


def says(process: subprocess.Popen[bytes], env: dict[str, str], words: str) -> bool:
    return words in atspi(process, env, "dump").stdout


def layout_warnings(tmp_path: Path) -> list[str]:
    """What GTK complained of."""
    text = (tmp_path / "explorer.log").read_text(encoding="utf-8", errors="replace")
    return [line for line in text.splitlines() if "Gtk-WARNING" in line or "Gtk-CRITICAL" in line]


def dispatch(nest: hyprland_nest.Nest, code: str) -> None:
    assert nest.hyprctl("dispatch", code).strip() == "ok", code


@contextlib.contextmanager
def explorer_on(
    nest: hyprland_nest.Nest, tmp_path: Path, *, window: bool = True
) -> Iterator[tuple[subprocess.Popen[bytes], dict[str, str]]]:
    home = tmp_path / "home"
    explorer_driver.lay_out_home(home)
    picture = tmp_path / "wallpaper.png"
    wallpaper(picture)
    (home / ".config" / "neodesk").mkdir(parents=True)
    (home / ".config" / "neodesk" / "config.toml").write_text(
        f'[wallpaper]\nmode = "image"\nimage = "{picture}"\n', encoding="utf-8"
    )
    # File Explorer asks Hyprland where its window is through hyprctl: the real one, in front of the test's stub, for
    # this private nested Hyprland only (its instance signature and runtime folder are the test session's)
    tools = tmp_path / "nest-tools"
    tools.mkdir()
    assert hyprland_nest.HYPRCTL is not None
    (tools / "hyprctl").symlink_to(hyprland_nest.HYPRCTL)
    env = nest.env | {
        "PATH": f"{tools}{os.pathsep}{nest.env.get('PATH', os.defpath)}",
        "HOME": str(home),
        "XDG_DATA_DIRS": explorer_driver.SYSTEM_DATA,
        "NO_AT_BRIDGE": "0",
        "GTK_A11Y": "atspi",
        "GDK_BACKEND": "wayland",
    }
    helpers = shell_driver._start_a11y(env)
    with (tmp_path / "explorer.log").open("wb") as log:
        process = subprocess.Popen(  # noqa: S603 - our binary
            [str(explorer_driver.BINARY), *(["--open"] if window else [])],
            env=env,
            stdout=log,
            stderr=subprocess.STDOUT,
        )
    try:
        yield process, env
    finally:
        process.terminate()
        process.wait(timeout=shell_driver.READY_TIMEOUT_S)
        for helper in helpers:
            helper.terminate()
            helper.wait(timeout=shell_driver.READY_TIMEOUT_S)


def hue_lead(nest: hyprland_nest.Nest, window_at: tuple[int, int]) -> int:
    """How far red leads blue at the backdrop sample (negative: blue leads)."""
    screen = decode_ppm(nest.screenshot())
    x = (window_at[0] + SAMPLE[0]) * hyprland_nest.SCALE
    y = (window_at[1] + SAMPLE[1]) * hyprland_nest.SCALE
    red, _, blue = screen.at(x, y)
    return red - blue


def test_minimise_hides_the_window_and_mica_follows_it(tmp_path: Path) -> None:
    with hyprland_nest.nested_hyprland(tmp_path) as nest, explorer_on(nest, tmp_path) as (process, env):
        assert wait_for(lambda: client(nest) is not None), "the window opened on Hyprland"
        found = client(nest)
        assert found is not None
        address = str(found["address"])
        workspace = found["workspace"]
        assert isinstance(workspace, dict)
        target = f'window = "address:{address}"'
        dispatch(nest, f'hl.dsp.window.float({{ action = "enable", {target} }})')
        dispatch(nest, f"hl.dsp.window.resize({{ x = {WINDOW[0]}, y = {WINDOW[1]}, {target} }})")
        for place, red_side in ((LEFT, True), (RIGHT, False)):
            dispatch(nest, f"hl.dsp.window.move({{ x = {place[0]}, y = {place[1]}, {target} }})")
            dispatch(nest, f"hl.dsp.focus({{ {target} }})")  # activation: File Explorer asks where it is now

            def shows(*, side: bool = red_side, at: tuple[int, int] = place) -> bool:
                return (hue_lead(nest, at) > HUE_MARGIN) == side

            ok = wait_for(shows)
            assert ok, f"the backdrop at {place} shows the wallpaper there (red lead {hue_lead(nest, place)})"
        # Minimize: the shared helper moves the window to the hidden workspace
        act = subprocess.run(  # noqa: S603 - our interpreter and the repository's own script
            [sys.executable, str(explorer_driver.ATSPI_CLI), str(process.pid), "act", "Minimize"],
            env=env,
            capture_output=True,
            text=True,
            timeout=explorer_driver.REQUEST_TIMEOUT_S * 3,
            check=False,
        )
        assert act.returncode == 0, act.stderr
        minimised = wait_for(lambda: (c := client(nest)) is not None and c["workspace"]["name"] == MINIMISED)
        windows = [(c["title"], c["workspace"]["name"]) for c in json.loads(nest.hyprctl("-j", "clients"))]
        assert minimised, f"the window went to the hidden workspace: {windows}"
        # `neodesk explorer` with nothing to open brings it back onto the workspace shown now
        dispatch(nest, "hl.dsp.focus({ workspace = 2 })")
        assert workspace["name"] != "2", "it was minimised from another workspace"
        socket = nest.runtime_dir / explorer_driver.SOCKET
        ipc.call(socket, ipc.Request("open", {"paths": []}), timeout=explorer_driver.REQUEST_TIMEOUT_S)
        assert wait_for(lambda: (c := client(nest)) is not None and c["workspace"]["name"] == "2")


GAP = 10
# tiles the owner makes on a 1280 by 800 screen: all of it, half, less, and half of its height
TILES = [(1260, 780), (624, 780), (500, 780), (400, 780), (624, 365), (400, 365)]
NO_BORDERS = f"hl.config({{ general = {{ gaps_in = 0, gaps_out = {GAP}, border_size = 0 }} }})\n"
SIDEBAR_FROM, BUTTONS_FROM = 641, 540  # Files' adaptive triggers (MainPage.xaml, NavigationToolbar.xaml)
# what a window must show whatever its size, by class (the toolbar's own buttons go under "See more")
ALWAYS = (
    "explorer-caption",
    "explorer-nav-button",
    "explorer-omnibar-mode",
    "explorer-appbar-options",
    "explorer-tab-add",
)


def send(nest: hyprland_nest.Nest, cmd: str, **args: ipc.JsonValue) -> ipc.JsonValue:
    socket = nest.runtime_dir / explorer_driver.SOCKET
    return ipc.call(socket, ipc.Request(cmd, args), timeout=explorer_driver.REQUEST_TIMEOUT_S)


def shown(nest: hyprland_nest.Nest) -> list[dict[str, Any]]:
    """Every shown widget (``boxes``, page by page)."""
    found: list[dict[str, Any]] = []
    while page := send(nest, "boxes", skip=len(found)):
        assert isinstance(page, list)
        found += [b for b in page if isinstance(b, dict)]
    return found


def tile(nest: hyprland_nest.Nest, width: int, height: int) -> None:
    """Make the one tile ``width`` by ``height`` (the gaps take the rest of the screen)."""
    right, bottom = hyprland_nest.SCREEN[0] - GAP - width, hyprland_nest.SCREEN[1] - GAP - height
    gaps = f"{{ top = {GAP}, left = {GAP}, right = {right}, bottom = {bottom} }}"
    assert nest.hyprctl("eval", f"hl.config({{ general = {{ gaps_out = {gaps} }} }})").strip() == "ok"
    assert wait_for(lambda: (c := client(nest)) is not None and c["size"] == [width, height]), client(nest)


def of_class(boxes: list[dict[str, Any]], name: str) -> list[dict[str, Any]]:
    return [b for b in boxes if name in b["classes"]]


def faults(nest: hyprland_nest.Nest, width: int, height: int) -> list[str]:
    """What is wrong with the window in a tile of ``width`` by ``height``."""
    narrow, few = width < SIDEBAR_FROM, width < BUTTONS_FROM

    def settled() -> bool:
        boxes = shown(nest)
        as_wide = of_class(boxes, "explorer-root")[0]["box"][2] == width
        return as_wide and bool(of_class(boxes, "explorer-sidebar-pane")) != narrow

    if not wait_for(settled):
        return [f"{width}x{height}: the content is {of_class(shown(nest), 'explorer-root')[0]['box']}"]
    boxes = shown(nest)
    left, top, wide, high = of_class(boxes, "explorer-root")[0]["box"]

    def cut_off(box: dict[str, Any]) -> bool:
        x, y, w, h = box["box"]
        return bool(x < left or x + w > left + wide or y < top or y + h > top + high)

    wrong = [f"no {name}" for name in ALWAYS if not of_class(boxes, name)]
    wrong += [f"{name} at {b['box']} is cut off" for name in ALWAYS for b in of_class(boxes, name) if cut_off(b)]
    if all(b["box"][1] + b["box"][3] > top + high for b in of_class(boxes, "explorer-name-cell")):
        wrong.append("no file is shown")
    if not of_class(boxes, "explorer-crumb"):
        wrong.append("no breadcrumb")
    buttons = len([b for b in of_class(boxes, "explorer-nav-button") if b["node"] != "menubutton"])
    expected = (1 if few else 4) + (1 if narrow else 0)  # Back, Forward, Up and Refresh; the sidebar's button
    if buttons != expected:
        wrong.append(f"{buttons} navigation buttons, not {expected}")
    return [f"{width}x{height}: {fault}" for fault in wrong]


def test_every_tile_shows_a_usable_window(tmp_path: Path) -> None:
    """Tiled, a window is the size it is given: what does not fit adapts as in Files, and nothing is cut off."""
    with hyprland_nest.nested_hyprland(tmp_path, NO_BORDERS) as nest, explorer_on(nest, tmp_path) as (_, _env):
        assert wait_for(lambda: client(nest) is not None)
        send(nest, "open", paths=[str(tmp_path / "home" / "Documents")])
        assert wait_for(lambda: any(c["title"].startswith("Documents") for c in clients(nest)))
        assert wait_for(lambda: len(clients(nest)) == 1), "a tab of the open window (SET-GEN-04)"
        wrong = []
        for width, height in TILES:
            tile(nest, width, height)
            wrong += faults(nest, width, height)
        assert wrong == []
    assert layout_warnings(tmp_path) == []


def test_the_cant_find_message_floats_and_there_is_one(tmp_path: Path) -> None:
    """Nothing to show it over: a small box of its own, as Windows', not a tile; the next says it in the same one."""
    with hyprland_nest.nested_hyprland(tmp_path) as nest, explorer_on(nest, tmp_path, window=False) as (process, env):
        assert wait_for(lambda: answers(nest))
        first, second = tmp_path / "gone", tmp_path / "gone too"
        for path in (first, second):
            with pytest.raises(ipc.RemoteError, match="can't find"):
                send(nest, "open", paths=[str(path)])
            words = f"File Explorer can't find '{path}'."

            def told(said: str = words) -> bool:
                return says(process, env, said)

            assert wait_for(told), words
            assert len(clients(nest)) == 1, f"one message: {clients(nest)}"
        box = clients(nest)[0]
        assert box["floating"], f"it is a tile: {box}"
        width, height = box["size"]
        assert width <= hyprland_nest.SCREEN[0] / 2, box
        assert height <= hyprland_nest.SCREEN[1] / 2, box


def test_properties_fit_whatever_they_say(tmp_path: Path) -> None:
    """A long location in half of the screen's height: no complaint from GTK, a floating window, Files' short dates."""
    with hyprland_nest.nested_hyprland(tmp_path, NO_BORDERS) as nest, explorer_on(nest, tmp_path) as (process, env):
        assert wait_for(lambda: client(nest) is not None)
        tile(nest, 624, 365)
        folder = tmp_path / "home" / ("a long folder name " * 4).strip() / ("and another one " * 4).strip()
        folder.mkdir(parents=True)
        (folder / "new.txt").write_text("x", encoding="utf-8")
        target = (folder / "new.txt").as_uri()
        method = "org.freedesktop.FileManager1.ShowItemProperties"
        subprocess.run(  # noqa: S603 - gdbus with fixed arguments, on the private bus
            [  # noqa: S607
                "gdbus", "call", "--session", "--dest", "org.freedesktop.FileManager1",
                "--object-path", "/org/freedesktop/FileManager1", "--method", method, f"['{target}']", "",
            ],
            env=env,
            check=True,
            capture_output=True,
            timeout=explorer_driver.GDBUS_TIMEOUT_S,
        )  # fmt: skip

        def window() -> dict[str, Any] | None:
            return next((c for c in clients(nest) if c["title"] == "Properties"), None)

        assert wait_for(lambda: window() is not None), clients(nest)
        found = window()
        assert found is not None
        assert found["floating"], found
        assert found["size"][1] <= hyprland_nest.SCREEN[1], found
        assert re.search(r'"Created: (Now|\d+ seconds? ago)"', atspi(process, env, "dump").stdout), (
            "Files' ToShortLabel"
        )
    assert layout_warnings(tmp_path) == []
