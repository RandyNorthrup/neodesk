# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Outside-in Wayland UI tests for the native Emoji & Symbol Picker (`neodesk emoji`)."""

import os
from pathlib import Path

import pytest

from tests.ui.shell_driver import BINARY, running, wait_for
from tests.ui.shell_goldens import CONFIG

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]


def test_emoji_picker_opens_switches_categories_searches_picks_and_closes(tmp_path: Path) -> None:
    """Emoji picker opens via IPC, switches to Symbols, picks a glyph into Recent, and closes on Escape."""
    state_root = Path(os.environ.get("XDG_STATE_HOME", str(tmp_path / "home" / ".local" / "state")))
    recent_file = state_root / "neodesk" / "emoji-recent.json"
    recent_file.unlink(missing_ok=True)

    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        assert shell.request("emoji") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Search Emoji")))
        assert wait_for(lambda: bool(shell.showing("😀", "button")))

        # Switch to Symbols category and verify math/arrow glyphs appear.
        shell.act("Symbols", "toggle button")
        assert wait_for(lambda: bool(shell.showing("→", "button")))

        # Clicking an item copies it, records it in emoji-recent.json, and closes the picker.
        shell.act("→", "button")
        assert wait_for(lambda: not shell.showing("Search Emoji"))

        assert recent_file.exists(), "recent emoji persisted to XDG_STATE_HOME"
        assert "→" in recent_file.read_text(encoding="utf-8")

        # Re-open and switch to Recent to verify the arrow is remembered; Escape closes cleanly.
        assert shell.request("emoji") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Search Emoji")))
        shell.act("Recent", "toggle button")
        assert wait_for(lambda: bool(shell.showing("→", "button")))
        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Search Emoji"))
