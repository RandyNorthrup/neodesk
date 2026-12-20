# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Compare two builds' keys right after start, and the CPU each thread of the process took meanwhile.

``python -m tests.ui.start_keys_compare OUT.json ROUNDS NAME=BINARY NAME=BINARY`` starts each build (release
binaries, with ``examples/test_input`` beside them) in Settings' scenery (tests/ui/settings_scenery.py: mocked
NetworkManager, BlueZ, UPower, logind …, so Settings' thread meets real D-Bus services) and, for each surface, a
fresh process with its key pressed 0.2, 0.5, 1 and 2 s after start (tests/ui/shell_measure.startup). The builds
take turns, round after round, so a change in the machine's load falls on both; the load is recorded before and
after each. Then the CPU time of each of the process's threads at 0.5, 1, 2, 4 and 8 s after start. Written for
Settings' thread starting with the process (93eeff9) against the build before it (6212f60).
"""

import json
import os
import sys
import tempfile
import time
from pathlib import Path

from tests import sandbox
from tests.ui import shell_driver, shell_measure
from tests.ui.settings_scenery import scenery

CPU_AT_S = (0.5, 1.0, 2.0, 4.0, 8.0)
TICK_PER_S = os.sysconf("SC_CLK_TCK")
UTIME, STIME = 11, 12  # /proc/…/stat's fields after the command's closing parenthesis


def load() -> str:
    """The 1-minute load."""
    return Path("/proc/loadavg").read_text(encoding="utf-8").split()[0]


def use(binary: Path) -> None:
    """Run ``binary`` (and the test input beside it) from now on."""
    shell_driver.BINARY, shell_driver.INPUT = binary, binary.parent / "examples" / "test_input"


def thread_cpu_ms(pid: int) -> dict[str, float]:
    """CPU time (user and system, ms) of each thread of ``pid``, by thread name."""
    found: dict[str, float] = {}
    for task in Path(f"/proc/{pid}/task").iterdir():
        try:
            name = (task / "comm").read_text(encoding="utf-8").strip()
            fields = (task / "stat").read_text(encoding="utf-8").rsplit(")", 1)[1].split()
        except OSError:
            continue  # the thread has ended
        found[name] = found.get(name, 0.0) + (int(fields[UTIME]) + int(fields[STIME])) * 1000 / TICK_PER_S
    return found


def threads_after_start(tmp_path: Path) -> dict[str, dict[str, float]]:
    """Each thread's CPU time at CPU_AT_S after the process started."""
    found: dict[str, dict[str, float]] = {}
    tmp_path.mkdir()
    with scenery(tmp_path) as world:
        run = tmp_path / "run"
        run.mkdir()
        with shell_driver.running(run, shell_measure.CONFIG, gpu=True, extra_env=world.env(), wait=False) as shell:
            for at in CPU_AT_S:
                time.sleep(max(0.0, shell.started + at - time.monotonic()))
                found[str(at)] = thread_cpu_ms(shell.process.pid)
    return found


def main() -> int:
    """Measure the builds named on the command line, in turns."""
    sandbox.enter()
    out, rounds = Path(sys.argv[1]), int(sys.argv[2])
    builds = {name: Path(binary) for name, binary in (arg.split("=", 1) for arg in sys.argv[3:])}
    report: dict[str, list[dict[str, object]]] = {name: [] for name in builds}
    for _ in range(rounds):
        for name, binary in builds.items():
            use(binary)
            with tempfile.TemporaryDirectory() as scratch:
                before = load()
                with scenery(Path(scratch)) as world:
                    keys = shell_measure.startup(Path(scratch) / "keys", None, shell_measure.CONFIG, world.env())
                threads = threads_after_start(Path(scratch) / "threads")
                report[name].append({"load_before": before, "load_after": load(), "keys": keys, "threads": threads})
            out.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
