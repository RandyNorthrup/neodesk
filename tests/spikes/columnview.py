# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Spike (File Explorer, Phase 0): a Details-like GtkColumnView with 10 000 and 100 000 items, measured.

Runs ``crates/neodesk-explorer/examples/spike_columnview.rs`` (see there for what it measures) in the headless test
compositor drawn on the GPU (``tests/ui/harness.py``), never on the owner's screen, once per configuration, each on
an idle machine (``tests/idle.py``; the load is recorded). The example is built in release mode unless ``--debug``.

Run: ``packaging/test-scope.sh .venv/bin/python -m tests.spikes.columnview [--debug] [report.json]``
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

from tests import cargo_target, idle
from tests.ui.harness import headless_sway

BUILD_ENV = dict(os.environ)  # read before the session's private HOME (rustup reads it)
BUILD_TIMEOUT_S = 3600
RUN_TIMEOUT_S = 300
CONFIGURATIONS = (  # model, items, items per chunk (a folder's enumeration delivers them in chunks)
    ("store", 10_000, 10_000),
    ("lazy", 10_000, 10_000),
    ("lazy", 10_000, 1_000),
    ("store", 100_000, 100_000),
    ("lazy", 100_000, 100_000),
    ("lazy", 100_000, 5_000),
    ("store", 100_000, 5_000),
)
# A faster release build than the workspace's (thin LTO, one codegen unit): the spike measures GTK and the model's
# design, not the last few percent of the optimiser.
QUICK_RELEASE = {"CARGO_PROFILE_RELEASE_LTO": "false", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16"}


def build(*, debug: bool) -> Path:
    """The example, built."""
    profile = [] if debug else ["--release"]
    subprocess.run(  # noqa: S603 - cargo with fixed arguments
        ["cargo", "build", "--quiet", "--locked", "-p", "neodesk-explorer", "--example", "spike_columnview", *profile],  # noqa: S607
        cwd=cargo_target.ROOT,
        env=BUILD_ENV | ({} if debug else QUICK_RELEASE) | {"CARGO_BUILD_JOBS": "1"},
        check=True,
        timeout=BUILD_TIMEOUT_S,
    )
    return (cargo_target.debug() if debug else cargo_target.release()) / "examples" / "spike_columnview"


def run(binary: Path, work: Path) -> list[dict[str, Any]]:
    """Every configuration, measured."""
    results = []
    with headless_sway(work, gpu=True) as sway:
        for model, items, chunk in CONFIGURATIONS:
            load = idle.wait_idle()
            done = subprocess.run(  # noqa: S603 - the spike example
                [str(binary), model, str(items), str(chunk)],
                env=sway.env,
                capture_output=True,
                text=True,
                timeout=RUN_TIMEOUT_S,
                check=False,
            )
            lines = [line for line in done.stdout.splitlines() if line.startswith("{")]
            if done.returncode != 0 or not lines:
                msg = f"{model} {items} {chunk} failed ({done.returncode}): {done.stderr[-2000:]}"
                raise RuntimeError(msg)
            result: dict[str, Any] = json.loads(lines[-1])
            result |= {"load_before": load, "load_after": idle.load()}
            results.append(result)
            print(json.dumps(result), flush=True)  # noqa: T201 - progress
    return results


def main(argv: list[str]) -> int:
    """Build, run every configuration, print (or write) the results."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--debug", action="store_true", help="measure the debug build")
    parser.add_argument("report", nargs="?", type=Path)
    args = parser.parse_args(argv)
    binary = build(debug=args.debug)
    with tempfile.TemporaryDirectory(prefix="spike-columnview-") as folder:
        results = run(binary, Path(folder))
    report = {"build": "debug" if args.debug else "release (no LTO)", "runs": results}
    if args.report:
        args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
