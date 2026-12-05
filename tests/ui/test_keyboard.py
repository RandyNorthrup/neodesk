"""Outside-in Wayland UI tests for the native On-Screen Keyboard (`neodesk keyboard`, `Super+Ctrl+K`)."""

from pathlib import Path

import pytest

from neodesk import ipc
from tests.ui.shell_driver import BINARY, running, wait_for
from tests.ui.shell_goldens import CONFIG

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]


def test_on_screen_keyboard_opens_switches_layers_flips_emoji_and_hides(tmp_path: Path) -> None:
    """On-screen keyboard opens without stealing focus, switches layers, flips to Emoji & back, and hides cleanly."""
    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        assert shell.request("keyboard", action="open") == {"open": True, "emoji": False}
        assert wait_for(lambda: bool(shell.showing("NeoDesk On-Screen Keyboard", "frame")))
        assert wait_for(lambda: bool(shell.showing("q", "button")))
        assert shell.showing("Emoji", "button")
        assert shell.showing("Dock", "button")
        assert shell.showing("Pin", "toggle button")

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
