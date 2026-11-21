"""The native code's conformance cases still say what the Python reference does (regenerate them otherwise)."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

CASES = Path(__file__).parents[1] / "conformance"


@pytest.mark.parametrize(("name", "key"), [("config", "cases"), ("index", "score")])
def test_the_cases_match_the_reference(name: str, key: str) -> None:
    cases = CASES / f"{name}_cases.json"
    maker = CASES / f"make_{name}_cases.py"
    before = cases.read_text(encoding="utf-8")
    try:
        subprocess.run([sys.executable, str(maker)], check=True, capture_output=True, timeout=60)  # noqa: S603
        assert cases.read_text(encoding="utf-8") == before, f"run tests/conformance/{maker.name} and commit"
    finally:
        cases.write_text(before, encoding="utf-8")
    assert json.loads(before)[key], "there are cases"
