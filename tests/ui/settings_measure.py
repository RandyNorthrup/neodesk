"""Measure Settings in the desktop process against the Python warm host, on the headless test compositor.

``python -m tests.ui.settings_measure [--rounds N] [--build debug|release]`` runs the same scenario against both,
each in its own headless Sway on the machine's GPU (``harness.RENDER_NODE``), in Settings' scenery
(``tests/ui/settings_scenery.py``: mocked NetworkManager, BlueZ, UPower, logind, timedated, hostnamed, the PipeWire
and mako tools) at the owner's volumes (``tests/ui/volumes.py``: this machine's installed apps and icons, a full
file index, the browser histories), and writes reports/settings-measurements.json:

* the first opening: a fresh process is left to start (SETTLE_S), then ``neodesk settings`` opens Settings once;
  the figure is that opening's key to screen (``neodesk stats``: from the command's start to the end of the first
  frame Settings paints).
* openings: ``neodesk settings`` opens and closes Settings ``rounds`` times.
* page switches: with Settings open, ``neodesk settings PAGE`` shows each of the sixteen pages in turn, ``rounds``
  times round (each timed as an opening: from the command's start to the frame that shows the page).
* memory: the process's resident and proportional set before Settings was opened, after the first opening, and
  after every page was shown; and idle CPU and wakeups before and after.
* the load: /proc/loadavg before and after each part (a timing taken under load says nothing; the method is to
  measure with the 1-minute load below 1.5).
"""

import argparse
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from tests import sandbox
from tests.ui import shell_driver, volumes
from tests.ui.settings_goldens import PAGES
from tests.ui.settings_scenery import prepare_home, programs, scenery
from tests.ui.shell_driver import PYTHON_HOST, ROOT, Shell, running, wait_for
from tests.ui.shell_measure import CARGO, SETTLE_S, count, descendants, idle, memory_kib

REPORT = ROOT / "reports" / "settings-measurements.json"
CONFIG = """[search]
web_suggestions = false

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]
"""
CLOSING_S = 0.5
SHOWN_S = 0.2  # a page is looked at this long before the next


def target_dir() -> Path:
    """Where cargo builds this workspace (its configuration may put the folder outside the repository)."""
    metadata = subprocess.run(  # noqa: S603 - the workspace's own build tool
        [CARGO, "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout
    return Path(json.loads(metadata)["target_directory"])


def latency(shell: Shell) -> dict[str, object]:
    """The host's figures for Settings."""
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    figures = stats["latency"]
    assert isinstance(figures, dict)
    found = figures["settings"]
    assert isinstance(found, dict)
    return dict(found)


def _open(shell: Shell, done: int, *words: str) -> None:
    assert shell.neodesk("settings", *words).returncode == 0
    assert wait_for(lambda: count(shell, "settings") > done), "Settings was timed"
    assert wait_for(lambda: bool(shell.showing("Close Settings", "button"))), "Settings opened"


def _close(shell: Shell) -> None:
    assert shell.neodesk("settings").returncode == 0
    assert wait_for(lambda: not shell.showing("Close Settings", "button")), "Settings closed"
    time.sleep(CLOSING_S)


def first_and_openings(shell: Shell, rounds: int) -> dict[str, object]:
    """The first opening after start, then ``rounds`` more openings; memory before and after."""
    found: dict[str, object] = {"idle_before": idle(shell)}
    _open(shell, 0)
    found["first_opening"] = latency(shell)
    found["memory_after_first_opening"] = memory_kib(descendants(shell.process.pid))
    _close(shell)
    for done in range(1, rounds + 1):
        _open(shell, done)
        _close(shell)
    found["openings"] = latency(shell)
    return dict(found)


def switches(shell: Shell, rounds: int) -> dict[str, object]:
    """Every page shown in turn ``rounds`` times round, Settings open; memory once every page was shown."""
    _open(shell, 0, PAGES[-1][0])  # the last page: each round starts on another one (the same page would close it)
    done = 1
    for _ in range(rounds):
        for page, _title in PAGES:
            _open(shell, done, page)
            done += 1
            time.sleep(SHOWN_S)
    found: dict[str, object] = {"page_switches": latency(shell)}
    found["memory_after_every_page"] = memory_kib(descendants(shell.process.pid))
    _close(shell)
    found["idle_after"] = idle(shell)
    return dict(found)


def measure(tmp_path: Path, command: list[str] | None, rounds: int) -> dict[str, object]:
    """Every figure for the native process (``command`` None) or the reference."""
    found: dict[str, object] = {}
    for part in ("openings", "switches"):
        folder = tmp_path / part
        home = folder / "home"
        home.mkdir(parents=True)
        prepare_home(home)
        volumes.populate(home)
        extra = {"XDG_DATA_DIRS": f"{folder / 'data'}:{volumes.DATA_DIRS}"}
        with (
            scenery(folder) as world,
            running(
                folder,
                CONFIG,
                gpu=True,
                command=command,
                extra_env=world.env() | extra,
                programs=programs(),
                prepare=world.prepare,
            ) as shell,
        ):
            time.sleep(SETTLE_S)
            found[f"load_before_{part}"] = Path("/proc/loadavg").read_text(encoding="utf-8").split()[:3]
            found |= first_and_openings(shell, rounds) if part == "openings" else switches(shell, rounds)
            found[f"load_after_{part}"] = Path("/proc/loadavg").read_text(encoding="utf-8").split()[:3]
    return dict(found)


def main() -> int:
    """Measure both and write the report."""
    sandbox.enter()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument("--build", choices=["debug", "release"], default="release")
    parser.add_argument("--binary", type=Path, help="a neodesk-shell already built (its examples/ beside it)")
    args = parser.parse_args()
    if args.binary is not None:
        shell_driver.BINARY, shell_driver.INPUT = args.binary, args.binary.parent / "examples" / "test_input"
    elif args.build == "release":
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
        release = target_dir() / "release"
        shell_driver.BINARY, shell_driver.INPUT = release / "neodesk-shell", release / "examples" / "test_input"
    report: dict[str, object] = {
        "method": __doc__,
        "build": str(args.binary or args.build),
        "rounds": args.rounds,
        "measured": time.strftime("%Y-%m-%d %H:%M"),
    }
    with tempfile.TemporaryDirectory(prefix="neodesk-measure-") as scratch:
        report["native"] = measure(Path(scratch) / "native", None, args.rounds)
        report["python"] = measure(Path(scratch) / "python", PYTHON_HOST, args.rounds)
    REPORT.parent.mkdir(exist_ok=True)
    REPORT.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in report.items() if k != "method"}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
