"""The conformance cases for remaining Python reference modules still match them (regenerate otherwise)."""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

FOLDER = Path(__file__).parents[1] / "conformance"
SRC = Path(__file__).parents[2] / "src"
# Makers kept for modules still present in Python; retired Python subsystems' *_cases.json stay as static Rust fixtures.
MAKERS = {
    "config_cases.json": "make_config_cases.py",
    "theme_cases.json": "make_theme_cases.py",
    "desktop_entries_cases.json": "make_desktop_entries_cases.py",
    "switcher_cases.json": "make_switcher_cases.py",
}
TIMEOUT_S = 120
FILES_MAKER = "make_files_cases.py"


@pytest.mark.parametrize(("cases", "maker"), MAKERS.items())
def test_the_cases_match_the_reference(cases: str, maker: str) -> None:
    path = FOLDER / cases
    before = path.read_text(encoding="utf-8")
    try:
        subprocess.run(  # noqa: S603 - this interpreter running the repository's own script
            [sys.executable, str(FOLDER / maker)],
            check=True,
            capture_output=True,
            timeout=TIMEOUT_S,
            # this checkout's reference, not the one an environment shared between checkouts has installed
            env=os.environ | {"PYTHONPATH": os.pathsep.join(filter(None, [str(SRC), os.environ.get("PYTHONPATH")]))},
        )
        assert path.read_text(encoding="utf-8") == before, f"run tests/conformance/{maker} and commit"
    finally:
        path.write_text(before, encoding="utf-8")
    assert json.loads(before), "there are cases"


def test_every_maker_has_its_case_file() -> None:
    # File Explorer's cases come from Files under .NET: tests/integration/test_files_conformance_cases.py keeps them.
    assert sorted(p.name for p in FOLDER.glob("make_*_cases.py") if p.name != FILES_MAKER) == sorted(MAKERS.values())
    for cases in MAKERS:
        assert (FOLDER / cases).is_file()
