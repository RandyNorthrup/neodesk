# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The gates' own options of the test run (``tests/conftest.py``): ``--forbid-skips`` and ``--shard``."""

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RUN_TIMEOUT_S = 120
SAMPLE = """
import pytest


def test_runs() -> None:
    pass


def test_needs_a_tool() -> None:
    pytest.skip("the tool is not installed")
"""


def run(folder: Path, *options: str) -> subprocess.CompletedProcess[str]:
    """Run pytest with the suite's own conftest (as a plugin) on a sample with one passing and one skipped test."""
    sample = folder / "test_sample.py"
    sample.write_text(SAMPLE, encoding="utf-8")
    return subprocess.run(  # noqa: S603 - this interpreter's pytest on our sample
        [sys.executable, "-m", "pytest", "-p", "tests.conftest", "-p", "no:cacheprovider", "-q", *options, str(sample)],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=RUN_TIMEOUT_S,
        check=False,
    )


def test_a_skipped_test_fails_the_run_when_skips_are_forbidden(tmp_path: Path) -> None:
    found = run(tmp_path, "--forbid-skips", "--basetemp", str(tmp_path / "base"))
    assert found.returncode == 1, found.stdout
    assert "a skipped test is not a passing one" in found.stdout
    assert "test_sample.py::test_needs_a_tool: Skipped: the tool is not installed" in found.stdout


def test_without_the_option_a_skip_is_only_reported(tmp_path: Path) -> None:
    found = run(tmp_path, "--basetemp", str(tmp_path / "base"))
    assert found.returncode == 0, found.stdout
    assert "1 passed, 1 skipped" in found.stdout


def test_a_shard_that_is_not_k_of_n_is_a_usage_error(tmp_path: Path) -> None:
    found = run(tmp_path, "--shard", "3/2", "--basetemp", str(tmp_path / "base"))
    assert found.returncode == 4, found.stdout + found.stderr  # pytest's usage error
    assert "--shard takes K/N" in found.stderr
