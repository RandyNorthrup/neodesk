"""The native core's conformance cases still say what the Python reference does (regenerate them otherwise)."""

import json
import subprocess
import sys
from pathlib import Path

CASES = Path(__file__).parents[1] / "conformance" / "config_cases.json"
MAKER = CASES.with_name("make_config_cases.py")


def test_the_config_cases_match_the_reference() -> None:
    before = CASES.read_text(encoding="utf-8")
    try:
        subprocess.run([sys.executable, str(MAKER)], check=True, capture_output=True, timeout=60)  # noqa: S603
        assert CASES.read_text(encoding="utf-8") == before, "run tests/conformance/make_config_cases.py and commit"
    finally:
        CASES.write_text(before, encoding="utf-8")
    assert json.loads(before)["cases"], "there are cases"
