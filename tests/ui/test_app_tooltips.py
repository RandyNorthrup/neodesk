# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end headless UI tests verifying themed GTK 4 tooltips and live theme switching (`#389`).

Hovers real buttons in standalone NeoDesk GTK 4 apps under a live Wayland compositor, confirms the
top-level `GtkTooltipWindow` adopts the active theme's warm/cool glass palette rather than GTK's
default black box, switches `config.toml` while the app keeps running, and confirms the tooltip
recolours live without restarting.
"""

from __future__ import annotations

import os
import re
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import harness, shell_driver
from tests.ui.shell_driver import Screen, wait_for

CALC_BIN = cargo_target.debug() / "neodesk-calculator"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")
PIXEL_DELTA = 14
MIN_TOOLTIP_PIXELS = 400
TOOLTIP_TRIES = 4


@pytest.fixture(scope="session")
def calculator_built() -> None:
    """Build ``neodesk-calculator`` and ``test_input`` once for the session."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-calculator",
            "-p",
            "neodesk-shell",
            "--bin",
            "neodesk-calculator",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("calculator_built")]
__all__ = ["calculator_built"]


def _changed_pixels_below(
    before: Screen,
    after: Screen,
    btn_box: tuple[int, int, int, int],
) -> list[tuple[int, int, int]]:
    """Return RGB tuples of pixels outside the hovered button that changed when the tooltip appeared."""
    bx, by, bw, bh = btn_box
    pad_left = max(0, bx - 220)
    pad_right = min(after.width, bx + bw + 220)
    pad_top = max(0, by + bh + 2)
    pad_bottom = min(after.height, by + bh + 120)
    changed: list[tuple[int, int, int]] = []
    for y in range(pad_top, pad_bottom):
        for x in range(pad_left, pad_right):
            r0, g0, b0 = before.at(x, y)
            r1, g1, b1 = after.at(x, y)
            if abs(r1 - r0) + abs(g1 - g0) + abs(b1 - b0) >= PIXEL_DELTA:
                changed.append((r1, g1, b1))
    return changed


def _mean_rgb(pixels: list[tuple[int, int, int]]) -> tuple[float, float, float]:
    n = len(pixels)
    return (
        sum(p[0] for p in pixels) / n,
        sum(p[1] for p in pixels) / n,
        sum(p[2] for p in pixels) / n,
    )


def _find_button(shell: shell_driver.Shell, name: str) -> tuple[int, int, int, int] | None:
    nodes = shell.tree()
    win_ox, win_oy = 0, 0
    for node in nodes:
        if node.get("showing") and node.get("role") == "frame":
            raw = node.get("extents")
            if isinstance(raw, list) and len(raw) == 4:
                fw, fh = int(raw[2]), int(raw[3])
                if fw > 0 and fh > 0:
                    shot = shell.screen()
                    border = max(0, (shot.width - fw) // 2)
                    win_ox = border
                    win_oy = max(0, shot.height - fh - border)
                    break
    for node in nodes:
        if node.get("showing") and str(node.get("name")) == name:
            raw = node.get("extents")
            if isinstance(raw, list) and len(raw) == 4:
                x, y, w, h = (int(raw[0]), int(raw[1]), int(raw[2]), int(raw[3]))
                if w > 0 and h > 0:
                    return (x + win_ox, y + win_oy, w, h)
    return None


def _hover_tooltip_pixels(
    shell: shell_driver.Shell,
    btn_box: tuple[int, int, int, int],
    shot_path: Path | None = None,
) -> list[tuple[int, int, int]]:
    """Park pointer away, capture baseline, hover button, wait for GtkTooltipWindow, and return its RGBs."""
    bx, by, bw, bh = btn_box
    shell.pointer(5, 5)
    before = shell.screen()
    # Small settle pass so any previous tooltip is fully dismissed before capturing baseline.
    assert wait_for(lambda: len(_changed_pixels_below(before, shell.screen(), btn_box)) < 40, timeout=5.0)
    before = shell.screen()

    cx = bx + bw / 2.0
    cy = by + bh / 2.0
    shell.pointer(cx, cy)

    found: list[tuple[int, int, int]] = []

    def tooltip_shown() -> bool:
        nonlocal found
        after = shell.screen()
        pixels = _changed_pixels_below(before, after, btn_box)
        if len(pixels) >= MIN_TOOLTIP_PIXELS:
            found = pixels
            if shot_path is not None:
                shell.save_screen(shot_path)
            return True
        return False

    # GTK forgets a pointer that came to rest when a part of the window goes away in the half second before the
    # tooltip shows, as it does while an app starts or changes its theme. A hand moves on a little; so does this one.
    for nudge in range(1, TOOLTIP_TRIES + 1):
        if wait_for(tooltip_shown, timeout=2.0):
            return found
        shell.pointer(cx + nudge, cy)
    pytest.fail(f"tooltip never appeared below button {btn_box}")


def test_calculator_tooltip_matches_theme_and_recolours_live(tmp_path: Path) -> None:
    """Calculator's tooltip uses Sand's warm glass palette, then switches live to Powder Blue without restart."""
    shot_dir = os.environ.get("NEODESK_TOOLTIP_SHOT_DIR")
    sand_shot = Path(shot_dir) / "calculator-tooltip-sand.png" if shot_dir else None
    blue_shot = Path(shot_dir) / "calculator-tooltip-powder-blue.png" if shot_dir else None

    with shell_driver.running(
        tmp_path,
        config='[appearance]\ntheme = "sand"\n',
        command=[str(CALC_BIN)],
        ready_line="\0never\0",
        wait=False,
        sway_config=f"{harness.SWAY_CONFIG}default_border none\n",
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: _find_button(shell, "Toggle calculation history") is not None), (
            f"calculator never opened: {shell.output()[-1500:]}"
        )
        btn = _find_button(shell, "Toggle calculation history")
        assert btn is not None

        sand_pixels = _hover_tooltip_pixels(shell, btn, sand_shot)
        sr, sg, sb = _mean_rgb(sand_pixels)
        assert sr - sb >= 10.0, (
            f"Sand tooltip should have warm sand tint (R - B >= 10), got mean RGB=({sr:.1f}, {sg:.1f}, {sb:.1f})"
        )

        # Dismiss tooltip, switch theme live in config.toml while Calculator keeps running, wait for repaint.
        shell.pointer(5, 5)
        pre_switch = shell.screen()
        shell.configure('[appearance]\ntheme = "powder-blue"\n')
        assert wait_for(
            lambda: (
                shell.screen().at(btn[0] + btn[2] // 2, btn[1] + btn[3] + 40)
                != pre_switch.at(btn[0] + btn[2] // 2, btn[1] + btn[3] + 40)
            ),
            timeout=10.0,
        ), "Calculator window did not repaint after live theme switch to powder-blue"

        blue_pixels = _hover_tooltip_pixels(shell, btn, blue_shot)
        br, bg, bb = _mean_rgb(blue_pixels)
        assert bb - br >= 12.0, (
            f"Powder Blue tooltip should have cool blue tint (B - R >= 12), got mean RGB=({br:.1f}, {bg:.1f}, {bb:.1f})"
        )

        bad = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not bad, "GTK/GLib warnings from neodesk-calculator:\n" + "\n".join(bad)
