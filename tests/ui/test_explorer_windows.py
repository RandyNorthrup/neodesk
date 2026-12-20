# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's windows as Files has them: a session that survives a crash (round 5A).

WIN-08 (`LastSessionTabList`, `LastCrashedTabList`).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py).
"""

import subprocess
from pathlib import Path

import pytest

from tests.ui.explorer_driver import BINARY, Explorer, explorer_built, running
from tests.ui.test_explorer import wait_title
from tests.ui.test_explorer_views import config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

NEW_TAB = '[explorer]\nstartup = "new-tab"\n'


def restarted(explorer: Explorer) -> subprocess.Popen[bytes]:
    """File Explorer started again in the same desktop session, resident (no window asked for)."""
    return subprocess.Popen(  # noqa: S603 - the repository's own binary, in the test's session
        [str(BINARY)], env=explorer.shell.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )


def windows_of(explorer: Explorer, process: subprocess.Popen[bytes]) -> list[str]:
    return sorted(str(n["name"]) for n in explorer.tree_of(process.pid) if n["role"] in {"frame", "page tab"})


def test_the_tabs_come_back_after_a_crash(tmp_path: Path) -> None:
    """WIN-08: killed, File Explorer's next start in the same desktop session shows its tabs, once.

    Whatever the startup setting. A new desktop session restoring nothing is tested by `session::begin`'s unit tests.
    """
    with running(tmp_path, prepare=config(NEW_TAB)) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.shell.process.kill()  # File Explorer, started by this test
        explorer.shell.process.wait()
        again = restarted(explorer)
        try:
            assert explorer.wait(lambda: "Music - File Explorer" in windows_of(explorer, again)), "a window by itself"
            assert any("Documents" in name for name in windows_of(explorer, again)), windows_of(explorer, again)
        finally:
            again.kill()  # the same tabs crash it again …
            again.wait()
        third = restarted(explorer)
        try:
            assert not explorer.wait(lambda: windows_of(explorer, third), timeout=3.0), "… and are not restored"
        finally:
            third.terminate()
            third.wait()


def tabs_of(explorer: Explorer, process: subprocess.Popen[bytes]) -> list[str]:
    return sorted(str(n["name"]) for n in explorer.tree_of(process.pid) if n["role"] == "page tab")


def test_the_last_sessions_tabs_are_reopened_as_closed_tabs(tmp_path: Path) -> None:
    """WIN-08: not continuing where it left off, the first window keeps the last session's tabs as closed ones.

    `MainPageViewModel.OnNavigatedToAsync` pushes `LastSessionTabList` on the closed tabs (`PushRecentTab`), one
    entry: Ctrl+Shift+T opens every tab of it at once.
    """
    with running(tmp_path, prepare=config(NEW_TAB)) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.shell.close_window()  # its tabs are the session
        assert explorer.wait(lambda: not explorer.titles()), explorer.titles()
        explorer.shell.process.terminate()  # File Explorer, started by this test, ends cleanly
        explorer.shell.process.wait()
        again = restarted(explorer)
        try:
            assert explorer.wait(explorer.answers), "the resident process serves its socket"
            explorer.open()  # Super+E: a new tab, as the setting says
            assert explorer.wait(lambda: tabs_of(explorer, again) == ["Home"]), tabs_of(explorer, again)
            explorer.key("t", "ctrl-shift")
            assert explorer.wait(lambda: tabs_of(explorer, again) == ["Documents", "Home", "Music"]), tabs_of(
                explorer, again
            )
            explorer.key("t", "ctrl-shift")  # nothing more was closed
            assert not explorer.wait(lambda: len(tabs_of(explorer, again)) > 3, timeout=2.0), tabs_of(explorer, again)
        finally:
            again.terminate()
            again.wait()


def suggestions(explorer: Explorer) -> list[str]:
    """The address bar's suggestions shown."""
    return [str(b["text"]) for b in explorer.boxes() if "explorer-suggestion" in b["classes"]]


def test_the_address_bar_suggests_folders_and_its_history(tmp_path: Path) -> None:
    """NAV-05 (`PopulateOmnibarSuggestionsForPathMode`): folders that begin as typed, and the bar's history.

    Down and Enter go to a suggestion; with nothing typed, the paths gone to from the bar before are suggested.
    """
    with running(tmp_path) as explorer:
        home = explorer.home
        explorer.key("l", "ctrl")
        assert explorer.wait(explorer.address_bar_has_keys)
        explorer.key("a", "ctrl")
        explorer.type(f"{home}/Do")
        assert explorer.wait(lambda: suggestions(explorer)[:1] == [f"{home}/Documents"]), suggestions(explorer)
        assert "Documents/Projects" in suggestions(explorer), "then the first one's folders"
        explorer.key("Down")
        explorer.key("Return")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: not suggestions(explorer)), "gone with the address bar"
        explorer.key("l", "ctrl")
        assert explorer.wait(explorer.address_bar_has_keys)
        explorer.key("a", "ctrl")
        explorer.key("BackSpace")
        assert explorer.wait(lambda: suggestions(explorer) == [f"{home}/Documents"]), suggestions(explorer)
