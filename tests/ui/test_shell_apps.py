# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Native All applications, driven from outside, and its transition out of the dock.

The reference's All applications scenarios (all_apps_behaviour, all_apps_a11y) re-expressed outside-in, AC-ALL-1 to 3
and AC-A11Y-1; and the transition agreed with the owner on 2026-11-21 (docs/native/shell.md): it starts from the apps
tile, the pinned tiles reach their places in the grid, it turns round when asked, and with reduced motion it is
instant.
"""

import json
import math
import time
from pathlib import Path

import pytest

from tests.images import save_png
from tests.ui.shell_driver import SCREEN, Screen, Shell, extents, name_of, running, wait_for
from tests.ui.test_shell_dock import ORB, PINS, QUIET, REDUCED, config, on_screen, shown_tiles

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

SEARCH = "Search all applications"
APPS = ["Calculator", "Test Browser"]
FRAMES_AFTER = 3  # pictures taken after the first: were the sheet moving, they would differ
SLOW = "[dock]\nanimation_speed = 0.25\n"  # the transition takes 1.44 s: frames can be looked at on the way
NEW_APP = "[Desktop Entry]\nType=Application\nName=New Editor\nExec=/usr/bin/true\nCategories=Utility;\n"
LIGHT_TEXT = 150  # the brightest pixel of a tile's name, on 0-255; the themes' body text is light
DARK_FIELD = 80  # GTK's own parts are drawn dark on the glass
CARD = (220, 72, 840, 656)  # where the sheet ends, as the reference's centred overlay places it (four whole rows)
LOOKED_AT = SCREEN[1] - 120  # the glass is looked for above the orb and the arc's lowest tiles
SEEN_CARD = (CARD[0], CARD[1], CARD[2], LOOKED_AT - CARD[1])
GLASS_DIFFERS = 6  # a channel this far from the scrimmed background is the sheet


def grid(shell: Shell) -> list[str]:
    """The apps in the grid facing the user (buttons in table cells, in order)."""
    tree = shell.tree()
    found, in_cell = [], -1
    for node in tree:
        depth = int(str(node["depth"]))
        if node["role"] == "table cell" and node["showing"]:
            in_cell = depth
        elif in_cell >= 0 and depth <= in_cell:
            in_cell = -1
        if in_cell >= 0 and node["role"] == "button" and node["showing"]:
            found.append(name_of(node))
    return found


FIELDS = {"entry", "text"}  # a search entry, a plain entry


def sheet_open(shell: Shell) -> bool:
    """Whether the sheet's search shows."""
    return any(n["role"] in FIELDS for n in shell.showing(SEARCH))


def entry(shell: Shell, name: str = SEARCH) -> dict[str, object]:
    """The showing field called ``name``."""
    return next(n for n in shell.tree() if name_of(n) == name and n["role"] in FIELDS and n["showing"])


def favorites(shell: Shell) -> list[str]:
    path = shell.home / ".local" / "state" / "neodesk" / "favorites.json"
    return json.loads(path.read_text(encoding="utf-8")) if path.exists() else []


def menu(shell: Shell) -> list[str]:
    """The entries of the context menu showing (buttons in the popover after its heading)."""
    return [name_of(n) for n in shell.tree() if n["showing"] and n["role"] == "button" and name_of(n) in MENU_ENTRIES]


MENU_ENTRIES = {
    "Open",
    "Add to favorites",
    "Remove from favorites",
    "Pin to dock",
    "Unpin from dock",
    "Uninstall…",
    "System app — cannot uninstall",
}


def right_click(shell: Shell, name: str) -> None:
    node = next(n for n in shell.tree() if name_of(n) == name and n["role"] == "button" and n["showing"])
    x, y, w, h = extents(node)  # the sheet's surface covers the output: its coordinates are the screen's
    shell.click(x + w / 2, y + h / 2, "right")


def brightest(shot: Screen, box: tuple[int, int, int, int]) -> int:
    x0, y0, w, h = box
    return max(max(shot.at(x, y)) for y in range(y0, y0 + h) for x in range(x0, x0 + w))


def test_all_applications_searches_filters_and_remembers(tmp_path: Path) -> None:
    with running(tmp_path, config(QUIET)) as shell:
        assert shell.request("all-apps") == {"open": True}
        assert wait_for(lambda: sheet_open(shell)), "All applications opens"
        assert wait_for(lambda: grid(shell) == APPS), "the grid lists every app by name"
        shot = shell.screen()
        label = next(n for n in shell.tree() if name_of(n) == "Calculator" and n["role"] == "label" and n["showing"])
        assert brightest(shot, extents(label)) > LIGHT_TEXT, "tile names are light text on the glass"
        sx, sy, sw, sh = extents(entry(shell))
        field = shot.at(sx + sw - 30, sy + sh // 2)
        assert max(field) < DARK_FIELD, f"GTK draws its own parts dark: {field}"
        shell.type("brow")
        assert wait_for(lambda: grid(shell) == ["Test Browser"]), "the search filters"
        found = entry(shell)
        assert found["text"] == "brow", "typing keeps every letter in order"
        assert found["caret"] == len("brow"), "the cursor stays after the last letter"
        shell.key("BackSpace", "BackSpace", "BackSpace", "BackSpace")
        assert wait_for(lambda: grid(shell) == APPS)
        assert shell.act("Utilities", "toggle button")
        assert wait_for(lambda: grid(shell) == ["Calculator"]), "the category chip filters"
        assert shell.act("All", "toggle button")
        assert wait_for(lambda: grid(shell) == APPS)
        right_click(shell, "Test Browser")
        assert wait_for(lambda: menu(shell)[:3] == ["Open", "Add to favorites", "Pin to dock"]), "the menu's entries"
        system = next(n for n in shell.tree() if name_of(n) == "System app — cannot uninstall" and n["showing"])
        assert not system["sensitive"], "an app no package removes cannot be uninstalled"
        assert shell.act("Add to favorites", "button")
        assert wait_for(lambda: favorites(shell) == ["test-browser.desktop"]), "the favourite is saved"
        right_click(shell, "Test Browser")
        assert wait_for(lambda: "Remove from favorites" in menu(shell)), "the menu reflects the favourite"
        assert shell.act("Pin to dock", "button")
        assert wait_for(lambda: "test-browser.desktop" in shell.config_file.read_text(encoding="utf-8"))
        assert shell.act("Show favorites", "button")
        assert wait_for(lambda: bool(shell.showing("Search favorites"))), "the star flips to the favourites"
        assert wait_for(lambda: grid(shell) == ["Test Browser"]), "the favourite shows on the back"
        assert shell.act("Show all applications", "button")
        assert wait_for(lambda: sheet_open(shell))
        shell.type("calc")
        shell.key("Escape")
        assert wait_for(lambda: not sheet_open(shell)), "Esc closes it"
        shell.request("all-apps")
        assert wait_for(lambda: sheet_open(shell))
        assert entry(shell)["text"] == "", "opening again starts with an empty search"
        (shell.data / "applications" / "new-editor.desktop").write_text(NEW_APP, encoding="utf-8")
        assert wait_for(lambda: "New Editor" in grid(shell)), "an app installed while it shows appears"
        assert shell.act("Test Browser", "button")
        assert wait_for(lambda: any("test-browser.desktop" in a[-1] for a in shell.launches())), "a tile opens its app"
        assert wait_for(lambda: not sheet_open(shell)), "and the sheet closes"
        shell.request("dock", action="toggle")
        assert wait_for(lambda: "Test Browser" in shown_tiles(shell)), "the pin reached the dock"


def glass_box(shot: Screen) -> tuple[int, int, int, int] | None:
    """The bounding box of the sheet's glass on screen (what differs from the background, above the dock)."""
    background = shot.at(SCREEN[0] - 1, 0)
    xs, ys = [], []
    for y in range(0, LOOKED_AT, 2):
        for x in range(0, SCREEN[0], 2):
            if max(abs(a - b) for a, b in zip(shot.at(x, y), background, strict=True)) > GLASS_DIFFERS:
                xs.append(x)
                ys.append(y)
    if not xs:
        return None
    return min(xs), min(ys), max(xs) - min(xs), max(ys) - min(ys)


def glass_area(shot: Screen) -> int:
    """How much of the screen above the dock differs from the background (the sheet's glass and content)."""
    background = shot.at(SCREEN[0] - 1, 0)
    return sum(
        1
        for y in range(0, LOOKED_AT, 4)
        for x in range(0, SCREEN[0], 4)
        if max(abs(a - b) for a, b in zip(shot.at(x, y), background, strict=True)) > GLASS_DIFFERS
    )


@pytest.mark.gpu
def test_the_sheet_grows_out_of_the_apps_tile_and_the_tiles_glide_into_the_grid(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, SLOW), gpu=True) as shell:
        shell.request("dock", action="toggle")
        assert wait_for(lambda: len(shown_tiles(shell)) == 3)
        time.sleep(2.0)  # the slow burst is over
        apex = on_screen(shell, "All applications")
        browser = on_screen(shell, "Test Browser")
        assert apex is not None
        assert browser is not None
        shell.request("all-apps")
        early = glass_box(shell.screen())
        assert early is not None, "the glass is there from the start"
        ex, ey, ew, eh = early
        assert ew < CARD[2] / 2, f"it starts small: {early}"
        assert ex <= apex[0] <= ex + ew, f"around the apps tile {apex}: {early}"
        assert ey <= apex[1] <= ey + eh + 20, f"around the apps tile {apex}: {early}"
        midway = next((n for n in shell.tree() if n["role"] == "image" and n["showing"] and n["name"] == ""), None)
        assert wait_for(lambda: sheet_open(shell), timeout=5), "the sheet opens"
        assert wait_for(lambda: glass_box(shell.screen()) is not None)
        final = glass_box(shell.screen())
        assert final is not None
        assert all(abs(a - b) <= 8 for a, b in zip(final, SEEN_CARD, strict=True)), f"it ends as the sheet: {final}"
        assert wait_for(lambda: grid(shell) == APPS), "every app is in the grid"
        cell = next(n for n in shell.tree() if name_of(n) == "Test Browser" and n["role"] == "button" and n["showing"])
        gx, gy, gw, gh = extents(cell)
        on_the_arc = [
            name_of(n)
            for n in shell.tree()
            if n["role"] == "button" and n["showing"] and name_of(n) in APPS and extents(n)[1] > CARD[1] + CARD[3]
        ]
        assert on_the_arc == [], "the dock's tiles have gone into the grid"
        if midway is not None:
            mx, my, mw, mh = extents(midway)
            centre = (mx + mw / 2, my + mh / 2)
            span = math.dist(browser[:2], (gx + gw / 2, gy + gh / 2))
            near = math.dist(centre, browser[:2]) + math.dist(centre, (gx + gw / 2, gy + gh / 2))
            assert near < span + 120, "a pinned tile's icon glides between its place on the arc and in the grid"


@pytest.mark.gpu
def test_the_transition_turns_round_and_gathers_back_into_the_orb(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, SLOW), gpu=True) as shell:
        shell.request("dock", action="toggle")
        time.sleep(2.0)  # the slow burst is over: the sheet grows from the apps tile at rest on the arc
        shell.request("all-apps")
        time.sleep(0.6)  # part of the way
        grown = glass_area(shell.screen())
        assert grown > 0
        assert shell.request("all-apps") == {"open": False}, "asked again while opening, it closes"
        time.sleep(0.4)
        shrinking = glass_area(shell.screen())
        assert shrinking < grown, f"it turns round: {grown} then {shrinking}"
        assert wait_for(lambda: glass_box(shell.screen()) is None, timeout=6), "the sheet goes back into the apps tile"
        assert wait_for(lambda: shown_tiles(shell) == [], timeout=6), "and the arc gathers into the orb"
        assert shell.request("dock", action="wake") == {"open": False}, "the dock rests again"
        shell.request("all-apps")
        assert wait_for(lambda: sheet_open(shell), timeout=6)
        orb = on_screen(shell, ORB)
        shell.click(30, 30)  # outside the sheet
        assert wait_for(lambda: not sheet_open(shell), timeout=6), "a click outside closes it"
        assert orb is not None


@pytest.mark.gpu
def test_with_reduced_motion_the_sheet_appears_and_goes_at_once(tmp_path: Path) -> None:
    # slow animations: were the transition to run, its first frames would be far from the sheet
    with running(tmp_path, config(PINS, QUIET, REDUCED, SLOW), gpu=True) as shell:
        shell.request("all-apps")
        seen: list[tuple[int, int, int, int]] = []

        def first_frame() -> bool:
            box = glass_box(shell.screen())
            if box is not None:
                seen.append(box)
            return box is not None

        assert wait_for(first_frame, timeout=2)
        seen += [box for box in (glass_box(shell.screen()) for _ in range(FRAMES_AFTER)) if box is not None]
        assert all(abs(a - b) <= 8 for box in seen for a, b in zip(box, SEEN_CARD, strict=True)), (
            f"the first frame is the sheet, and so are the next: {seen}"
        )
        shell.request("all-apps")
        assert wait_for(lambda: glass_box(shell.screen()) is None, timeout=0.5), "and it goes at once"
        assert shown_tiles(shell) == [], "the dock rests"
        shell.request("all-apps")
        assert wait_for(lambda: sheet_open(shell))
        assert shell.act("Show favorites", "button")
        assert wait_for(lambda: bool(shell.showing("Search favorites")), timeout=0.4), "the card turns at once"


def test_all_applications_is_named_and_reachable_by_keyboard(tmp_path: Path) -> None:
    with running(tmp_path, config(QUIET, REDUCED)) as shell:
        shell.request("all-apps")
        assert wait_for(lambda: sheet_open(shell))
        nodes = shell.tree()
        interactive = {"button", "toggle button", "text", "combo box"}
        shown = [n for n in nodes if n["role"] in interactive and n["showing"] and n["sensitive"]]
        assert any(name_of(n) == "Show favorites" for n in shown)
        unreachable = [n for n in shown if not n["name"] or (not n["focusable"] and n["role"] != "combo box")]
        assert unreachable == [], unreachable


BIG_ICON_PX = 1024  # Sniffnet's icon on the owner's machine: a picture in /usr/share/pixmaps, in no icon theme
BIG_ICON_RGB = (20, 190, 90)
ICON_PIXELS = 1000  # a tile's icon covers thousands of pixels


def test_an_icon_larger_than_any_tile_is_decoded_at_the_largest_size_drawn(tmp_path: Path) -> None:
    icon = tmp_path / "data" / "pixmaps" / "huge-icon.png"  # found by its name, in no theme, as Sniffnet's
    icon.parent.mkdir(parents=True)
    save_png(BIG_ICON_PX, BIG_ICON_PX, bytes(BIG_ICON_RGB) * (BIG_ICON_PX * BIG_ICON_PX), icon)
    app = "[Desktop Entry]\nType=Application\nName=Huge Icon\nExec=/usr/bin/true\nIcon=huge-icon\n"
    with running(tmp_path, config(QUIET), apps={"huge-icon.desktop": app}, extra_env={"NEODESK_TRACE": "1"}) as shell:
        assert wait_for(lambda: "oversized app icons decoded smaller" in shell.output()), "decoded smaller"
        assert shell.request("all-apps") == {"open": True}
        assert wait_for(lambda: "Huge Icon" in grid(shell)), "the app is listed"
        pixels = shell.screen().pixels
        shown = sum(1 for i in range(0, len(pixels), 3) if tuple(pixels[i : i + 3]) == BIG_ICON_RGB)
        assert shown > ICON_PIXELS, f"its icon shows ({shown} pixels)"
        assert shell.output().count("oversized app icons decoded smaller") == 1, "once"


MANY_APPS = 30  # more than four rows of six
MANY_APP = "[Desktop Entry]\nType=Application\nName=Many App {number:02d}\nExec=/usr/bin/true\nCategories=Utility;\n"
GRID_ROWS = 4


@pytest.mark.parametrize("implementation", ["native"])
def test_every_tile_in_view_shows_its_whole_name(implementation: str, tmp_path: Path) -> None:
    """The grid shows whole rows: no tile in view is cut off, its name included (the owner's report of 2026-11-23).

    The card was 620 px tall with the grid taking what was left: 3.7 rows, the fourth row's names under the footer.
    """
    _ = implementation
    apps = {f"many-{n:02d}.desktop": MANY_APP.format(number=n) for n in range(MANY_APPS)}
    with running(tmp_path, config(QUIET, REDUCED), apps=apps) as shell:
        assert shell.request("all-apps") == {"open": True}
        assert wait_for(lambda: sheet_open(shell)), "All applications opens"
        assert wait_for(lambda: len(grid(shell)) == MANY_APPS + len(APPS)), "every app is in the grid"
        tree = shell.tree()
        view = next(n for n in tree if n["role"] == "scroll pane" and n["showing"])  # the grid's viewport
        grid_end = extents(view)[1] + extents(view)[3]
        tiles = [extents(n) for n in tree if n["role"] == "button" and name_of(n).startswith("Many App")]
        in_view = [(x, y, w, h) for x, y, w, h in tiles if y < grid_end]
        cut = [box for box in in_view if box[1] + box[3] > grid_end]
        assert cut == [], f"tiles cut off by the grid's end at y {grid_end}: {cut}"
        rows = sorted({y for _, y, _, _ in in_view})
        assert len(rows) == GRID_ROWS, f"{GRID_ROWS} whole rows in view, not {rows}"
