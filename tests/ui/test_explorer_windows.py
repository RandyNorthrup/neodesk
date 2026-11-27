"""File Explorer's windows as Files has them: a session that survives a crash (round 5A).

WIN-08 (`LastSessionTabList`, `LastCrashedTabList`).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py).
"""

import shutil
from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import wait_title
from tests.ui.test_explorer_views import config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

NEW_TAB = '[explorer]\nstartup = "new-tab"\n'


def test_the_tabs_come_back_after_a_crash(tmp_path: Path) -> None:
    """WIN-08: killed, File Explorer's next start shows the tabs it had, whatever the startup setting; once."""
    with running(tmp_path, prepare=config(NEW_TAB)) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.shell.process.kill()  # File Explorer, started by this test
        explorer.shell.process.wait()
        state = explorer.home / ".local" / "state"
    again = tmp_path / "again"
    if state.exists():  # the session's state folder, when it is the home's
        shutil.copytree(state, again / "home" / ".local" / "state")

    def tabs(explorer_again: Explorer) -> list[str]:
        nodes = explorer_again.shell.tree()
        return sorted(str(n["name"]) for n in nodes if n["showing"] and n["role"] == "page tab")

    with running(again, prepare=config(NEW_TAB), open_window=False) as explorer:
        wait_title(explorer, "Music")  # a window of its own, without being asked for one
        assert explorer.wait(lambda: any("Documents" in t for t in tabs(explorer))), tabs(explorer)
        explorer.shell.process.kill()  # the same tabs crash it again …
        explorer.shell.process.wait()
    third = tmp_path / "third"
    if state.exists():
        shutil.copytree(again / "home" / ".local" / "state", third / "home" / ".local" / "state")
    with running(third, prepare=config(NEW_TAB), open_window=False) as explorer:
        assert not explorer.wait(explorer.titles, timeout=3.0), "… and are not restored again"
