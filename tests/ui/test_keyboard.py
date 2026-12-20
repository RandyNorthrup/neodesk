# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Outside-in Wayland UI tests for the native On-Screen Keyboard (`neodesk keyboard`, `Super+Ctrl+K`)."""

import subprocess
import sys
from pathlib import Path

import pytest

from tests.neodesk import ipc
from tests.ui.shell_driver import BINARY, SWAYMSG, running, wait_for
from tests.ui.shell_goldens import CONFIG

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

ENTRY_HELPER = """
import pathlib, sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk

out = pathlib.Path(sys.argv[1])
app = Gtk.Application(application_id="org.neodesk.TestOskEntry")

def on_activate(a: Gtk.Application) -> None:
    win = Gtk.ApplicationWindow(application=a, title="TargetEntry")
    win.set_default_size(400, 120)
    entry = Gtk.Entry()
    entry.connect("changed", lambda e: out.write_text(e.get_text(), encoding="utf-8"))
    win.set_child(entry)
    win.present()
    entry.grab_focus()

app.connect("activate", on_activate)
app.run(None)
"""


def test_on_screen_keyboard_opens_switches_layers_flips_emoji_and_hides(tmp_path: Path) -> None:
    """On-screen keyboard opens without stealing focus, switches layers, flips to Emoji & back, and hides cleanly."""
    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        assert shell.request("keyboard", action="open") == {"open": True, "emoji": False}
        assert wait_for(lambda: bool(shell.showing("NeoDesk On-Screen Keyboard", "frame")))
        assert wait_for(lambda: bool(shell.showing("q", "button")))
        assert shell.showing("Emoji", "button")
        assert shell.showing("Dock", "button")
        assert shell.showing("Float", "toggle button")

        # Persisted default starting position can be queried, updated, and rejects invalid values.
        assert shell.request("keyboard", action="position") == {"open": True, "emoji": False, "position": "bottom"}
        assert shell.request("keyboard", action="position", position="top") == {
            "open": True,
            "emoji": False,
            "position": "top",
        }
        assert shell.request("keyboard", action="position", position="bottom") == {
            "open": True,
            "emoji": False,
            "position": "bottom",
        }
        with pytest.raises(ipc.RemoteError, match="unknown position"):
            shell.request("keyboard", action="position", position="diagonal")

        # Toggle Shift and verify lowercase 'q' becomes uppercase 'Q'.
        assert shell.act("⇧ Shift", "button")
        assert wait_for(lambda: bool(shell.showing("Q", "button")))

        # Toggle to Symbols + Numpad layer and verify numpad & quick-edit keys appear.
        assert shell.act("?123", "button")
        assert wait_for(lambda: bool(shell.showing("7", "button")))
        assert shell.showing("Undo", "button")

        # Toggle to Function & Quick Edit layer.
        assert shell.act("Fn", "button")
        assert wait_for(lambda: bool(shell.showing("F1", "button")))
        assert shell.showing("Copy", "button")

        # Flip the 3D card to reveal the Emoji & Symbols face, then flip back.
        assert shell.act("Emoji", "button")
        assert wait_for(lambda: bool(shell.showing("⌨ ABC", "button")))
        assert shell.showing("Emoji & Symbols", "label")
        assert shell.showing("Smileys", "toggle button")

        assert shell.act("⌨ ABC", "button")
        assert wait_for(lambda: bool(shell.showing("F1", "button")))
        assert shell.showing("On-Screen Keyboard", "label")

        # Unknown action fails cleanly.
        with pytest.raises(ipc.RemoteError, match="unknown action"):
            shell.request("keyboard", action="invalid")

        # Dismiss via the on-screen Hide Keyboard button.
        assert shell.act("Hide Keyboard", "button")
        assert wait_for(lambda: not shell.showing("NeoDesk On-Screen Keyboard", "frame"))


def test_on_screen_keyboard_types_letters_and_emoji_into_focused_window(tmp_path: Path) -> None:
    """Clicking QWERTY letters and flipped Emoji cells types directly into the focused Wayland app."""
    out_file = tmp_path / "typed.txt"
    out_file.write_text("", encoding="utf-8")

    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))
        sway_socks = list((Path(shell.env["XDG_RUNTIME_DIR"])).glob("sway-ipc.*.sock"))
        assert sway_socks, "private Sway IPC socket missing"
        swaysock = str(sway_socks[0])

        target = subprocess.Popen(  # noqa: S603
            [sys.executable, "-c", ENTRY_HELPER, str(out_file)],
            env=shell.env,
        )
        try:
            assert wait_for(
                lambda: (
                    subprocess.run(  # noqa: S603
                        [SWAYMSG, "-s", swaysock, '[title="TargetEntry"] focus'],
                        env=shell.env,
                        capture_output=True,
                        check=False,
                    ).returncode
                    == 0
                )
            )
            assert shell.request("keyboard", action="open") == {"open": True, "emoji": False}
            assert wait_for(lambda: bool(shell.showing("h", "button")))

            subprocess.run(  # noqa: S603
                [SWAYMSG, "-s", swaysock, '[title="TargetEntry"] focus'],
                env=shell.env,
                capture_output=True,
                check=False,
            )
            assert shell.act("h", "button")
            assert shell.act("i", "button")
            assert wait_for(lambda: out_file.read_text(encoding="utf-8") == "hi")

            assert shell.request("keyboard", action="flip") == {"open": True, "emoji": True}
            assert wait_for(lambda: bool(shell.showing("😀", "button")))
            subprocess.run(  # noqa: S603
                [SWAYMSG, "-s", swaysock, '[title="TargetEntry"] focus'],
                env=shell.env,
                capture_output=True,
                check=False,
            )
            assert shell.act("😀", "button")
            assert wait_for(lambda: out_file.read_text(encoding="utf-8") == "hi😀")
            assert shell.request("keyboard", action="close") == {"open": False, "emoji": False}
        finally:
            target.terminate()
            target.wait(timeout=5)
