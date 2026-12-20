# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Outside-in Wayland UI tests for the native Screen Colour Picker (`neodesk colour-picker`)."""

import os
from pathlib import Path

import pytest

from tests.neodesk import ipc
from tests.ui.shell_driver import BINARY, running, wait_for
from tests.ui.shell_goldens import CONFIG

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]


def test_colour_picker_captures_screen_picks_swatch_and_persists_history(tmp_path: Path) -> None:
    """Screen colour picker opens over the frozen screen, picks a hex colour, records history, and closes on Escape."""
    state_root = Path(os.environ.get("XDG_STATE_HOME", str(tmp_path / "home" / ".local" / "state")))
    history_file = state_root / "neodesk" / "colour-history.json"
    history_file.unlink(missing_ok=True)

    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        assert shell.request("colour-picker", action="open", format="hex") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Screen Colour Picker", "frame")))

        # Pick the center pixel via IPC and verify a valid #RRGGBB hex string was recorded & persisted.
        picked = shell.request("colour-picker", action="pick")
        assert isinstance(picked, dict)
        colour = picked["colour"]
        assert isinstance(colour, str)
        assert len(colour) == 7
        assert colour.startswith("#")
        assert picked["open"] is False
        assert wait_for(lambda: not shell.showing("Screen Colour Picker", "frame"))

        hist = shell.request("colour-picker", action="history")
        assert isinstance(hist, dict)
        assert hist["last"] == colour
        assert isinstance(hist["history"], list)
        assert colour in hist["history"]
        assert history_file.exists()

        # Unknown format or action is refused cleanly.
        with pytest.raises(ipc.RemoteError, match="unknown format"):
            shell.request("colour-picker", action="open", format="cmyk")

        # Re-open and cancel cleanly with Escape.
        assert shell.request("colour-picker", action="open", format="rgb") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Screen Colour Picker", "frame")))
        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Screen Colour Picker", "frame"))
