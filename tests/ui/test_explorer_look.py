"""File Explorer's look against Files' look spec (AC-FILES-1-6), dark and light, at 1x and 2x.

Sizes are read from the accessibility tree (allocations, in logical pixels) and colours from the screen; both are
compared with the values ``tests/conformance/make_files_style.py`` took from ``files_look_spec.json`` into
``fluent.css``, resolved here independently of GTK. The backdrop without a wallpaper picture is Mica's solid tint
(#202020 dark, #F3F3F3 light), over which Files' translucent fills are composited.
"""

import json
import re
import subprocess
from pathlib import Path

import pytest

from tests.ui import explorer_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.shell_driver import extents
from tests.ui.test_explorer import row, wait_title

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

STYLE = explorer_driver.ROOT / "crates" / "neodesk-explorer" / "src" / "style" / "fluent.css"
PALETTE = explorer_driver.ROOT / "crates" / "neodesk-explorer" / "icons" / "palette.css"
SOLID = {"dark": (0x20, 0x20, 0x20), "light": (0xF3, 0xF3, 0xF3)}  # Mica's tint: the backdrop with no picture
CHANNEL_TOLERANCE = 2  # rounding of a translucent fill, and GTK's colour conversion
SWAYMSG = "/usr/bin/swaymsg"
APP_ID = "org.neodesk.FileExplorer"
SCALES = (1, 2)
SAMPLE_INSET = 6  # logical pixels in from a box's edge: clear of rounded corners and focus rings
VAR = re.compile(r"var\(--([A-Za-z0-9_-]+)\)")
RGBA = re.compile(r"rgba\((\d+), (\d+), (\d+), ([\d.]+)\)")


def tokens(theme: str) -> dict[str, str]:
    """``fluent.css``'s (and the icon palette's) custom properties for ``theme``."""
    found: dict[str, str] = {}
    for sheet in (STYLE, PALETTE):
        text = sheet.read_text(encoding="utf-8")
        block = text.split(f".fluent-{theme} {{", 1)[1].split("}", 1)[0]
        found |= dict(re.findall(r"--([A-Za-z0-9_-]+): ([^;]+);", block))
    return found


def resolve(table: dict[str, str], name: str) -> str:
    value = table[name]
    while match := VAR.search(value):
        value = value.replace(match.group(0), table[match.group(1)])
    return value


def length(table: dict[str, str], name: str) -> int:
    value = resolve(table, name)
    assert value.endswith("px"), f"{name} is {value}"
    return round(float(value.removesuffix("px")))


def composite(table: dict[str, str], name: str, theme: str) -> tuple[int, int, int]:
    """The colour token ``name`` drawn over the backdrop."""
    value = resolve(table, name)
    under = SOLID[theme]
    if value.startswith("#"):
        return int(value[1:3], 16), int(value[3:5], 16), int(value[5:7], 16)
    match = RGBA.fullmatch(value)
    assert match, f"{name} is {value}"
    *rgb, alpha = match.groups()
    a = float(alpha)
    r, g, b = (round(int(c) * a + u * (1 - a)) for c, u in zip(rgb, under, strict=True))
    return r, g, b


def origin(explorer: Explorer) -> tuple[int, int]:
    """Where File Explorer's window is on the screen (logical pixels)."""
    sock = next(explorer.shell.session.runtime_dir.glob("sway-ipc.*.sock"))
    tree = json.loads(
        subprocess.run(  # noqa: S603 - the test compositor's own swaymsg
            [SWAYMSG, "-s", str(sock), "-t", "get_tree"], env=explorer.shell.env, capture_output=True, check=True
        ).stdout
    )
    stack = [tree]
    while stack:
        node = stack.pop()
        if node.get("app_id") == APP_ID and node.get("focused"):
            return node["rect"]["x"] + node["window_rect"]["x"], node["rect"]["y"] + node["window_rect"]["y"]
        stack += node.get("nodes", []) + node.get("floating_nodes", [])
    msg = "File Explorer's window is not on the screen"
    raise AssertionError(msg)


def box(explorer: Explorer, name: str, role: str) -> tuple[int, int, int, int]:
    found = explorer.showing(name, role)
    assert found, f"no {role} {name!r}"
    return extents(found[0])


def pixel(explorer: Explorer, scale: int, at: tuple[int, int]) -> tuple[int, int, int]:
    left, top = origin(explorer)
    return explorer.shell.screen().at((left + at[0]) * scale, (top + at[1]) * scale)


def close(found: tuple[int, int, int], wanted: tuple[int, int, int]) -> bool:
    return all(abs(a - b) <= CHANNEL_TOLERANCE for a, b in zip(found, wanted, strict=True))


def check(explorer: Explorer, theme: str, scale: int) -> list[str]:
    """Every difference from the spec on the current window (empty: it matches)."""
    table = tokens(theme)
    wrong = []
    sizes = {
        ("Back", "button"): ("nav-button-width", "nav-button-height"),
        ("New tab", "button"): ("tabbar-add-button-width", "tabbar-add-button-height"),
    }
    for (name, role), (width, height) in sizes.items():
        _, _, w, h = box(explorer, name, role)
        if (w, h) != (length(table, width), length(table, height)):
            wrong.append(f"{name}: {w}x{h}, spec {length(table, width)}x{length(table, height)}")
    heights = {
        ("Home", "page tab"): "tab-min-height",
        ("Home", "list item"): "sidebar-item-height",
    }
    for (name, role), token in heights.items():
        _, _, _, h = box(explorer, name, role)
        if h != length(table, token):
            wrong.append(f"{role} {name}: height {h}, spec {length(table, token)}")
    # colours: the selected sidebar item, and the backdrop beside it
    x, y, w, h = box(explorer, "Home", "list item")
    selected = pixel(explorer, scale, (x + w - SAMPLE_INSET, y + h // 2))
    wanted = composite(table, "sidebar-item-background-selected", theme)
    if not close(selected, wanted):
        wrong.append(f"selected sidebar item {selected}, spec {wanted}")
    backdrop = pixel(explorer, scale, (x + SAMPLE_INSET, y + h + h))
    if not close(backdrop, SOLID[theme]):
        wrong.append(f"backdrop {backdrop}, Mica's solid {SOLID[theme]}")
    return wrong


def details_header(explorer: Explorer, theme: str) -> list[str]:
    table = tokens(theme)
    _, _, _, h = box(explorer, "Name", "filler")  # GTK exposes a column header as a filler holding its label
    wanted = length(table, "details-header-height")
    return [] if h == wanted else [f"Details header: height {h}, spec {wanted}"]


@pytest.mark.parametrize("scale", SCALES)
def test_core_surfaces_match_the_look_spec(tmp_path: Path, scale: int) -> None:
    config = f"output HEADLESS-1 resolution {1280 * scale}x{800 * scale} scale {scale}\n"
    with running(tmp_path, sway_config=config) as explorer:
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: explorer.has("Home", "list item"))
        wrong = check(explorer, "dark", scale)
        explorer.key("t", "ctrl-alt")  # Ctrl+Alt+T: the light palette (THEME-02)
        assert explorer.wait(lambda: not check(explorer, "light", scale)), check(explorer, "light", scale)
        explorer.key("t", "ctrl-alt")
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        wrong += details_header(explorer, "dark")
        assert wrong == []
