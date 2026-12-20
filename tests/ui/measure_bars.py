# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Measure both bars at rest: CPU time, wakeups and memory over the same idle minute, in the same headless harness.

Usage: .venv/bin/python tests/ui/measure_bars.py [seconds]

Each bar runs as its own process (as neodesk-bar.service runs it) on a fresh headless Sway with a fake Hyprland, an
accessibility bus and a private PipeWire, as in the outside-in tests; nothing touches the owner's session. After a
settling pause the bar is left alone for the measured span, and the script prints one JSON line per bar:

- cpu_s: user and system CPU time the process (all its threads) used in the span;
- wakeups: context switches (voluntary and involuntary, all threads) in the span: how often it woke;
- rss_kib, pss_kib: resident and proportional memory at the end (smaps_rollup);
- threads: how many threads it runs.

The native bar is measured as the package builds it (release).
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT), str(ROOT / "src")]

from tests import cargo_target  # noqa: E402
from tests.ui import bar_drive  # noqa: E402
from tests.ui.bar_drive import IMPLEMENTATIONS, pause, running_bar  # noqa: E402
from tests.ui.test_bar_outside_in import start_pipewire  # noqa: E402

CARGO = shutil.which("cargo") or "cargo"
SETTLE_S = 10.0
SPAN_S = 60.0
TICKS = os.sysconf("SC_CLK_TCK")


def cpu_s(pid: int) -> float:
    fields = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8").rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / TICKS  # utime, stime (fields 14 and 15 of stat)


def wakeups(pid: int) -> int:
    total = 0
    for status in Path(f"/proc/{pid}/task").glob("*/status"):
        for line in status.read_text(encoding="utf-8").splitlines():
            if line.startswith(("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches")):
                total += int(line.split()[1])
    return total


def memory_kib(pid: int) -> dict[str, int]:
    found = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text(encoding="utf-8").splitlines():
        key, _, rest = line.partition(":")
        if key in {"Rss", "Pss"}:
            found[key.lower() + "_kib"] = int(rest.split()[0])
    return found


def measure(implementation: str, span: float) -> dict[str, object]:
    with (
        tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR")) as folder,
        running_bar(implementation, Path(folder), before=start_pipewire) as drive,
    ):
        pid = drive.process.pid
        pause(SETTLE_S)
        cpu, woke, start = cpu_s(pid), wakeups(pid), time.monotonic()
        pause(span)
        elapsed = time.monotonic() - start
        return {
            "bar": implementation,
            "span_s": round(elapsed, 1),
            "cpu_s": round(cpu_s(pid) - cpu, 3),
            "wakeups": wakeups(pid) - woke,
            "threads": len(list(Path(f"/proc/{pid}/task").iterdir())),
            **memory_kib(pid),
        }


def release_build() -> Path:
    """The native bar as the package builds it (optimised), not the tests' debug build."""
    subprocess.run([CARGO, "build", "--quiet", "--release", "-p", "neodesk-bar"], cwd=ROOT, check=True)  # noqa: S603
    return cargo_target.release() / "neodesk-bar"


def main() -> int:
    span = float(sys.argv[1]) if len(sys.argv) > 1 else SPAN_S
    native = release_build()

    def command(implementation: str) -> list[str]:
        assert implementation == "native"
        return [str(native)]

    bar_drive.bar_command = command
    for implementation in IMPLEMENTATIONS:
        print(json.dumps(measure(implementation, span)), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
