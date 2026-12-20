# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The GTK accessibility crash the desktop process guards against, in the GTK installed (tests/ui/gtk_atspi_crash.py).

A known GTK bug with an upstream fix: commit 21d3eb76 "a11y: Return error for getChildAtIndex on the root", first
released in GTK 4.24.2. A GTK before it crashes; one with it answers and lives on. NeoDesk supports every GTK its
package allows, so the dock's guard (its click catcher created before it) stays until the package requires a GTK with
the fix; the test says so then.

The test once assumed the GTK installed was 4.24.1, the owner's: on a newer one (CI's container, which installs
Arch's current packages) the app did not crash and the test failed waiting for it.
"""

import re
import subprocess
import sys
import time
from pathlib import Path

import gi
import pytest

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402

from tests.ui.harness import headless_sway  # noqa: E402
from tests.ui.shell_driver import _start_a11y  # noqa: E402

pytestmark = pytest.mark.ui

SCRIPT = Path(__file__).with_name("gtk_atspi_crash.py")
PKGBUILD = Path(__file__).parents[2] / "packaging" / "arch" / "PKGBUILD"
SIGSEGV = -11
WAIT_S = 10
LIVES_ON_S = 1.0  # after the answer, the app is still running this long later
FIXED_IN = (4, 24, 2)
REQUIRED_GTK = re.compile(r"'gtk4>=([0-9.]+)'")


def installed() -> tuple[int, int, int]:
    """The GTK this process (and the app it starts) links."""
    return (Gtk.get_major_version(), Gtk.get_minor_version(), Gtk.get_micro_version())


def required() -> tuple[int, ...]:
    """The oldest GTK NeoDesk's package allows (``gtk4>=…`` in its PKGBUILD)."""
    match = REQUIRED_GTK.search(PKGBUILD.read_text(encoding="utf-8"))
    assert match is not None, f"no gtk4>= dependency in {PKGBUILD}"
    return tuple(int(part) for part in match[1].split("."))


def test_the_guard_stays_while_a_gtk_without_the_fix_is_supported() -> None:
    assert required() < FIXED_IN, (
        "the package requires a GTK with the fix (21d3eb76): remove the dock's guard and this test"
    )


def test_gtk_crashes_when_asked_for_a_window_past_the_shown_ones_until_the_fix(tmp_path: Path) -> None:
    with headless_sway(tmp_path) as session:
        env = session.env | {"NO_AT_BRIDGE": "0", "GTK_A11Y": "atspi"}
        helpers = _start_a11y(env)
        app = subprocess.Popen(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(SCRIPT), "app"], env=env, stdout=subprocess.PIPE, text=True
        )
        try:
            assert app.stdout is not None
            assert app.stdout.readline().strip() == "ready"
            asked = subprocess.run(  # noqa: S603 - our interpreter and our own script
                [sys.executable, str(SCRIPT), "client"],
                env=env,
                capture_output=True,
                text=True,
                timeout=WAIT_S,
                check=False,
            )
            if installed() < FIXED_IN:
                assert app.wait(timeout=WAIT_S) == SIGSEGV, f"GTK {installed()} has the bug, and did not crash"
            else:
                assert asked.stdout.startswith("failed"), f"GTK {installed()} has the fix: an error, not {asked.stdout}"
                time.sleep(LIVES_ON_S)
                assert app.poll() is None, f"GTK {installed()} has the fix, and the app ended ({app.returncode})"
        finally:
            if app.poll() is None:
                app.kill()
                app.wait(timeout=WAIT_S)
            for helper in helpers:
                helper.terminate()
                helper.wait(timeout=WAIT_S)
