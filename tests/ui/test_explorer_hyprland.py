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
import subprocess
import sys
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk import ipc
from tests.images import save_png
from tests.ui import explorer_driver, hyprland_nest, shell_driver
from tests.ui.explorer_driver import explorer_built
from tests.ui.shell_driver import decode_ppm, wait_for

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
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


def client(nest: hyprland_nest.Nest) -> dict[str, object] | None:
    found = [c for c in json.loads(nest.hyprctl("-j", "clients")) if c.get("class") == APP_ID]
    return found[0] if found else None


def dispatch(nest: hyprland_nest.Nest, code: str) -> None:
    assert nest.hyprctl("dispatch", code).strip() == "ok", code


@contextlib.contextmanager
def explorer_on(nest: hyprland_nest.Nest, tmp_path: Path) -> Iterator[tuple[subprocess.Popen[bytes], dict[str, str]]]:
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
    process = subprocess.Popen([str(explorer_driver.BINARY), "--open"], env=env)  # noqa: S603 - our binary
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
        minimised = wait_for(lambda: (c := client(nest)) is not None and c["workspace"]["name"] == MINIMISED)  # type: ignore[index]
        windows = [(c["title"], c["workspace"]["name"]) for c in json.loads(nest.hyprctl("-j", "clients"))]
        assert minimised, f"the window went to the hidden workspace: {windows}"
        # `neodesk explorer` with nothing to open brings it back onto the workspace shown now
        dispatch(nest, "hl.dsp.focus({ workspace = 2 })")
        assert workspace["name"] != "2", "it was minimised from another workspace"
        socket = nest.runtime_dir / explorer_driver.SOCKET
        ipc.call(socket, ipc.Request("open", {"paths": []}), timeout=explorer_driver.REQUEST_TIMEOUT_S)
        assert wait_for(lambda: (c := client(nest)) is not None and c["workspace"]["name"] == "2")  # type: ignore[index]
