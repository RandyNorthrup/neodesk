# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native dock, driven from outside: requests, the pointer and keyboard, the accessibility tree and the screen.

These are the reference's dock scenarios (dock_behaviour, dock_settings, dock_launch) re-expressed outside-in: AC-DOCK-1
to 5, AC-DOCKSET-1 and 2, AC-A11Y-1 for the dock's controls.
"""

import math
import re
import time
from pathlib import Path

import pytest

from tests.idle import require_idle
from tests.ui.shell_driver import SCREEN, Shell, extents, name_of, running, wait_for
from tests.ui.test_shell_settings import tab_to

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

PINS = '[dock]\npinned = ["test-browser.desktop", "test-calculator.desktop"]\n'
REDUCED = '[appearance]\nanimations = "off"\n'
QUIET = "[search]\nweb_suggestions = false\nbrowser_history = false\n"
TILES = ["Test Browser", "All applications", "Calculator"]
ORB = "NeoDesk dock"
SLOW = "[dock]\nanimation_speed = 0.25\n"  # a burst long enough to be seen under way
SETTLE_S = 1.0
COMMITS_WINDOW_S = 2.0
COMMIT = re.compile(r"wl_surface#\d+\.commit\(\)")


def config(*parts: str) -> str:
    """A config file of these tables (each table once)."""
    tables: dict[str, list[str]] = {}
    for part in parts:
        current = ""
        for line in part.splitlines():
            if line.startswith("["):
                current = line
                tables.setdefault(current, [])
            elif line:
                tables[current].append(line)
    return "".join(f"{table}\n" + "".join(f"{line}\n" for line in lines) for table, lines in tables.items())


type Tree = list[dict[str, object]]


def frame(tree: Tree) -> tuple[int, int, int, int]:
    """The dock surface on screen: x, y, width, height (centred at the bottom, as the compositor places it)."""
    node = next(n for n in tree if n["role"] == "frame" and n["name"] == "Dock")
    _x, _y, width, height = extents(node)
    return (SCREEN[0] - width) // 2, SCREEN[1] - height, width, height


def placed(tree: Tree, name: str) -> tuple[float, float, float, float] | None:
    """In one reading of the tree, the showing dock control called ``name``: its centre on screen and its size."""
    fx, fy, _w, _h = frame(tree)
    for node in tree:
        if node["name"] == name and node["showing"] and node["role"] == "button":
            x, y, w, h = extents(node)
            return fx + x + w / 2, fy + y + h / 2, w, h
    return None


def on_screen(shell: Shell, name: str) -> tuple[float, float, float, float] | None:
    """The showing dock control called ``name``: its centre on screen and its size."""
    return placed(shell.tree(), name)


def focus_dock(shell: Shell) -> None:
    """Click an empty corner of the open dock: the compositor gives it the keyboard (as for a click on a tile)."""
    fx, fy, _w, _h = frame(shell.tree())
    shell.click(fx + 4, fy + 4)


def shown_tiles(shell: Shell) -> list[str]:
    """The tiles showing, in the tree's order."""
    return [name_of(n) for n in shell.tree() if n["showing"] and n["role"] == "button" and name_of(n) in TILES]


def orb_brightness(shell: Shell) -> float:
    """How bright the orb's middle is on screen."""
    found = on_screen(shell, ORB)
    assert found is not None
    x, y, _w, _h = found
    return shell.screen().brightness((round(x) - 12, round(y) - 12, 24, 24))


def set_open(shell: Shell, *, open_: bool) -> None:
    """Open or close the dock with its key (the reply says which it did: the dock may have closed by itself)."""
    if shell.request("dock", action="toggle") != {"open": open_}:
        assert shell.request("dock", action="toggle") == {"open": open_}


def commits_per_second(shell: Shell) -> float:
    """How often the process commits a frame over the next COMMITS_WINDOW_S (WAYLAND_DEBUG logs every request)."""
    start = shell.log.stat().st_size
    time.sleep(COMMITS_WINDOW_S)
    with shell.log.open("rb") as log:
        log.seek(start)
        written = log.read().decode(errors="replace")
    return len(COMMIT.findall(written)) / COMMITS_WINDOW_S


def test_the_dock_rests_wakes_opens_and_closes(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET)) as shell:
        assert shown_tiles(shell) == [], "tiles are hidden at rest"
        resting = orb_brightness(shell)
        orb_x, orb_y, _w, _h = on_screen(shell, ORB) or (0, 0, 0, 0)
        shell.pointer(orb_x + 40, SCREEN[1] - 10)  # into the strip along the bottom, near the orb
        assert wait_for(lambda: orb_brightness(shell) > resting + 10), "the orb brightens as the pointer comes near"
        shell.pointer(orb_x + 400, 300)
        assert wait_for(lambda: abs(orb_brightness(shell) - resting) < 3), "the orb rests when the pointer leaves"
        shell.click(orb_x, orb_y)  # a click on the orb opens the dock (and gives it the keyboard)
        assert wait_for(lambda: shown_tiles(shell) == TILES), "opening shows every tile, All applications at the apex"

        def _arc_settled() -> bool:
            a = on_screen(shell, "All applications")
            b = on_screen(shell, "Test Browser")
            return a is not None and b is not None and a[1] < b[1] and b[0] < a[0]

        assert wait_for(_arc_settled, timeout=SETTLE_S), "the tiles settle on an arc above the orb"
        apex = on_screen(shell, "All applications")
        browser = on_screen(shell, "Test Browser")
        assert apex is not None
        assert browser is not None
        assert apex[1] < browser[1], "the tiles stand on an arc above the orb"
        assert browser[0] < apex[0], "pinned apps split around the apex"
        focus_dock(shell)
        shell.key("Escape")
        assert wait_for(lambda: shown_tiles(shell) == []), "Esc closes the dock at once"
        assert shell.request("dock", action="toggle") == {"open": True}
        assert wait_for(lambda: shown_tiles(shell) == TILES)
        shell.click(20, 20)  # anywhere else on screen: the click catcher under the open dock takes it
        assert wait_for(lambda: shown_tiles(shell) == []), "a click away from the dock closes it"
        assert shell.request("dock", action="wake") == {"open": False}
        assert wait_for(lambda: orb_brightness(shell) > resting + 10), "the wake key makes the orb fully visible"
        shell.configure(config('[dock]\npinned = ["test-calculator.desktop"]\n', QUIET))

        rebuilt = ["All applications", "Calculator"]

        def tiles_when_opened() -> list[str]:
            shell.pointer(orb_x, orb_y)  # over the dock: away from it, the open dock closes by itself
            set_open(shell, open_=True)
            wait_for(lambda: sorted(shown_tiles(shell)) == rebuilt, timeout=SETTLE_S)  # past the burst
            found = shown_tiles(shell)
            set_open(shell, open_=False)
            return found

        assert wait_for(lambda: sorted(tiles_when_opened()) == rebuilt), "new pins rebuild"


LEAVE_CLOSE_S = 1.2  # crates/neodesk-shell/src/dock/window.rs LEAVE_CLOSE: the open dock closes this long after
OPENINGS = 4  # the click catcher once mapped above the dock now and then, depending on which surface committed first


def test_the_dock_opened_under_a_resting_pointer_stays_open(tmp_path: Path) -> None:
    """A key opens the dock where the pointer rests: the click catcher under it must not take the pointer away."""
    with running(tmp_path, config(PINS, QUIET)) as shell:
        orb_x, orb_y, _w, _h = on_screen(shell, ORB) or (0, 0, 0, 0)
        shell.pointer(orb_x, orb_y)
        for _ in range(OPENINGS):
            assert shell.request("dock", action="toggle") == {"open": True}
            assert wait_for(lambda: shown_tiles(shell) == TILES)
            time.sleep(LEAVE_CLOSE_S + SETTLE_S)
            assert shown_tiles(shell) == TILES, "still open: the pointer never left it"
            assert shell.request("dock", action="toggle") == {"open": False}
            assert wait_for(lambda: shown_tiles(shell) == [])


def test_a_tile_starts_its_app_and_the_dock_folds(tmp_path: Path) -> None:
    probe = tmp_path / "launched"
    entry = f'[Desktop Entry]\nType=Application\nName=Launch Probe\nExec=sh -c "echo ran > {probe}"\n'
    pins = '[dock]\npinned = ["launch-probe.desktop", "test-calculator.desktop"]\n'
    with running(tmp_path, config(pins, QUIET), run_launched=True, apps={"launch-probe.desktop": entry}) as shell:
        orb_x, orb_y, _w, _h = on_screen(shell, ORB) or (0, 0, 0, 0)
        shell.click(orb_x, orb_y)
        assert wait_for(lambda: on_screen(shell, "Launch Probe") is not None), "the pin has its tile"
        focus_dock(shell)
        shell.key("Left")  # from the apex, the keyboard moves to the tile on its left
        shell.key("Return")
        assert wait_for(probe.is_file), "Enter on a tile starts its app"
        assert probe.read_text(encoding="utf-8").strip() == "ran"
        started = shell.launches()[-1]
        assert started[:5] == ["--user", "--scope", "--slice=app.slice", "--collect", "--quiet"]
        assert re.fullmatch(r"--unit=app-neodesk-launch\\x2dprobe-[0-9a-f]{12}\.scope", started[5]), started
        assert started[6:9] == ["--", "gio", "launch"], "in its own named systemd scope, through gio launch"
        assert wait_for(lambda: on_screen(shell, "Launch Probe") is None), "and the dock folds back into the orb"
        shell.request("dock", action="toggle")
        assert wait_for(lambda: on_screen(shell, "Calculator") is not None)
        assert shell.act("Calculator", "button"), "a tile can be clicked"
        assert wait_for(lambda: any("test-calculator.desktop" in a[-1] for a in shell.launches()))


@pytest.mark.gpu
def test_the_resting_orb_draws_at_its_low_rate_awake_at_the_displays_and_not_at_all_when_still(
    tmp_path: Path,
) -> None:
    require_idle("the orb's frame rates")
    with running(tmp_path, config(PINS, QUIET), gpu=True, extra_env={"WAYLAND_DEBUG": "client"}) as shell:
        time.sleep(SETTLE_S)
        resting = commits_per_second(shell)
        assert 10 <= resting <= 30, f"the resting orb is drawn at its own low rate (20 a second): {resting}"
        shell.request("dock", action="toggle")
        time.sleep(SETTLE_S)  # past the burst
        awake = commits_per_second(shell)
        assert awake >= 45, f"the awake orb follows the display (60 a second): {awake}"
        shell.request("dock", action="toggle")
        shell.configure(config(PINS, QUIET, REDUCED))
        time.sleep(SETTLE_S)
        still = commits_per_second(shell)
        assert still < 1, f"with animations off the orb is a still image (nothing is drawn): {still}"


def tile_sizes(shell: Shell) -> dict[str, tuple[float, float, float]]:
    """Every showing tile's centre and width, from one reading of the tree."""
    tree = shell.tree()
    if not any(n["role"] == "frame" and n["name"] == "Dock" for n in tree):
        return {}
    found = {}
    for name in TILES:
        tile = placed(tree, name)
        if tile is not None:
            found[name] = (tile[0], tile[1], tile[2])
    return found


def test_tiles_grow_under_the_pointer_by_the_magnification_and_spacing_scales_the_gaps(tmp_path: Path) -> None:
    plain = config(PINS, QUIET, "[dock]\nmagnification = 1.0\narc_spacing = 1.0\n")
    with running(tmp_path, plain) as shell:
        shell.request("dock", action="toggle")
        assert wait_for(lambda: len(tile_sizes(shell)) == len(TILES))
        time.sleep(SETTLE_S)
        resting = tile_sizes(shell)
        width = resting["Test Browser"][2]
        gap = math.dist(resting["Test Browser"][:2], resting["All applications"][:2]) - width
        bx, by, _w = resting["Test Browser"]
        shell.pointer(bx, by)
        time.sleep(SETTLE_S)
        assert all(abs(t[2] - width) < 1 for t in tile_sizes(shell).values()), "at magnification 1 no tile grows"
        shell.request("dock", action="toggle")
        shell.configure(config(PINS, QUIET, "[dock]\nmagnification = 2.0\narc_spacing = 1.6\n"))
        time.sleep(SETTLE_S)
        shell.request("dock", action="toggle")
        assert wait_for(lambda: len(tile_sizes(shell)) == len(TILES))
        time.sleep(SETTLE_S)
        spread = tile_sizes(shell)
        wide_gap = math.dist(spread["Test Browser"][:2], spread["All applications"][:2]) - width
        assert abs(wide_gap / gap - 1.6) < 0.05, f"arc spacing scales the gap between tiles: {wide_gap / gap}"
        bx, by, _w = spread["Test Browser"]
        shell.pointer(bx, by)
        assert wait_for(lambda: tile_sizes(shell)["Test Browser"][2] > width * 1.9), "the tile under the pointer grows"
        grown = tile_sizes(shell)
        assert width < grown["All applications"][2] < width * 2, "its neighbour grows less"
        assert abs(grown["Calculator"][2] - width) < 1, "a tile two along does not grow"
        assert all(math.dist(grown[n][:2], spread[n][:2]) < 1 for n in TILES), "growing tiles keep their centres"
        shell.pointer(bx, SCREEN[1] - 10)  # down by the orb, off the row of tiles
        assert wait_for(lambda: all(abs(t[2] - width) < 1 for t in tile_sizes(shell).values())), "and shrink back"
        shell.request("dock", action="toggle")
        shell.configure(config(PINS, QUIET, "[dock]\nmagnify = false\nmagnification = 2.0\n"))
        time.sleep(SETTLE_S)
        shell.request("dock", action="toggle")
        assert wait_for(lambda: len(tile_sizes(shell)) == len(TILES))
        time.sleep(SETTLE_S)
        flat = tile_sizes(shell)
        shell.pointer(*flat["Test Browser"][:2])
        time.sleep(SETTLE_S)
        assert abs(tile_sizes(shell)["Test Browser"][2] - flat["Test Browser"][2]) < 1, "magnify off: none grows"


def slide_to_end(shell: Shell, name: str, key: str, *, forward: bool = False) -> None:
    """In Settings, move the slider called ``name`` to an end with the keyboard (End: its highest, Home: its lowest).

    The keyboard gets there with Tab (``forward``) or Shift+Tab, as ``tests.ui.test_shell_settings.tab_to`` explains.
    """
    tab_to(shell, name, ("slider",), forward=forward)
    shell.key(key)


def test_the_tile_size_and_magnification_set_in_settings_reach_the_running_dock(tmp_path: Path) -> None:
    """Owner, 2026-11-30: the tiles' size and the magnification are set in Settings > Dock; the dock follows at once."""
    with running(tmp_path, config(PINS, QUIET)) as shell:
        set_open(shell, open_=True)
        assert wait_for(lambda: len(tile_sizes(shell)) == len(TILES))
        time.sleep(SETTLE_S)
        assert all(abs(w - 56) < 1 for _x, _y, w in tile_sizes(shell).values()), "56 px by default"
        set_open(shell, open_=False)
        assert shell.request("settings", page="dock") == {"open": True}
        advanced = "Advanced Dock settings"
        assert wait_for(lambda: bool(shell.showing(advanced))), "the Dock page is shown"
        assert shell.act(advanced), "its Advanced settings open"
        assert wait_for(lambda: bool(shell.showing("Tile size", "slider")))
        slide_to_end(shell, "Tile size", "End")
        slide_to_end(shell, "Size", "End")  # Magnification > Size
        saved = shell.config_file
        assert wait_for(lambda: saved.exists() and "tile_size = 72" in saved.read_text(encoding="utf-8")), "saved"
        assert wait_for(lambda: "magnification = 2.0" in saved.read_text(encoding="utf-8")), "saved"

        def opened_at(size: float) -> dict[str, tuple[float, float, float]]:
            set_open(shell, open_=True)
            assert wait_for(lambda: len(tile_sizes(shell)) == len(TILES))
            time.sleep(SETTLE_S)
            found = tile_sizes(shell)
            # (extents are whole pixels around a tile that may sit half a pixel off the grid)
            assert all(abs(w - size) <= 1 for _x, _y, w in found.values()), f"{size} px tiles: {found}"
            return found

        large = opened_at(72)
        shell.pointer(*large["Test Browser"][:2])
        assert wait_for(lambda: (t := tile_sizes(shell).get("Test Browser")) is not None and t[2] > 72 * 1.9), (
            "the whole tile grows by 2"
        )
        grown: dict[str, tuple[float, float, float]] = {}

        def all_grown() -> bool:
            grown.clear()
            grown.update(tile_sizes(shell))
            return len(grown) == len(TILES) and grown["Test Browser"][2] > 72 * 1.9

        assert wait_for(all_grown)
        assert 72 < grown["All applications"][2] < 72 * 1.9, f"its neighbour less: {grown}"
        assert grown["Calculator"][2] < grown["All applications"][2], f"the next one less again: {grown}"
        shell.pointer(large["Test Browser"][0], SCREEN[1] - 10)
        set_open(shell, open_=False)
        assert shell.request("settings", page="dock") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Tile size", "slider")))
        slide_to_end(shell, "Tile size", "Home", forward=True)  # from Size, where the keyboard was left
        assert wait_for(lambda: "tile_size = 40" in saved.read_text(encoding="utf-8")), "saved"
        small = opened_at(40)
        assert all(math.dist(small[n][:2], large[n][:2]) < 1 for n in TILES), "the tiles keep their places on the arc"


def test_wake_on_approach_and_the_wake_distance_are_followed(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET)) as shell:
        resting = orb_brightness(shell)
        orb_x, _y, _w, _h = on_screen(shell, ORB) or (0, 0, 0, 0)

        def wakes_at(distance: float) -> bool:
            shell.pointer(orb_x + distance, SCREEN[1] - 10)
            woken = wait_for(lambda: orb_brightness(shell) > resting + 10, timeout=2.0)
            shell.pointer(orb_x, 300)
            wait_for(lambda: abs(orb_brightness(shell) - resting) < 3)
            return woken

        assert wakes_at(60), "by default the pointer near the orb wakes it"
        shell.configure(config(PINS, QUIET, "[dock]\nwake_on_approach = false\n"))
        time.sleep(SETTLE_S)
        assert not wakes_at(60), "with wake on approach off it does not"
        shell.configure(config(PINS, QUIET, "[dock]\nwake_distance = 40\n"))
        time.sleep(SETTLE_S)
        assert not wakes_at(60), "a shorter wake distance leaves it asleep there"
        shell.configure(config(PINS, QUIET, "[dock]\nwake_distance = 200\n"))
        time.sleep(SETTLE_S)
        assert wakes_at(150), "a longer one wakes it from farther"


@pytest.mark.gpu
def test_the_animation_speed_sets_how_long_the_burst_takes(tmp_path: Path) -> None:
    def opened_after(shell: Shell, seconds: float) -> bool:
        shell.request("dock", action="toggle")
        time.sleep(seconds)
        sizes = tile_sizes(shell)
        shell.request("dock", action="toggle")
        time.sleep(SETTLE_S)
        return len(sizes) == len(TILES) and all(abs(w - 56) < 1 for _x, _y, w in sizes.values())

    require_idle("how far the burst has got after 0.2 s")
    with running(tmp_path, config(PINS, QUIET, "[dock]\nanimation_speed = 4.0\nmagnify = false\n"), gpu=True) as shell:
        assert opened_after(shell, 0.2), "at speed 4 the burst is over in a fraction of a second"
        shell.configure(config(PINS, QUIET, "[dock]\nanimation_speed = 0.25\nmagnify = false\n"))
        time.sleep(SETTLE_S)
        assert not opened_after(shell, 0.2), "at speed 0.25 the tiles are still on their way"


def test_reduced_motion_opens_at_once(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, REDUCED)) as shell:
        shell.request("dock", action="toggle")
        assert shown_tiles(shell) == TILES, "reduced motion opens instantly"
        sizes = tile_sizes(shell)
        assert all(abs(w - 56) < 1 for _x, _y, w in sizes.values()), "at their full size"


@pytest.mark.gpu
def test_the_animations_setting_reaches_the_running_dock(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, SLOW), gpu=True) as shell:

        def opens_at_once() -> bool:
            shell.request("dock", action="toggle")
            sizes = tile_sizes(shell)
            at_once = shown_tiles(shell) == TILES and all(abs(w - 56) < 1 for _x, _y, w in sizes.values())
            shell.request("dock", action="toggle")
            assert wait_for(lambda: shown_tiles(shell) == []), "the dock closes"
            return at_once

        require_idle("catching the burst on its way")  # (a tree read under load can come after it)
        assert not opens_at_once(), "with animations the tiles burst out"
        shell.configure(config(PINS, QUIET, SLOW, REDUCED))
        assert wait_for(opens_at_once), "the Animations setting reaches the running dock: False"


def test_the_dock_moves_to_the_monitor_its_settings_name(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET)) as shell:
        shell.sway("create_output")
        assert wait_for(lambda: shell.showing("Wallpaper HEADLESS-2", "frame")), "the new output has its wallpaper"

        def orb_on(output: str) -> bool:
            shot = shell.screen(output)
            corner = shot.at(0, shot.height - 1)
            middle = shot.width // 2
            return any(
                shot.at(x, y) != corner
                for y in range(shot.height - 80, shot.height)
                for x in range(middle - 80, middle + 80)
            )

        assert orb_on("HEADLESS-1")
        assert not orb_on("HEADLESS-2")
        shell.configure(config(PINS, QUIET, '[dock]\nmonitor = "HEADLESS-2"\n'))
        assert wait_for(lambda: orb_on("HEADLESS-2") and not orb_on("HEADLESS-1")), "it moves to the named monitor"
        shell.configure(config(PINS, QUIET, '[dock]\nmonitor = "NOT-CONNECTED-9"\n'))
        assert wait_for(lambda: orb_on("HEADLESS-1") != orb_on("HEADLESS-2")), (
            "one not connected: the compositor chooses"
        )


def test_pins_follow_apps_being_installed_and_never_change_under_the_pointer(tmp_path: Path) -> None:
    with running(tmp_path, config('[dock]\npinned = ["test-later.desktop"]\n', QUIET)) as shell:
        shell.request("dock", action="toggle")
        assert wait_for(lambda: shown_tiles(shell) == ["All applications"]), "a pinned app not installed has no tile"
        shell.request("dock", action="toggle")
        later = shell.data / "applications" / "test-later.desktop"
        later.write_text("[Desktop Entry]\nType=Application\nName=Later\nExec=/usr/bin/true\n", encoding="utf-8")

        def has_later() -> bool:
            shell.request("dock", action="toggle")
            found = on_screen(shell, "Later") is not None
            shell.request("dock", action="toggle")
            return found

        assert wait_for(has_later), "installing it adds its tile"
        shell.request("dock", action="toggle")
        assert wait_for(lambda: on_screen(shell, "Later") is not None)
        later.unlink()
        time.sleep(SETTLE_S * 2)
        assert on_screen(shell, "Later") is not None, "tiles never change under the pointer"
        shell.request("dock", action="toggle")
        assert wait_for(lambda: not has_later()), "removing it takes its tile away once the dock closes"


def test_the_dock_controls_are_named_and_reachable(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, REDUCED)) as shell:
        shell.request("dock", action="toggle")
        buttons = [n for n in shell.tree() if n["role"] == "button" and n["showing"]]
        assert {n["name"] for n in buttons} >= {ORB, *TILES}
        assert all(n["name"] and n["focusable"] for n in buttons), buttons


def test_right_clicking_a_dock_tile_opens_its_menu_and_unpins(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, REDUCED)) as shell:
        assert shell.request("dock", action="toggle") == {"open": True}
        assert wait_for(lambda: on_screen(shell, "Test Browser") is not None)
        bx, by, _w, _h = on_screen(shell, "Test Browser") or (0, 0, 0, 0)
        shell.click(bx, by, button="right")
        assert wait_for(lambda: shell.showing("Remove from dock", "button")), "right-click opens the tile's menu"
        assert shell.showing("Open", "button")
        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Remove from dock", "button")), "Esc closes the menu"
        assert shown_tiles(shell) == TILES, "Esc on the menu keeps the dock open"
        shell.click(bx, by, button="right")
        assert wait_for(lambda: shell.showing("Remove from dock", "button"))
        assert shell.act("Remove from dock", "button")
        assert wait_for(lambda: on_screen(shell, "Test Browser") is None), "unpinning removes the tile from the dock"
        assert "test-browser.desktop" not in shell.config_file.read_text(encoding="utf-8")
