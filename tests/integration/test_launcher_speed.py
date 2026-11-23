"""AC-LAUNCH-7: result updates stay within 50 ms at the 95th percentile on a realistic data set."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

from tests.idle import require_idle

pytestmark = pytest.mark.integration

P95_BUDGET_MS = 50
BENCH = Path(__file__).parents[2] / "benchmarks" / "bench_launcher.py"


def test_result_update_budget(tmp_path: Path) -> None:
    require_idle("the launcher's result update time")
    # Timings must not include coverage.py's tracer, which the test run adds to every child process through
    # these two variables (read by its .pth hook): `env` removes them right before the benchmark starts.
    untraced = ["/usr/bin/env", "-u", "COVERAGE_PROCESS_CONFIG", "-u", "COVERAGE_PROCESS_START"]
    proc = subprocess.run(  # noqa: S603 - our interpreter and our own benchmark script
        [*untraced, sys.executable, str(BENCH), str(tmp_path)], capture_output=True, text=True, timeout=300, check=True
    )
    result = json.loads(proc.stdout.strip().splitlines()[-1])
    assert result["queries"] > 0
    assert result["p95_ms"] <= P95_BUDGET_MS, result
