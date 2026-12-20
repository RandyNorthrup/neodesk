# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Measure the resting desktop process with its orb seen and in each state it cannot be seen.

``python -m tests.ui.orb_unseen_measure [--seconds S] [--build debug|release]`` starts the native desktop process on
the real Hyprland nested in the headless Sway (``tests/ui/orb_states.py``: 1280 x 800 at scale 2, on the GPU), lets
the start-up work finish, and in each state (seen at rest, the screen off, the session locked, a fullscreen window
over the dock, and seen again) waits for an idle machine and measures over S seconds the CPU and wakeups (context
switches of every thread) of the process, and the orb's frames. Writes reports/orb-unseen-measurements.json with the
1-minute load as each state was measured.
"""

import argparse
import contextlib
import json
import sys
import tempfile
import time
from collections.abc import Callable, Iterator
from pathlib import Path

from tests import cargo_target, idle
from tests.ui import shell_driver
from tests.ui.orb_states import dpms, frames, fullscreen, locked, orb
from tests.ui.shell_driver import Shell, running, wait_for
from tests.ui.shell_measure import cpu_and_switches

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "reports" / "orb-unseen-measurements.json"
CONFIG = (
    '[search]\nweb_suggestions = false\nbrowser_history = false\n[wallpaper]\nmode = "colour"\ncolour = "#808080"\n'
)
WARM_S = 6.0  # the start-up work is done
SETTLE_S = 1.0  # after a state is reached, before it is measured


def _measure(shell: Shell, seconds: float) -> dict[str, object]:
    load = idle.wait_idle()
    pid = shell.process.pid
    cpu0, switches0 = cpu_and_switches(pid)
    frames0 = frames(shell)
    time.sleep(seconds)
    cpu1, switches1 = cpu_and_switches(pid)
    return {
        "load": load,
        "seen": orb(shell)["seen"],
        "cpu_percent": round(100 * (cpu1 - cpu0) / seconds, 2),
        "wakeups_per_s": round((switches1 - switches0) / seconds, 1),
        "orb_frames_per_s": round((frames(shell) - frames0) / seconds, 1),
    }


@contextlib.contextmanager
def _screen_off(shell: Shell) -> Iterator[None]:
    dpms(shell, "disable")
    try:
        yield
    finally:
        dpms(shell, "enable")


def measure(work: Path, seconds: float) -> dict[str, object]:
    """Every state, in one process."""
    report: dict[str, object] = {}
    with running(work, CONFIG, hyprland="", a11y=False) as shell:
        time.sleep(WARM_S)
        report["seen_at_rest"] = _measure(shell, seconds)
        states: dict[str, Callable[[], contextlib.AbstractContextManager[None]]] = {
            "screen_off": lambda: _screen_off(shell),
            "locked": lambda: locked(shell, work),
            "fullscreen_over_the_dock": lambda: fullscreen(shell),
        }
        for name, state in states.items():
            with state():
                assert wait_for(lambda: orb(shell)["seen"] is False), name
                time.sleep(SETTLE_S)
                report[name] = _measure(shell, seconds)
            assert wait_for(lambda: orb(shell)["seen"] is True), f"after {name}"
        time.sleep(SETTLE_S)
        report["seen_again"] = _measure(shell, seconds)
    return report


def main() -> int:
    """Measure and write the report."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--seconds", type=float, default=20.0)
    parser.add_argument("--build", choices=("debug", "release"), default="release")
    args = parser.parse_args()
    if args.build == "release":  # built first: cargo build --release -p neodesk -p neodesk-shell --bins --examples
        release = cargo_target.release()
        shell_driver.BINARY, shell_driver.INPUT = release / "neodesk-shell", release / "examples" / "test_input"
    with tempfile.TemporaryDirectory(prefix="nd-orb-measure-") as folder:
        report = {"build": args.build, "seconds": args.seconds, **measure(Path(folder), args.seconds)}
    REPORT.parent.mkdir(exist_ok=True)
    REPORT.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
