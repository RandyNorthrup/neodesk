# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Fail unless the unit tests kill at least the configured share of mutants; write reports/mutation.json."""

import json
import subprocess
import sys
import tomllib
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "reports" / "mutation.json"
COUNTED = ("killed", "survived", "timeout")


def main() -> int:
    """Read mutmut's results, compare the score with the floor, and record the survivors."""
    floor = tomllib.loads((ROOT / "pyproject.toml").read_text())["tool"]["neodesk"]["mutation"]["min_score"]
    out = subprocess.run(  # noqa: S603
        [str(ROOT / ".venv/bin/mutmut"), "results", "--all", "true"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    statuses = dict(line.strip().rsplit(": ", 1) for line in out.splitlines() if ": " in line and "mutmut_" in line)
    counts = Counter(statuses.values())
    tested = sum(counts[s] for s in COUNTED)
    if tested == 0:
        print("no mutants were tested; mutation testing did not run", file=sys.stderr)
        return 1
    score = (counts["killed"] + counts["timeout"]) / tested
    REPORT.parent.mkdir(exist_ok=True)
    REPORT.write_text(
        json.dumps(
            {
                "score": round(score, 4),
                "floor": floor,
                "counts": dict(counts),
                "survived": sorted(k for k, v in statuses.items() if v == "survived"),
            },
            indent=2,
        )
        + "\n"
    )
    print(f"mutation score {score:.1%} (floor {floor:.0%}); counts {dict(counts)}")
    return 0 if score >= floor else 1


if __name__ == "__main__":
    sys.exit(main())
