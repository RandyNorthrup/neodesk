# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A11Y-03: File Explorer's text follows the desktop's text size, as Files' text follows Windows' "Text size".

WinUI grows only the font size of text, by ``TextFormatting::GetScaledFontSize`` (microsoft-ui-xaml 1b5b1a0,
``src/dxaml/xcp/core/text/common/TextFormatting.cpp`` lines 181-203): s + max(18 - e ln s, 0) (f - 1). Paddings,
margins, widths and heights keep their values, icons keep their size (``icon.cpp`` draws a glyph with the text scale
off), and what is sized to its text grows with it. Here the desktop's text size reaches GTK through the settings
portal's ``org.gnome.desktop.interface text-scaling-factor`` (GTK 4.24's Wayland back end reads it nowhere else), a
stand-in on the test session's private bus; File Explorer takes GTK's ``gtk-xft-dpi`` as WinUI's factor. Text must
never be clipped at 100-200 %.
"""

from __future__ import annotations

import contextlib
import os
import subprocess
import sys
import time
from functools import partial
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import wait_title
from tests.ui.test_explorer_look import Box, Screen

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

FAKE_PORTAL = Path(__file__).with_name("fake_portal.py")
CONFIG = Path(".config") / "neodesk" / "config.toml"
SHOTS = os.environ.get("NEODESK_SHOTS", "")
SCHEMES = {"dark": 1, "light": 2}  # org.freedesktop.appearance color-scheme
# GetScaledFontSize at Windows' 150 and 200 %, worked out by hand for the sizes Files' text has:
# s + (18 - e ln s)(f - 1), e.g. 14 + (18 - 2.718282 * 2.639057) = 24.8263
SCALED = {
    10: {1.5: 15.8705, 2.0: 21.7409},
    11: {1.5: 16.7409, 2.0: 22.4818},
    12: {1.5: 17.6227, 2.0: 23.2453},
    13: {1.5: 18.5139, 2.0: 24.0277},
    14: {1.5: 19.4131, 2.0: 24.8263},
    16: {1.5: 21.2317, 2.0: 26.4633},
    20: {1.5: 24.9284, 2.0: 29.8568},
    28: {1.5: 32.4711, 2.0: 36.9421},
}
FONT_SLACK = 0.01  # Pango keeps a size in 1/1024 px (gtkcssstyle.c: round (size * PANGO_SCALE))
BOX_SLACK = 0.5
FACTORS = (1.5, 2.0)
BODY = 14  # ControlContentThemeFontSize, the window's own text
MANY_TEXTS = 10  # a folder's window shows its names, columns, crumbs and status
SETTLE_S = 0.2  # a restyle reaches every widget in the frame it is made in; let that frame be drawn
OPENED_S = 0.4  # a menu opens in 250 ms

Key = tuple[str, tuple[str, ...], int]


@contextlib.contextmanager
def scaled(tmp_path: Path, palette: str, factor: float = 1.0) -> Iterator[tuple[Explorer, subprocess.Popen[str]]]:
    """File Explorer in ``palette`` with the desktop's text size ``factor``, and the portal that tells GTK of it."""
    portal: list[subprocess.Popen[str]] = []

    def start(env: dict[str, str]) -> list[subprocess.Popen[bytes]]:
        started = subprocess.Popen(  # noqa: S603 - our interpreter and the repository's own stand-in
            [sys.executable, str(FAKE_PORTAL), str(SCHEMES[palette]), str(factor)],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        assert started.stdout is not None
        assert started.stdout.readline().strip() == "ready"
        portal.append(started)
        return [started]  # type: ignore[list-item]  # stopped with the session's other stand-ins

    def chosen(home: Path) -> None:
        (home / CONFIG).parent.mkdir(parents=True, exist_ok=True)
        (home / CONFIG).write_text(f'[explorer]\ntheme = "{palette}"\n', encoding="utf-8")

    # GTK asks the portal for the desktop's settings where it finds one; on this private bus it is told to
    with running(tmp_path, prepare=chosen, services=start, extra_env={"GDK_DEBUG": "portals"}) as explorer:
        yield explorer, portal[0]


def tell(portal: subprocess.Popen[str], factor: float) -> None:
    """The desktop's text size changes to ``factor`` (Settings' Text size, NeoDesk's ``text-scaling-factor``)."""
    assert portal.stdin is not None
    assert portal.stdout is not None
    portal.stdin.write(f"text-scaling-factor {factor}\n")
    portal.stdin.flush()
    assert portal.stdout.readline().strip() == "ok"


def labels(screen: Screen, window: str) -> dict[Key, Box]:
    """The shown labels with text in the window titled ``window``, by their text, classes and depth."""
    return {
        (str(b.data["text"]), tuple(b.data["classes"]), int(b.data["depth"])): b
        for b in screen.boxes
        if b.data["text"] and b.data["window"].startswith(window) and not b.data["popup"]
    }


def icons(screen: Screen, window: str) -> dict[tuple[str, int, int], tuple[float, float]]:
    """The shown icons' sizes in ``window``, by their icon, depth and place in the tree."""
    found = {}
    for index, b in enumerate(screen.boxes):
        names = b.data["icon_names"] or ([b.data["icon_name"]] if b.data["icon_name"] else [])
        if b.data["node"] == "image" and names and b.data["window"].startswith(window) and not b.data["popup"]:
            found[(names[0], int(b.data["depth"]), index)] = (b.w, b.h)
    return found


def body_px(explorer: Explorer) -> float | None:
    """The status bar's text size (its text is ControlContentThemeFontSize's, the window's own)."""
    screen = Screen(explorer)
    bars = screen.many("explorer-statusbar")
    texts = [b for b in screen.below(bars[0]) if b.data["text"]] if bars else []
    return float(texts[0].data["font_px"]) if texts else None


def body_is(explorer: Explorer, wanted: float) -> bool:
    """Whether the status bar's text is ``wanted`` px."""
    return abs((body_px(explorer) or 0) - wanted) < FONT_SLACK


def clipped(screen: Screen) -> list[str]:
    """Every shown label whose content box is smaller than its text, laid out at that width (the text is cut)."""
    found = []
    for b in screen.boxes:
        least, content = b.data.get("least"), b.data.get("content")
        if not b.data["text"] or least is None or content is None or b.w <= 0 or b.h <= 0:
            continue
        if content[0] + BOX_SLACK < least[0] or content[1] + BOX_SLACK < least[1]:
            found.append(f"{b.data['text']!r} {b.data['classes']}: {content}, its text {least}")
    return found


def shoot(explorer: Explorer, name: str) -> None:
    """Keep the screen as ``name`` when screens are kept (``NEODESK_SHOTS``)."""
    if SHOTS:
        explorer.shell.save_screen(Path(SHOTS) / f"{name}.png")


def written(px: float) -> int:
    """The size a text of ``px`` at 100 % was written as."""
    size = round(px)
    assert abs(px - size) < FONT_SLACK, f"{px} is not a size Files writes"
    assert size in SCALED, f"no scaled size worked out for {size}"
    return size


def unscaled(texts: dict[Key, Box], now: dict[Key, Box], factor: float) -> list[str]:
    """The texts of ``texts`` (at 100 %) that ``now`` (at ``factor``) does not show at WinUI's scaled size."""
    wrong = []
    for key, box in texts.items():
        if key not in now:
            continue
        wanted = SCALED[written(box.data["font_px"])][factor]
        if abs(now[key].data["font_px"] - wanted) > FONT_SLACK:
            wrong.append(f"{key[0]!r} {key[1]}: {now[key].data['font_px']:.4f}, WinUI's {wanted}")
    return wrong


@pytest.mark.parametrize("palette", ["dark", "light"])
def test_text_takes_winuis_scaled_size_and_nothing_else_grows(tmp_path: Path, palette: str) -> None:
    """The desktop's text size changed while File Explorer runs.

    Every text takes WinUI's scaled size of its own, no icon grows, no text is cut, and back at 100 % everything is
    as it was.
    """
    with scaled(tmp_path, palette) as (explorer, portal):
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: body_px(explorer) == BODY), body_px(explorer)
        before = Screen(explorer)
        texts, pictures = labels(before, "Documents"), icons(before, "Documents")
        assert len(texts) > MANY_TEXTS, sorted(texts)
        assert not clipped(before), clipped(before)
        shoot(explorer, f"text-scale-100-details-{palette}")
        for factor in FACTORS:
            tell(portal, factor)
            assert explorer.wait(partial(body_is, explorer, SCALED[BODY][factor])), body_px(explorer)
            time.sleep(SETTLE_S)
            screen = Screen(explorer)
            now = labels(screen, "Documents")
            assert not unscaled(texts, now, factor), unscaled(texts, now, factor)
            assert sum(key in now for key in texts) > len(texts) // 2, "the same texts are shown"
            sized = icons(screen, "Documents")
            grown = {key: (size, sized[key]) for key, size in pictures.items() if key in sized and sized[key] != size}
            assert not grown, f"icons never grow with text: {grown}"
            assert not clipped(screen), (factor, clipped(screen))
            shoot(explorer, f"text-scale-{round(factor * 100)}-details-{palette}")
        tell(portal, 1.0)
        assert explorer.wait(lambda: body_px(explorer) == BODY), body_px(explorer)
        again = labels(Screen(explorer), "Documents")
        changed = [k for k, b in texts.items() if k in again and abs(again[k].data["font_px"] - b.data["font_px"]) > 0]
        assert not changed, changed


def open_menu(explorer: Explorer) -> None:
    """The toolbar's New menu (a MenuFlyout)."""
    assert explorer.act("New")
    assert explorer.wait(lambda: any(b.data["popup"] for b in Screen(explorer).boxes if b.data["text"]))


@pytest.mark.parametrize("factor", [1.0, 1.5, 2.0])
def test_no_text_is_cut_at_any_text_size(tmp_path: Path, factor: float) -> None:
    """Home, a folder, a menu and Settings, started at the text size: no text is cut."""
    percent = round(factor * 100)
    with scaled(tmp_path, "dark", factor) as (explorer, _):
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: bool(labels(Screen(explorer), "Home")))
        time.sleep(SETTLE_S)
        assert not clipped(Screen(explorer)), clipped(Screen(explorer))
        shoot(explorer, f"text-scale-{percent}-home")
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        time.sleep(SETTLE_S)
        assert not clipped(Screen(explorer)), clipped(Screen(explorer))
        open_menu(explorer)
        time.sleep(OPENED_S)
        assert not clipped(Screen(explorer)), clipped(Screen(explorer))
        shoot(explorer, f"text-scale-{percent}-menu")
        explorer.key("Escape")
        explorer.key(",", "ctrl")
        wait_title(explorer, "Settings")
        time.sleep(SETTLE_S)
        assert not clipped(Screen(explorer)), clipped(Screen(explorer))
        shoot(explorer, f"text-scale-{percent}-settings")
