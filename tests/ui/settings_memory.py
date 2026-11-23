"""Measure what Settings adds to the desktop process's memory, against the Python warm host.

``python -m tests.ui.settings_memory [--binary PATH]`` starts each implementation in Settings' scenery
(tests/ui/settings_scenery.py) at the owner's volumes (tests/ui/volumes.py), lets it settle, then reads its resident
and proportional set (``/proc/PID/smaps_rollup``, the process and its children): before Settings is opened, after it
is opened once, after every page has been shown once, and after it is closed again. Memory does not depend on the
machine's load, unlike timings. Writes reports/settings-memory.json.
"""

import argparse
import json
import sys
import tempfile
import time
from pathlib import Path

from tests import sandbox
from tests.ui import shell_driver, volumes
from tests.ui.settings_goldens import PAGES
from tests.ui.settings_scenery import prepare_home, programs, scenery
from tests.ui.shell_driver import PYTHON_HOST, ROOT, Shell, running, wait_for
from tests.ui.shell_measure import SETTLE_S, descendants, memory_kib

REPORT = ROOT / "reports" / "settings-memory.json"
SHOWN_S = 1.0  # a page is looked at this long (its first reading has come back)


def sizes(shell: Shell) -> dict[str, int]:
    """The process's (and its children's) resident and proportional set, in KiB."""
    found = memory_kib(descendants(shell.process.pid))
    return {"rss_kib": int(str(found["rss_kib"])), "pss_kib": int(str(found["pss_kib"]))}


def measure(tmp_path: Path, command: list[str] | None) -> dict[str, object]:
    """The memory at each step, for the native process (``command`` None) or the reference."""
    home = tmp_path / "home"
    home.mkdir(parents=True)
    prepare_home(home)
    volumes.populate(home)
    extra = {"XDG_DATA_DIRS": f"{tmp_path / 'data'}:{volumes.DATA_DIRS}"}
    found: dict[str, object] = {}
    with (
        scenery(tmp_path) as world,
        running(
            tmp_path,
            "",
            command=command,
            extra_env=world.env() | extra,
            programs=programs(),
            prepare=world.prepare,
        ) as shell,
    ):
        time.sleep(SETTLE_S)
        found["before_settings"] = sizes(shell)
        shell.request("settings")
        assert wait_for(lambda: bool(shell.showing("Close Settings", "button")))
        time.sleep(SHOWN_S)
        found["after_first_opening"] = sizes(shell)
        for page, _title in PAGES:
            shell.request("settings", page=page)
            time.sleep(SHOWN_S)
        found["after_every_page"] = sizes(shell)
        shell.request("settings")
        assert wait_for(lambda: not shell.showing("Close Settings", "button"))
        time.sleep(SETTLE_S)
        found["after_closing"] = sizes(shell)
    before = found["before_settings"]
    assert isinstance(before, dict)
    for step in ("after_first_opening", "after_every_page", "after_closing"):
        now = found[step]
        assert isinstance(now, dict)
        found[f"added_pss_kib_{step}"] = now["pss_kib"] - before["pss_kib"]
    return found


def main() -> int:
    """Measure both and write the report."""
    sandbox.enter()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", type=Path, default=shell_driver.BINARY)
    args = parser.parse_args()
    shell_driver.BINARY = args.binary
    shell_driver.INPUT = args.binary.parent / "examples" / "test_input"
    report: dict[str, object] = {"method": __doc__, "binary": str(args.binary), "measured": time.strftime("%F %H:%M")}
    with tempfile.TemporaryDirectory(prefix="neodesk-memory-") as scratch:
        report["native"] = measure(Path(scratch) / "native", None)
        report["python"] = measure(Path(scratch) / "python", PYTHON_HOST)
    REPORT.parent.mkdir(exist_ok=True)
    REPORT.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in report.items() if k != "method"}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
