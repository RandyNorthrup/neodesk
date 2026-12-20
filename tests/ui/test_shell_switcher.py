# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native window switcher, driven from outside: windows, thumbnails, keys, views, choosing, closing, previews.

The desktop process (neodesk-shell) runs in the headless compositor with a stand-in for Hyprland's request socket
(the windows it lists, the output, and the focus it is asked for) and a fake grim on its PATH (a red picture per
window id, a failure for one); keys come from the session's virtual keyboard, clicks from its virtual pointer, and
what the switcher shows is read from its accessibility tree and the screen. These are the Python reference's checks
(tests/ui/test_switcher.py), outside the process.
"""

import json
import time
from pathlib import Path

import pytest

from tests.ui.fake_hyprland import SIGNATURE, FakeHyprland
from tests.ui.shell_driver import Shell, extents, name_of, running, wait_for
from tests.ui.test_shell_dock import QUIET, config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

# Not shown in menus, and matched on its StartupWMClass: the switcher still names the window after it.
NOTES = "[Desktop Entry]\nType=Application\nName=Notes\nExec=/usr/bin/true\nNoDisplay=true\nStartupWMClass=NotesApp\n"
WINDOWS = [  # (address, stable id, class, initial class, title, workspace), most recently focused first
    ("0x10", "id-browser", "test-browser", "test-browser", "Example page", "1"),
    ("0x20", "id-calc", "", "test-calculator", "Calculator", "2"),
    ("0x30", "", "NotesApp", "NotesApp", "draft.txt", "4"),  # no id: it keeps its icon
    ("0x40", "id-other", "unknown-tool", "unknown-tool", "Tool", "3"),
    ("0x50", "id-hidden", "test-browser", "test-browser", "Hidden page", "special:minimized"),  # waits in the dock
    ("0x60", "id-gba", "io.mgba.mGBA", "io.mgba.mGBA", "Secret game", "special:gba"),  # the owner's Super+G overlay
]
CARDS = ["Test Browser, Example page", "Calculator, Calculator", "Notes, draft.txt", "unknown-tool, Tool"]
MONITOR = {
    "name": "HEADLESS-1", "description": "", "width": 1280, "height": 800, "refreshRate": 60.0, "x": 0, "y": 0,
    "scale": 1.0, "transform": 0, "focused": True, "disabled": False, "availableModes": [],
}  # fmt: skip
RED = (200, 30, 40)
GRIM = """#!/usr/bin/env python3
import sys
with open({record!r}, "a") as record:
    record.write(sys.argv[2] + "\\n")
if sys.argv[2] == "id-other":
    sys.exit(1)  # grim fails for one window
sys.stdout.buffer.write(b"P6\\n64 40\\n255\\n" + bytes({red}) * (64 * 40))
"""
PREVIEW_S = 3.0  # long enough to see it open from outside (a tree read takes a moment)


def clients() -> bytes:
    return json.dumps(
        [
            {
                "address": address, "stableId": stable_id, "class": cls, "initialClass": initial, "title": title,
                "workspace": {"id": index + 1, "name": workspace}, "mapped": True, "focusHistoryID": index,
            }
            for index, (address, stable_id, cls, initial, title, workspace) in enumerate(WINDOWS)
        ]
    ).encode()  # fmt: skip


class Compositor:
    """What the stand-in Hyprland answers; ``failing`` makes it answer the window list with nonsense."""

    def __init__(self) -> None:
        self.failing = False

    def answer(self, request: str) -> bytes:
        if request == "j/clients":
            return b"Hyprland is not answering" if self.failing else clients()
        if request == "j/monitors all":
            return json.dumps([MONITOR]).encode()
        return b"[]" if request.startswith("j/") else b"ok"


def focus(address: str) -> str:
    return f'dispatch hl.dsp.focus({{ window = "address:{address}" }})'


def cards(shell: Shell) -> list[str]:
    """The windows the switcher shows, in order (their accessible names)."""
    return [name_of(n) for n in shell.tree() if n["showing"] and name_of(n) in CARDS]


def toggled(shell: Shell, label: str) -> bool:
    """Whether the view toggle ``label`` (Grid, List, Gallery; named by its tooltip) is the one pressed."""
    shortcut = {"Grid": 1, "List": 2, "Gallery": 3}[label]
    return any(n["checked"] for n in shell.showing(f"{label} view (Ctrl+{shortcut})", "toggle button"))


def red_pixels(shell: Shell) -> int:
    screen = shell.screen()
    pixels = screen.pixels
    return sum(1 for i in range(0, len(pixels), 3) if tuple(pixels[i : i + 3]) == RED)


def open_switcher(shell: Shell, **args: object) -> None:
    assert shell.request("switcher", **args) == {"open": True}  # type: ignore[arg-type]
    assert wait_for(lambda: len(cards(shell)) > 0), "it opens"


def closed(shell: Shell) -> bool:
    return wait_for(lambda: not cards(shell))


def chosen(hyprland: FakeHyprland, address: str, count: int) -> bool:
    return (
        wait_for(lambda: hyprland.commands()[count - 1 : count] == [focus(address)])
        and len(hyprland.commands()) == count
    )


def test_the_switcher_lists_switches_and_closes(tmp_path: Path) -> None:
    capture_dir = tmp_path / "captures"
    capture_dir.mkdir()
    (capture_dir / "default.ppm").write_bytes(b"P6\n64 40\n255\n" + bytes(RED) * (64 * 40))
    (capture_dir / "id-other.fail").write_text("", encoding="utf-8")
    record = capture_dir / "requests.log"
    grim = GRIM.format(record=str(record), red=RED)
    compositor = Compositor()
    with running(
        tmp_path,
        config(QUIET),
        extra_env={
            "HYPRLAND_INSTANCE_SIGNATURE": SIGNATURE,
            "NEODESK_TEST_CAPTURE_DIR": str(capture_dir),
        },
        apps={"org.example.notes.desktop": NOTES},
        programs={"grim": grim},
    ) as shell:
        hyprland = FakeHyprland(shell.session.runtime_dir, compositor.answer)
        view_file = shell.home / ".local" / "state" / "neodesk" / "switcher-view"
        try:
            open_switcher(shell, view="")
            assert wait_for(lambda: cards(shell) == CARDS), "every window, most recent first, named after its app"
            shown = [name_of(n) for n in shell.tree() if n["showing"]]
            assert not any("Secret game" in name for name in shown), "a scratchpad's window is shown as open nowhere"
            assert not shell.showing("Test Browser, Hidden page"), "but a minimised one"
            assert toggled(shell, "Grid"), "grid the first time"
            badges = {name_of(n) for n in shell.tree() if n["showing"] and n["role"] == "label"}
            assert {"1", "2", "4", "3"} <= badges, "workspace badges"
            assert wait_for(lambda: red_pixels(shell) > 0), "thumbnails fill in"
            assert sorted(record.read_text().split()) == ["id-browser", "id-calc", "id-other"], "one capture per id"

            shell.key("Return")
            assert closed(shell), "enter closes it"
            assert chosen(hyprland, "0x20", 1), "and switches to the window you were on before"

            open_switcher(shell)
            shell.key("Right", "Return")
            assert chosen(hyprland, "0x30", 2), "right moves along"
            open_switcher(shell)
            shell.key("Tab", "Tab", "Tab", "Return")
            assert chosen(hyprland, "0x10", 3), "tab moves and wraps"
            open_switcher(shell)
            shell.key("Tab", modifier="shift")
            shell.key("Return")
            assert chosen(hyprland, "0x10", 4), "shift+tab moves back"

            open_switcher(shell)
            shell.key("2", modifier="ctrl")
            assert wait_for(lambda: toggled(shell, "List")), "ctrl+2 shows the list"
            assert wait_for(lambda: view_file.read_text() == "list" if view_file.exists() else False), "remembered"
            assert cards(shell) == CARDS
            shell.key("3", modifier="ctrl")
            assert wait_for(lambda: toggled(shell, "Gallery")), "ctrl+3 shows the gallery"

            def labels() -> set[str]:
                return {name_of(n) for n in shell.tree() if n["showing"] and n["role"] == "label"}

            assert wait_for(lambda: "Calculator" in labels()), "its preview shows the selection"
            shell.key("Right")
            assert wait_for(lambda: "Notes" in labels() and "Calculator" not in labels()), "and follows it"
            shell.type("calc")
            assert wait_for(lambda: cards(shell) == ["Calculator, Calculator"]), "typing filters"
            shell.key("Return")
            assert chosen(hyprland, "0x20", 5), "enter switches to the match"

            open_switcher(shell)
            assert wait_for(lambda: toggled(shell, "Gallery")), "opening again remembers the view"
            assert wait_for(lambda: cards(shell) == CARDS), "with the filter cleared"
            shell.key("Escape")
            assert closed(shell), "esc closes"
            open_switcher(shell)
            assert shell.request("switcher") == {"open": False}, "the key again closes"
            assert closed(shell)
            open_switcher(shell)
            shell.key("LaunchA")
            assert closed(shell), "the Mission Control key inside closes it"
            assert len(hyprland.commands()) == 5, "none of these switched"

            started = time.monotonic()
            assert shell.request("switcher", view="", preview=PREVIEW_S) == {"open": True}, "a preview opens"
            assert wait_for(lambda: bool(cards(shell)))
            assert closed(shell), "a preview closes by itself"
            assert time.monotonic() - started >= PREVIEW_S, "after its time"
            assert view_file.read_text() == "gallery", "a preview does not change the remembered view"

            open_switcher(shell, view="grid")
            card = next(n for n in shell.tree() if n["showing"] and name_of(n) == CARDS[3])
            x, y, width, height = extents(card)
            shell.click(x + width / 2, y + height / 2)
            assert chosen(hyprland, "0x40", 6), "a click on a window switches to it"
            open_switcher(shell)
            shell.click(20, 780)
            assert closed(shell), "a click beside the windows closes"
            assert len(hyprland.commands()) == 6, "without switching"

            compositor.failing = True
            assert shell.request("switcher") == {"open": True}

            def problem() -> bool:
                return any(name_of(n).startswith("Could not list the windows: ") for n in shell.tree() if n["showing"])

            assert wait_for(problem), "a compositor failure is shown, not an empty list"
        finally:
            hyprland.close()
