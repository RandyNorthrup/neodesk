# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's conformance cases still say what Files' own C# does under .NET (regenerate them otherwise).

The cases (``tests/conformance/files_*_cases.json``) are what ``crates/neodesk-explorer-core/tests/conformance.rs``
holds the Rust core to; here a fresh run of Files' helpers (``tests/conformance/make_files_cases.py``, on the pinned
Files commit, under the installed .NET) must write them byte for byte.
"""

import subprocess
import sys
from pathlib import Path

import pytest

from tests.conformance import make_files_cases

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
FOLDER = ROOT / "tests" / "conformance"
CASES = (
    "files_natural_sort_cases.json",
    "files_size_cases.json",
    "files_grouping_cases.json",
    "files_unique_names_cases.json",
    "files_sort_cases.json",
)
TIMEOUT_S = 1800  # a first run builds the harness and fetches Files and ByteSizeLib


def test_the_cases_match_a_fresh_run_of_files() -> None:
    before = {name: (FOLDER / name).read_text(encoding="utf-8") for name in CASES}
    try:
        subprocess.run(
            [sys.executable, "-m", "tests.conformance.make_files_cases"],
            cwd=ROOT,
            check=True,
            capture_output=True,
            timeout=TIMEOUT_S,
        )
        stale = [name for name in CASES if (FOLDER / name).read_text(encoding="utf-8") != before[name]]
        assert stale == [], f"run python -m tests.conformance.make_files_cases and commit: {stale} changed"
    finally:
        for name, text in before.items():
            (FOLDER / name).write_text(text, encoding="utf-8")


def test_every_files_case_file_comes_from_the_maker() -> None:
    assert sorted(p.name for p in FOLDER.glob("files_*_cases.json")) == sorted(CASES)
    assert make_files_cases.HARNESS.is_dir()
