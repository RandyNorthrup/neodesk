# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Multi-geometry, multi-orientation, and multi-DPI responsive sizing tests for NeoDesk native apps.

Verifies ``neodesk-calculator``, ``neodesk-notes``, ``neodesk-store``, and ``neodesk-setup`` inside isolated
headless Sway across three distinct viewport shapes:
- Wide desktop (``1280x800 scale 1``)
- Portrait / narrow tiled split (``480x900 scale 1``)
- High-zoom 2x HiDPI compact viewport (``1280x800 scale 2`` -> ``640x400`` logical)

Asserts zero GTK/GLib warnings, zero off-screen clipping, centered Calculator layout on wide screens, and
adaptive collapsible sidebars in Notes and App Store on compact/portrait layouts.
"""

from __future__ import annotations

import re
import struct
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for
from tests.ui.shell_goldens import CONFIG
from tests.ui.test_viewer_native import _make_png

ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")


@pytest.fixture(scope="session")
def responsive_apps_built() -> None:
    """Build the native shell and standalone apps exercised by responsive layout tests."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-calculator",
            "-p",
            "neodesk-notes",
            "-p",
            "neodesk-store",
            "-p",
            "neodesk-setup",
            "-p",
            "neodesk-camera",
            "-p",
            "neodesk-edit",
            "-p",
            "neodesk-view",
            "-p",
            "neodesk-player",
            "-p",
            "neodesk-compat",
            "-p",
            "neodesk-shell",
            "--bin",
            "neodesk-calculator",
            "--bin",
            "neodesk-notes",
            "--bin",
            "neodesk-store",
            "--bin",
            "neodesk-setup",
            "--bin",
            "neodesk-camera",
            "--bin",
            "neodesk-edit",
            "--bin",
            "neodesk-view",
            "--bin",
            "neodesk-player",
            "--bin",
            "neodesk-compat",
            "--bin",
            "neodesk-shell",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("responsive_apps_built")]
__all__ = ["responsive_apps_built"]


def _showing_nodes(shell: shell_driver.Shell) -> list[dict[str, object]]:
    return [n for n in shell.tree() if n.get("showing")]


def _showing_buttons(shell: shell_driver.Shell) -> dict[str, dict[str, object]]:
    return {
        str(n["name"]): n
        for n in _showing_nodes(shell)
        if n.get("role") in {"button", "push button", "toggle button"} and n.get("name")
    }


def _extents(node: dict[str, object]) -> tuple[int, int, int, int]:
    raw = node.get("extents")
    assert isinstance(raw, list)
    assert len(raw) == 4
    return int(raw[0]), int(raw[1]), int(raw[2]), int(raw[3])


def _assert_no_gtk_complaints(shell: shell_driver.Shell) -> None:
    bad = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
    assert not bad, "unexpected GTK/GLib diagnostics:\n" + "\n".join(bad)


def _assert_inside_viewport(node: dict[str, object], max_w: int, max_h: int, label: str) -> tuple[int, int, int, int]:
    x, y, w, h = _extents(node)
    assert w > 0, f"{label} has zero width: {node}"
    assert h > 0, f"{label} has zero height: {node}"
    assert x >= -2, f"{label} clips left edge (x={x})"
    assert y >= -2, f"{label} clips top edge (y={y})"
    assert x + w <= max_w + 4, f"{label} clips right edge ({x}+{w} > {max_w})"
    assert y + h <= max_h + 4, f"{label} clips bottom edge ({y}+{h} > {max_h})"
    return x, y, w, h


@pytest.mark.parametrize(
    ("sway_cfg", "logical_w", "logical_h", "mode"),
    [
        ("output HEADLESS-1 resolution 1280x800 scale 1\n", 1280, 800, "wide-centered"),
        ("output HEADLESS-1 resolution 480x900 scale 1\n", 480, 900, "portrait"),
        ("output HEADLESS-1 resolution 1280x800 scale 2\n", 640, 400, "zoomed-2x"),
    ],
)
def test_calculator_centered_and_responsive(
    tmp_path: Path,
    sway_cfg: str,
    logical_w: int,
    logical_h: int,
    mode: str,
) -> None:
    """Calculator centers its keypad cleanly on wide screens and never clips on portrait or 2x zoom."""
    binary = cargo_target.debug() / "neodesk-calculator"
    with shell_driver.running(
        tmp_path,
        command=[str(binary)],
        ready_line="\0never\0",
        wait=False,
        sway_config=sway_cfg,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "=" in _showing_buttons(shell) and "%" in _showing_buttons(shell)), (
            f"calculator never opened ({mode}): {shell.output()[-1500:]}"
        )
        btns = _showing_buttons(shell)
        px, _py, _pw, _ph = _assert_inside_viewport(btns["%"], logical_w, logical_h, "% key")
        ex, _ey, ew, _eh = _assert_inside_viewport(btns["="], logical_w, logical_h, "= key")
        if mode == "wide-centered":
            left_margin = px
            right_margin = logical_w - (ex + ew)
            assert left_margin > 300, f"calculator is left-aligned instead of centered (left={left_margin})"
            assert right_margin > 300, f"calculator is right-aligned instead of centered (right={right_margin})"
            mode_btn = btns.get("Calculator mode")
            assert mode_btn is not None, "Calculator mode dropdown missing accessible name"
            mx, _my, mw, _mh = _extents(mode_btn)
            header_mid = mx + mw / 2.0
            # GTK 4's Atspi.Component.get_extents(WINDOW) omits ancestor CSS padding/border (19 px across
            # .calc-stage/.calc-card/.calc-grid vs 6 px on headerbar), shifting AT-SPI keypad extents left
            # relative to the headerbar. Check the headerbar's own AT-SPI center AND the actual rendered
            # pixels of the calculator card on screen so centering is verified without that 13 px artifact.
            header_bars = [
                _extents(n)
                for n in _showing_nodes(shell)
                if n.get("role") == "panel"
                and _extents(n)[1] == 0
                and _extents(n)[2] >= logical_w - 40
                and 16 <= _extents(n)[3] <= 64
            ]
            assert header_bars, "calculator header bar missing from accessibility tree"
            hx, _hy, hw, _hh = min(header_bars, key=lambda b: b[2])
            header_bar_mid = hx + hw / 2.0
            assert abs(header_mid - header_bar_mid) <= 6, (
                f"calculator mode picker off-center in header: mode_mid={header_mid}, header_bar_mid={header_bar_mid}"
            )
            shot = shell.screen()
            mid_y = logical_h // 2
            bg = shot.at(20, mid_y)
            card_xs = [x for x in range(20, logical_w - 20) if shot.at(x, mid_y) != bg]
            assert card_xs, "calculator card not visible in rendered screenshot"
            rendered_card_mid = (min(card_xs) + max(card_xs)) / 2.0
            screen_mid = logical_w / 2.0
            assert abs(rendered_card_mid - screen_mid) <= 6, (
                f"calculator card off-center on screen: rendered_card_mid={rendered_card_mid}, screen_mid={screen_mid}"
            )
        _assert_no_gtk_complaints(shell)


@pytest.mark.parametrize(
    ("sway_cfg", "logical_w", "logical_h", "expected_toggle"),
    [
        ("output HEADLESS-1 resolution 1280x800 scale 1\n", 1280, 800, "hidden"),
        ("output HEADLESS-1 resolution 480x900 scale 1\n", 480, 900, "shown"),
        ("output HEADLESS-1 resolution 1280x800 scale 2\n", 640, 400, "shown"),
    ],
)
def test_notes_responsive_tiers(
    tmp_path: Path,
    sway_cfg: str,
    logical_w: int,
    logical_h: int,
    expected_toggle: str,
) -> None:
    """Notes adapts from 3-pane wide layout to collapsible sidebar / single-pane without clipping."""
    binary = cargo_target.debug() / "neodesk-notes"
    with shell_driver.running(
        tmp_path,
        command=[str(binary)],
        ready_line="\0never\0",
        wait=False,
        sway_config=sway_cfg,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "+ New Note" in _showing_buttons(shell)), (
            f"notes never opened: {shell.output()[-1500:]}"
        )
        btns = _showing_buttons(shell)
        _assert_inside_viewport(btns["+ New Note"], logical_w, logical_h, "+ New Note")
        has_toggle = "Toggle folders sidebar" in btns
        want = expected_toggle == "shown"
        assert has_toggle is want, f"folders toggle mismatch at {logical_w}x{logical_h}: {has_toggle} != {want}"
        _assert_no_gtk_complaints(shell)


@pytest.mark.parametrize(
    ("sway_cfg", "logical_w", "logical_h", "expected_toggle"),
    [
        ("output HEADLESS-1 resolution 1280x800 scale 1\n", 1280, 800, "hidden"),
        ("output HEADLESS-1 resolution 480x900 scale 1\n", 480, 900, "shown"),
        ("output HEADLESS-1 resolution 1280x800 scale 2\n", 640, 400, "shown"),
    ],
)
def test_store_responsive_sidebar_and_grid(
    tmp_path: Path,
    sway_cfg: str,
    logical_w: int,
    logical_h: int,
    expected_toggle: str,
) -> None:
    """App Store collapses its category sidebar cleanly on narrow/zoomed screens with zero clipping."""
    binary = cargo_target.debug() / "neodesk-store"
    with shell_driver.running(
        tmp_path,
        command=[str(binary)],
        ready_line="\0never\0",
        wait=False,
        sway_config=sway_cfg,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Refresh" in _showing_buttons(shell)), f"store never opened: {shell.output()[-1500:]}"
        btns = _showing_buttons(shell)
        _assert_inside_viewport(btns["Refresh"], logical_w, logical_h, "Refresh")
        has_toggle = "Toggle categories sidebar" in btns
        want = expected_toggle == "shown"
        assert has_toggle is want, f"store toggle mismatch at {logical_w}x{logical_h}: {has_toggle} != {want}"
        _assert_no_gtk_complaints(shell)


def test_setup_wizard_fits_zoomed_viewport(tmp_path: Path) -> None:
    """Setup Wizard stays centered and keeps Next/Back controls reachable on compact 640x400 (2x zoom)."""
    binary = cargo_target.debug() / "neodesk-setup"
    with shell_driver.running(
        tmp_path,
        command=[str(binary)],
        ready_line="\0never\0",
        wait=False,
        sway_config="output HEADLESS-1 resolution 1280x800 scale 2\n",
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Next" in _showing_buttons(shell)), f"setup never opened: {shell.output()[-1500:]}"
        btns = _showing_buttons(shell)
        _assert_inside_viewport(btns["Next"], 640, 400, "Next button")
        _assert_no_gtk_complaints(shell)


@pytest.mark.parametrize(
    ("sway_cfg", "logical_w", "logical_h"),
    [
        ("output HEADLESS-1 resolution 480x900 scale 1\n", 480, 900),
        ("output HEADLESS-1 resolution 1280x800 scale 2\n", 640, 400),
    ],
)
def test_shell_osk_and_overlays_fit_portrait_and_zoomed(
    tmp_path: Path,
    sway_cfg: str,
    logical_w: int,
    logical_h: int,
) -> None:
    """On-Screen Keyboard, Settings, Task Manager, and All Apps fit cleanly without clipping on portrait & 2x HiDPI."""
    binary = cargo_target.debug() / "neodesk-shell"
    with shell_driver.running(
        tmp_path,
        CONFIG,
        command=[str(binary)],
        sway_config=sway_cfg,
    ) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        # 1. On-Screen Keyboard must never clip its right-most chrome (Hide Keyboard) or Return key.
        assert shell.request("keyboard", action="open") == {"open": True, "emoji": False}
        assert wait_for(lambda: bool(shell.showing("Hide Keyboard", "button")))
        hide_btn = shell.showing("Hide Keyboard", "button")[0]
        _assert_inside_viewport(hide_btn, logical_w, logical_h, "OSK Hide Keyboard")
        ret_btn = shell.showing("↵", "button")[0]
        _assert_inside_viewport(ret_btn, logical_w, logical_h, "OSK Return key")
        assert shell.request("keyboard", action="close") == {"open": False, "emoji": False}

        # 2. Settings sheet must switch to compact layout and keep Close Settings inside the viewport.
        shell.request("settings", page="display")
        assert wait_for(lambda: bool(shell.showing("Close Settings", "button")))
        _assert_inside_viewport(shell.showing("Close Settings", "button")[0], logical_w, logical_h, "Close Settings")
        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Close Settings", "button"))

        # 3. Task Manager sheet must keep Close Task Manager inside the viewport.
        shell.request("task-manager", tab="processes")
        assert wait_for(lambda: bool(shell.showing("Close Task Manager", "button")))
        _assert_inside_viewport(
            shell.showing("Close Task Manager", "button")[0], logical_w, logical_h, "Close Task Manager"
        )
        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Close Task Manager", "button"))

        # 4. All Apps sheet must fit inside narrow portrait & 2x HiDPI viewports.
        shell.request("all-apps")
        assert wait_for(lambda: bool(shell.showing("Show favorites", "button")))
        _assert_inside_viewport(
            shell.showing("Show favorites", "button")[0], logical_w, logical_h, "All Apps Show favorites"
        )
        _assert_no_gtk_complaints(shell)


@pytest.mark.parametrize(
    ("sway_cfg", "logical_w", "logical_h"),
    [
        ("output HEADLESS-1 resolution 480x900 scale 1\n", 480, 900),
        ("output HEADLESS-1 resolution 1280x800 scale 2\n", 640, 400),
    ],
)
def test_camera_and_edit_fit_portrait_and_zoomed(
    tmp_path: Path,
    sway_cfg: str,
    logical_w: int,
    logical_h: int,
) -> None:
    """Camera and Text Editor keep all primary controls inside portrait and 2x-zoomed logical viewports."""
    cam_dir = tmp_path / "cam"
    cam_dir.mkdir()
    cam_bin = cargo_target.debug() / "neodesk-camera"
    with shell_driver.running(
        cam_dir,
        command=[str(cam_bin), "--demo"],
        ready_line="\0never\0",
        wait=False,
        sway_config=sway_cfg,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Video" in _showing_buttons(shell)), f"camera never opened: {shell.output()[-1500:]}"
        btns = _showing_buttons(shell)
        _assert_inside_viewport(btns["Photo"], logical_w, logical_h, "Camera Photo")
        _assert_inside_viewport(btns["Video"], logical_w, logical_h, "Camera Video")
        _assert_no_gtk_complaints(shell)

    edit_dir = tmp_path / "edit"
    edit_dir.mkdir()
    edit_bin = cargo_target.debug() / "neodesk-edit"
    with shell_driver.running(
        edit_dir,
        command=[str(edit_bin)],
        ready_line="\0never\0",
        wait=False,
        sway_config=sway_cfg,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Save" in _showing_buttons(shell)), f"edit never opened: {shell.output()[-1500:]}"
        btns = _showing_buttons(shell)
        _assert_inside_viewport(btns["Save"], logical_w, logical_h, "Edit Save")
        _assert_no_gtk_complaints(shell)


# A tile beside another window, a whole screen, a portrait one, a zoomed one: every app looks different in some of them.
WINDOW_SIZES = ((1280, 800), (480, 900), (1400, 900), (640, 400), (950, 500), (400, 700), (1280, 800), (950, 500))


def _windows_program() -> bytes:
    """The headers of a 64-bit Windows program with a window; it has nothing to run."""
    start = b"MZ".ljust(0x3C, b"\0") + struct.pack("<I", 0x40)
    optional = struct.pack("<H", 0x20B).ljust(68, b"\0") + struct.pack("<H", 2)
    return start + b"PE\0\0" + struct.pack("<HHIIIHH", 0x8664, 0, 0, 0, 0, 0xF0, 0x22) + optional.ljust(0xF0, b"\0")


def _window_size(shell: shell_driver.Shell) -> tuple[int, int]:
    """The size of the app's widest window, without its shadow; nothing while it has none."""
    frames = [_extents(n)[2:] for n in _showing_nodes(shell) if n.get("role") in {"frame", "window", "dialog"}]
    return max(frames, default=(0, 0))


def _has_size(shell: shell_driver.Shell, size: tuple[int, int]) -> bool:
    """Whether the app's window gets ``size``; asked until it does or the app ends."""
    wait_for(lambda: _window_size(shell) == size or shell.process.poll() is not None)
    return _window_size(shell) == size


@pytest.mark.parametrize(
    ("program", "words"),
    [
        ("neodesk-calculator", []),
        ("neodesk-camera", ["--demo"]),
        ("neodesk-compat", ["--vr-hub"]),
        ("neodesk-compat", ["{home}/setup.exe"]),
        ("neodesk-edit", []),
        ("neodesk-notes", []),
        ("neodesk-player", []),
        ("neodesk-setup", []),
        ("neodesk-store", []),
        ("neodesk-store", ["--msstore-app"]),
        ("neodesk-view", ["{home}/picture.png"]),
    ],
)
def test_apps_live_through_every_window_size(tmp_path: Path, program: str, words: list[str]) -> None:
    """An app opens in a small tile and follows its window through every shape and back, without one complaint."""
    files = tmp_path / "files"
    files.mkdir()
    (files / "setup.exe").write_bytes(_windows_program())
    (files / "picture.png").write_bytes(_make_png(640, 360, (40, 90, 160)))
    with shell_driver.running(
        tmp_path,
        command=[str(cargo_target.debug() / program), *(word.format(home=files) for word in words)],
        ready_line="\0never\0",
        wait=False,
        sway_config="output HEADLESS-1 resolution 950x500 scale 1\ndefault_border none\n",
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
        # The installer's window gets Wine ready for its app, which takes longer than this test and outlives it.
        programs={"wine": "#!/bin/sh\nexit 1\n", "wineboot": "#!/bin/sh\nexit 1\n"},
    ) as shell:
        assert _has_size(shell, (950, 500)), f"never opened: {shell.output()[-1500:]}"
        for size in WINDOW_SIZES:
            shell.resize_screen(*size)
            followed = _has_size(shell, size)
            assert shell.process.poll() is None, f"ended at {size}: {shell.output()[-1500:]}"
            assert followed, f"{_window_size(shell)} in a tile of {size}: {shell.output()[-1500:]}"
        _assert_no_gtk_complaints(shell)
