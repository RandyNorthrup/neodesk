# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Static conformance case fixtures consumed by Rust unit tests stay valid and present."""

import json
from pathlib import Path

import pytest

FOLDER = Path(__file__).parents[1] / "conformance"
# Python reference modules were retired in favour of pure Rust crates; these frozen JSON fixtures remain the
# compatibility corpus verified by `cargo test`.
STATIC_CASES = (
    "config_cases.json",
    "theme_cases.json",
    "desktop_entries_cases.json",
    "switcher_cases.json",
)
FILES_MAKER = "make_files_cases.py"


@pytest.mark.parametrize("cases", STATIC_CASES)
def test_the_static_conformance_cases_are_non_empty_json(cases: str) -> None:
    path = FOLDER / cases
    assert path.is_file(), f"missing conformance fixture: {path}"
    payload = json.loads(path.read_text(encoding="utf-8"))
    assert payload, f"conformance fixture is empty: {cases}"


def test_only_expected_case_makers_remain() -> None:
    # File Explorer's cases come from Files under .NET: tests/integration/test_files_conformance_cases.py keeps them.
    assert [p.name for p in sorted(FOLDER.glob("make_*_cases.py"))] == [FILES_MAKER]
    for cases in STATIC_CASES:
        assert (FOLDER / cases).is_file()
