"""Measure the desktop process against the Python warm host it replaces, on the headless test compositor.

``python -m tests.ui.shell_measure [--rounds N] [--build debug|release]`` runs the same scenario against both, each in
its own headless Sway on the machine's GPU (``harness.RENDER_NODE``) with the fixture apps and default settings
(full animations), and writes reports/shell-measurements.json:

* key to screen: the native ``neodesk`` command opens the dock, All applications, the launcher, the power menu and
  the window switcher and shows the key OSD's card (a key press runs exactly that); the host times each from the
  command's start (``started``) to the end of the first frame the surface paints, and ``neodesk stats`` reports it
  (the measurement shipped in ``neodesk stats``). The card goes by itself (1.6 s after the key), the others with
  their key again.
* idle: CPU time and wakeups (context switches of every thread) of the process and its children over IDLE_S while
  the dock rests (its orb breathing at its low rate), and their memory (resident set, proportional set).
* the transition: with Wayland's request log, the time between the dock surface's commits while All applications
  grows out of the dock (the native process only: the Python host has no transition).
"""

import argparse
import itertools
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from tests.ui import shell_driver, volumes
from tests.ui.shell_driver import PYTHON_HOST, ROOT, Shell, running, wait_for

REPORT = ROOT / "reports" / "shell-measurements.json"
OWNER_REPORT = ROOT / "reports" / "shell-measurements-owner-volumes.json"
CONFIG = """[search]
web_suggestions = false
browser_history = false

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]
"""
OWNER_CONFIG = """[search]
web_suggestions = false

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]
"""
SURFACES = {  # the command a key runs, how to tell it has closed again
    "dock": (("dock", "toggle"), "All applications"),
    "all-apps": (("apps",), "Search all applications"),
    "launcher": (("launcher",), "Search"),
    "osd": (("osd", "show-volume"), "Volume"),  # the volume card (no PipeWire here: "No output")
    "power-menu": (("power-menu",), "Power"),
    "switcher": (("switcher",), "Window switcher"),  # outside Hyprland: it says the windows cannot be listed
}
GOES_BY_ITSELF = {"osd"}  # the card: shown again by its key, gone 1.6 s after it
SETTLE_S = 3.0
IDLE_S = 10.0
CLOSING_S = 0.5
CARGO = shutil.which("cargo") or "cargo"
COMMIT = re.compile(r"\[(\d+):(\d+):(\d+\.\d+)\][^\n]*?-> wl_surface#(\d+)\.commit\(\)")  # wall clock
SHEET_MS = 360  # the sheet grows in this long (crates/neodesk-shell/src/dock/motion.rs SHEET_MS, at speed 1)
TRANSITION_S = 1.0  # waited out after the key: the transition and the frames after it
TICKS = os.sysconf("SC_CLK_TCK")


def descendants(pid: int) -> list[int]:
    """``pid`` and every process under it."""
    found = [pid]
    for task in Path(f"/proc/{pid}/task").iterdir():
        children = (task / "children").read_text().split()
        for child in children:
            found += descendants(int(child))
    return found


def cpu_and_switches(pids: list[int]) -> tuple[float, int]:
    """Seconds of CPU used and context switches made so far by ``pids`` (all their threads)."""
    seconds, switches = 0.0, 0
    for pid in pids:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        seconds += (int(fields[11]) + int(fields[12])) / TICKS  # utime, stime
        for task in Path(f"/proc/{pid}/task").iterdir():
            for line in (task / "status").read_text().splitlines():
                if line.startswith(("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches")):
                    switches += int(line.split()[1])
    return seconds, switches


def memory_kib(pids: list[int]) -> dict[str, object]:
    """Resident and proportional set sizes of ``pids`` together and each, in KiB."""
    each: dict[str, dict[str, int]] = {}
    for pid in pids:
        sizes = {"rss_kib": 0, "pss_kib": 0}
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
            if line.startswith("Rss:"):
                sizes["rss_kib"] = int(line.split()[1])
            elif line.startswith("Pss:"):
                sizes["pss_kib"] = int(line.split()[1])
        name = " ".join(Path(f"/proc/{pid}/cmdline").read_bytes().decode().split("\0")[:3]).strip()
        each[f"{pid} {Path(name.split()[0]).name} {' '.join(name.split()[1:])}".strip()] = sizes
    return {
        "rss_kib": sum(v["rss_kib"] for v in each.values()),
        "pss_kib": sum(v["pss_kib"] for v in each.values()),
        "each": each,
    }


def idle(shell: Shell) -> dict[str, object]:
    """CPU, wakeups and memory while the dock rests."""
    time.sleep(SETTLE_S)  # started up: the first frames and the app list are behind it
    pids = descendants(shell.process.pid)
    cpu0, sw0 = cpu_and_switches(pids)
    time.sleep(IDLE_S)
    cpu1, sw1 = cpu_and_switches(pids)
    return {
        "processes": len(pids),
        "cpu_percent": round(100 * (cpu1 - cpu0) / IDLE_S, 2),
        "wakeups_per_s": round((sw1 - sw0) / IDLE_S, 1),
        **memory_kib(pids),
    }


def count(shell: Shell, kind: str) -> int:
    """How many times the host has timed ``kind``."""
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    latency = stats["latency"]
    assert isinstance(latency, dict)
    figures = latency.get(kind)
    return int(figures["count"]) if isinstance(figures, dict) else 0  # type: ignore[arg-type]


def _press(shell: Shell, kind: str, words: tuple[str, ...], shows: str, done: int) -> None:
    """The key opens ``kind`` (its ``done + 1``-th timing), then closes it again."""
    assert shell.neodesk(*words).returncode == 0
    assert wait_for(lambda: count(shell, kind) > done), f"{kind} was timed"
    assert wait_for(lambda: bool(shell.showing(shows))), f"{kind} opened"
    if kind not in GOES_BY_ITSELF:
        assert shell.neodesk(*words).returncode == 0
    assert wait_for(lambda: not shell.showing(shows)), f"{kind} closed"
    time.sleep(CLOSING_S)  # the closing motion has ended before the next key


def key_to_screen(shell: Shell, rounds: int) -> dict[str, object]:
    """Open and close each surface ``rounds`` times with the ``neodesk`` command; the host's figures."""
    for kind, (words, shows) in SURFACES.items():
        for done in range(rounds):
            _press(shell, kind, words, shows, done)
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    latency = stats["latency"]
    assert isinstance(latency, dict)
    return {kind: latency[kind] for kind in SURFACES}


def transition(tmp_path: Path) -> dict[str, object]:
    """The intervals between the dock surface's frames while All applications grows out of it."""
    with running(tmp_path, CONFIG, gpu=True, extra_env={"WAYLAND_DEBUG": "client"}) as shell:
        time.sleep(SETTLE_S)
        start = shell.log.stat().st_size
        assert shell.neodesk("apps").returncode == 0
        time.sleep(TRANSITION_S)
        with shell.log.open("rb") as log:
            log.seek(start)
            written = log.read().decode(errors="replace")
    commits: dict[str, list[float]] = {}
    for hours, minutes, seconds, surface in COMMIT.findall(written):
        stamp_ms = ((int(hours) * 60 + int(minutes)) * 60 + float(seconds)) * 1000
        commits.setdefault(surface, []).append(stamp_ms)
    frames = max(commits.values(), key=len)  # the dock's surface: the one drawing the motion
    window = [t for t in frames if t - frames[0] <= SHEET_MS]
    gaps = [b - a for a, b in itertools.pairwise(window)]
    return {
        "frames": len(window),
        "frame_gaps_ms": [round(g, 1) for g in gaps],
        "median_frame_ms": round(statistics.median(gaps), 1),
        "worst_frame_ms": round(max(gaps), 1),
        "frames_over_20ms": sum(1 for g in gaps if g > 20),
    }


def measure(tmp_path: Path, command: list[str] | None, rounds: int, *, owner: bool = False) -> dict[str, object]:
    """Every figure for the native process (``command`` None) or the reference (``owner``: at the owner's volumes)."""
    found: dict[str, object] = {}
    for part in ("idle", "transition"):
        (tmp_path / part).mkdir(parents=True)
    config, extra = CONFIG, {}
    if owner:  # the browser history read on each opening, this machine's apps and icons, a full file index
        home = tmp_path / "idle" / "home"
        volumes.populate(home)
        config, extra = OWNER_CONFIG, {"XDG_DATA_DIRS": f"{tmp_path / 'idle' / 'data'}:{volumes.DATA_DIRS}"}
    with running(tmp_path / "idle", config, gpu=True, command=command, extra_env=extra) as shell:
        found["idle"] = idle(shell)
        found["key_to_screen"] = key_to_screen(shell, rounds)
        found["after_use"] = idle(shell)
    if command is None:
        found["transition"] = transition(tmp_path / "transition")
    return found


def main() -> int:
    """Measure both and write the report."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--build", choices=["debug", "release"], default="release")
    parser.add_argument("--volumes", choices=["fixtures", "owner"], default="fixtures")
    args = parser.parse_args()
    if args.build == "release":
        subprocess.run(  # noqa: S603 - builds the repository's own binaries
            [
                CARGO,
                "build",
                "--release",
                "-q",
                "-p",
                "neodesk",
                "-p",
                "neodesk-shell",
                "--bins",
                "--example",
                "test_input",
            ],
            cwd=ROOT,
            check=True,
        )
        release = ROOT / "target" / "release"
        shell_driver.BINARY, shell_driver.INPUT = release / "neodesk-shell", release / "examples" / "test_input"
    report = {
        "method": __doc__,
        "build": args.build,
        "rounds": args.rounds,
        "gpu": True,
        "measured": time.strftime("%Y-%m-%d %H:%M"),
    }
    with tempfile.TemporaryDirectory(prefix="neodesk-measure-") as scratch:
        owner = args.volumes == "owner"
        report["volumes"] = args.volumes
        report["native"] = measure(Path(scratch) / "native", None, args.rounds, owner=owner)
        report["python"] = measure(Path(scratch) / "python", PYTHON_HOST, args.rounds, owner=owner)
    written = OWNER_REPORT if args.volumes == "owner" else REPORT
    written.parent.mkdir(exist_ok=True)
    written.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in report.items() if k != "method"}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
