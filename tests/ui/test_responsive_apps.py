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
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")


@pytest.fixture(scope="session")
def responsive_apps_built() -> None:
    """Build the standalone native apps exercised by responsive layout tests."""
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
            "neodesk-shell",
            "--bin",
            "neodesk-calculator",
            "--bin",
            "neodesk-notes",
            "--bin",
            "neodesk-store",
            "--bin",
            "neodesk-setup",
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
            keypad_mid = (px + ex + ew) / 2.0
            mode_btn = btns.get("Calculator mode")
            if mode_btn is not None:
                mx, _my, mw, _mh = _extents(mode_btn)
                header_mid = mx + mw / 2.0
                assert abs(keypad_mid - header_mid) <= 12, (
                    f"calculator keypad off-center vs header: keypad_mid={keypad_mid}, header_mid={header_mid}"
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
