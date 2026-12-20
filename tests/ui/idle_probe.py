# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Where the resting desktop process spends its CPU: per thread, with one output or two, optionally under perf.

``python -m tests.ui.idle_probe [--outputs 1|2] [--seconds S] [--perf FILE] [--build debug|release]`` starts the
native desktop process on the headless compositor on this machine's GPU (``harness.RENDER_NODE``), the first output
the harness default (1280 x 800 at scale 1, not the owner's scale 2) and, with two, one as their Acer
(1920 x 1080 at scale 1), waits
for an idle machine, lets the start-up work finish, then measures over S seconds: CPU and wakeups (context switches)
of the process, each of its threads, and its children (``shell_measure.cpu_and_switches``), and how often each layer
surface commits (Wayland's request log, ``WAYLAND_DEBUG``). With ``--perf`` it also records the process's user and
kernel stacks with ``perf record`` for the same seconds. Prints one JSON object.
"""

import argparse
import contextlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from collections.abc import Iterator
from pathlib import Path

from tests import cargo_target
from tests import idle as machine
from tests.ui import shell_driver
from tests.ui.shell_driver import running
from tests.ui.shell_measure import CONFIG, SETTLE_S, TICKS, cpu_and_switches

SECOND_OUTPUT = ("HEADLESS-2", "1920x1080", "1")  # the owner's Acer V226HQL on DP-1
COMMIT = re.compile(r"-> wl_surface#(\d+)\.commit\(\)")
PERF_FREQ_HZ = 999
WAIT_IDLE_S = 4 * 3600.0  # other sessions share the machine: wait for an idle moment, however long
STILL = '\n[appearance]\nanimations = "off"\n'  # the orb still: what the rest costs without it
PERF = shutil.which("perf") or "/usr/bin/perf"


def log_lines(log: Path) -> list[str]:
    """The process's output (with the request log, every request it sent)."""
    return log.read_text(encoding="utf-8", errors="replace").splitlines()


def threads(pid: int) -> dict[str, tuple[float, int, float]]:
    """Each thread's CPU seconds, context switches and of the seconds those in the kernel, so far, by "tid name"."""
    found = {}
    for task in Path(f"/proc/{pid}/task").iterdir():
        with contextlib.suppress(FileNotFoundError):
            fields = (task / "stat").read_text().rsplit(")", 1)[1].split()
            name = (task / "comm").read_text().strip()
            status = (task / "status").read_text()
            switches = sum(
                int(line.split()[1])
                for line in status.splitlines()
                if line.startswith(("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches"))
            )
            kernel = int(fields[12]) / TICKS
            found[f"{task.name} {name}"] = (sum(int(f) for f in fields[11:13]) / TICKS, switches, kernel)
    return found


def measure(outputs: int, seconds: float, perf: Path | None, *, commits: bool, still: bool) -> dict[str, object]:
    """One run, as the module says (``commits``: Wayland's request log, which costs CPU of its own)."""
    with _session(commits=commits, still=still) as (shell, log):
        if outputs == 2:
            shell._sway("create_output")
            name, mode, scale = SECOND_OUTPUT
            shell._sway("output", name, "resolution", mode, "scale", scale, "position", "1280", "0")
            assert shell_driver.wait_for(lambda: bool(shell.showing(f"Wallpaper {name}", "frame")))
        load = machine.wait_idle(WAIT_IDLE_S)
        time.sleep(SETTLE_S)
        pid = shell.process.pid
        cpu0, sw0 = cpu_and_switches(pid)
        each0 = threads(pid)
        commits0 = Counter(COMMIT.findall(log.read_text(encoding="utf-8", errors="replace")))
        recorder = None
        if perf is not None:
            recorder = subprocess.Popen(  # noqa: S603 - perf, with fixed arguments
                [
                    PERF,
                    "record",
                    "-g",
                    "-F",
                    str(PERF_FREQ_HZ),
                    "-p",
                    str(pid),
                    "-o",
                    str(perf),
                    "--",
                    "sleep",
                    str(seconds),
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        time.sleep(seconds)
        cpu1, sw1 = cpu_and_switches(pid)
        each1 = threads(pid)
        commits1 = Counter(COMMIT.findall(log.read_text(encoding="utf-8", errors="replace")))
        if recorder is not None:
            recorder.wait(timeout=seconds + 30)
        per_thread = {
            name: {"cpu_ms": round(1000 * (each1[name][0] - each0.get(name, (0, 0, 0))[0])),
                   "kernel_ms": round(1000 * (each1[name][2] - each0.get(name, (0, 0, 0))[2])),
                   "wakeups": each1[name][1] - each0.get(name, (0, 0, 0))[1]}
            for name in each1
        }  # fmt: skip
        return {
            "outputs": outputs,
            "load": load,
            "load_after": machine.load(),
            "seconds": seconds,
            "cpu_percent": round(100 * (cpu1 - cpu0) / seconds, 2),
            "wakeups_per_s": round((sw1 - sw0) / seconds, 1),
            "threads": {k: v for k, v in sorted(per_thread.items(), key=lambda kv: -kv[1]["cpu_ms"]) if v["wakeups"]},
            "damage": [line.split("-> ")[-1] for line in log_lines(log) if "damage" in line][-6:],
            "commits_per_s": {
                f"wl_surface#{k}": round((commits1[k] - commits0[k]) / seconds, 1)
                for k in commits1
                if commits1[k] - commits0[k]
            },
        }  # fmt: skip


@contextlib.contextmanager
def _session(*, commits: bool, still: bool) -> Iterator[tuple[shell_driver.Shell, Path]]:
    with tempfile.TemporaryDirectory() as scratch:
        extra = {"WAYLAND_DEBUG": "client"} if commits else {}
        extra |= dict(item.split("=", 1) for item in os.environ.get("PROBE_ENV", "").split() if "=" in item)
        config = CONFIG + (STILL if still else "")
        with running(Path(scratch), config, gpu=True, extra_env=extra) as shell:
            yield shell, shell.log


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--outputs", type=int, default=1, choices=(1, 2))
    parser.add_argument("--seconds", type=float, default=20.0)
    parser.add_argument("--perf", type=Path)
    parser.add_argument("--build", choices=("debug", "release"), default="release")
    parser.add_argument("--binary", type=Path, help="this desktop process instead of the build's")
    parser.add_argument("--still", action="store_true", help="animations off: the orb does not move")
    parser.add_argument("--commits", action="store_true", help="count each surface's commits (costs CPU)")
    args = parser.parse_args()
    if args.build == "release":
        shell_driver.BINARY = cargo_target.release() / "neodesk-shell"
    if args.binary is not None:
        shell_driver.BINARY = args.binary
    print(json.dumps(measure(args.outputs, args.seconds, args.perf, commits=args.commits, still=args.still), indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
