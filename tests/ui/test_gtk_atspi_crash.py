"""The GTK accessibility crash the desktop process guards against is still there (tests/ui/gtk_atspi_crash.py).

A known GTK bug with an upstream fix: commit 21d3eb76 "a11y: Return error for getChildAtIndex on the root", fixed in
GTK after 4.24.1. When this test fails, the installed GTK has the fix and the dock's guard (its click catcher created
before it) can go.
"""

import subprocess
import sys
from pathlib import Path

import pytest

from tests.ui.harness import headless_sway
from tests.ui.shell_driver import _start_a11y

pytestmark = pytest.mark.ui

SCRIPT = Path(__file__).with_name("gtk_atspi_crash.py")
SIGSEGV = -11
WAIT_S = 10


def test_gtk_crashes_when_asked_for_a_window_past_the_shown_ones(tmp_path: Path) -> None:
    with headless_sway(tmp_path) as session:
        env = session.env | {"NO_AT_BRIDGE": "0", "GTK_A11Y": "atspi"}
        helpers = _start_a11y(env)
        app = subprocess.Popen(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(SCRIPT), "app"], env=env, stdout=subprocess.PIPE, text=True
        )
        try:
            assert app.stdout is not None
            assert app.stdout.readline().strip() == "ready"
            subprocess.run(  # noqa: S603 - our interpreter and our own script
                [sys.executable, str(SCRIPT), "client"], env=env, capture_output=True, timeout=WAIT_S, check=False
            )
            status = app.wait(timeout=WAIT_S)
            assert status == SIGSEGV, (
                f"GTK no longer crashes (exit status {status}): fixed in GTK after 4.24.1 (commit 21d3eb76); "
                "remove the dock's guard now that the installed GTK has it"
            )
        finally:
            if app.poll() is None:
                app.kill()
            for helper in helpers:
                helper.terminate()
                helper.wait(timeout=WAIT_S)
