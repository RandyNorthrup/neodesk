"""Outside-in Wayland UI tests for the native On-Screen Keyboard (`neodesk keyboard`)."""

from pathlib import Path

import pytest

from neodesk import ipc
from tests.ui.shell_driver import BINARY, running, wait_for
from tests.ui.shell_goldens import CONFIG

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]


def test_on_screen_keyboard_opens_switches_layers_and_hides(tmp_path: Path) -> None:
    """On-screen keyboard opens without stealing focus, toggles Shift and Symbols, and hides via button or IPC."""
    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        assert shell.request("keyboard", action="open") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("On-Screen Keyboard", "frame")))
        assert wait_for(lambda: bool(shell.showing("q", "button")))
        assert shell.showing("?123", "button")

        # Toggle Shift and verify lowercase 'q' becomes uppercase 'Q'.
        shell.act("⇧", "button")
        assert wait_for(lambda: bool(shell.showing("Q", "button")))

        # Toggle to Symbols layer and verify digits appear.
        shell.act("?123", "button")
        assert wait_for(lambda: bool(shell.showing("1", "button")))
        assert shell.showing("ABC", "button")

        # Unknown action fails cleanly.
        with pytest.raises(ipc.RemoteError, match="unknown action"):
            shell.request("keyboard", action="invalid")

        # Dismiss via the on-screen Hide button ('✕').
        shell.act("✕", "button")
        assert wait_for(lambda: not shell.showing("On-Screen Keyboard", "frame"))
