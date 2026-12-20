# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Outside-in Wayland UI tests for the native Clipboard History overlay (`neodesk clipboard`)."""

from pathlib import Path

import pytest

from tests.neodesk import ipc
from tests.ui.shell_driver import BINARY, running, wait_for
from tests.ui.shell_goldens import CONFIG

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]


def test_clipboard_overlay_records_pins_filters_clears_and_closes(tmp_path: Path) -> None:
    """Clipboard overlay shows history, respects 0600 DB permissions, pins across clear, and closes on Escape."""
    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        first = shell.request("clipboard", action="copy", text="alpha-secret-free-clip")
        assert isinstance(first, dict)
        assert first["id"] is not None
        second = shell.request("clipboard", action="copy", text="beta-second-clip")
        assert isinstance(second, dict)
        assert second["id"] is not None

        db_path = tmp_path / "data" / "neodesk" / "clipboard.sqlite"
        assert db_path.exists(), "clipboard SQLite database created under XDG_DATA_HOME"
        assert (db_path.stat().st_mode & 0o777) == 0o600, "clipboard DB must be owner-only 0600"

        opened = shell.request("clipboard", action="toggle")
        assert opened == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Clipboard History", "label")))
        assert wait_for(lambda: bool(shell.showing("beta-second-clip", "label")))
        assert wait_for(lambda: bool(shell.showing("alpha-secret-free-clip", "label")))

        # Pin the top entry (beta-second-clip) via its accessible Pin button, then clear unpinned.
        shell.act("Pin entry", "button")
        assert wait_for(lambda: bool(shell.showing("Unpin entry", "button")))

        cleared = shell.request("clipboard", action="clear")
        assert isinstance(cleared, dict)
        assert cleared["cleared"] == 1
        assert wait_for(lambda: not shell.showing("alpha-secret-free-clip", "label"))
        assert shell.showing("beta-second-clip", "label")

        # Unknown action fails cleanly.
        with pytest.raises(ipc.RemoteError, match="unknown action"):
            shell.request("clipboard", action="bogus")

        # Escape closes the overlay cleanly.
        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Clipboard History", "label"))
