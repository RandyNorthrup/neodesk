"""The native code's conformance cases still say what the Python reference does (regenerate them otherwise)."""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

FOLDER = Path(__file__).parents[1] / "conformance"
SRC = Path(__file__).parents[2] / "src"
MAKERS = {
    "config_cases.json": "make_config_cases.py",
    "theme_cases.json": "make_theme_cases.py",
    "compositor_cases.json": "make_compositor_cases.py",
    "desktop_entries_cases.json": "make_desktop_entries_cases.py",
    "index_cases.json": "make_index_cases.py",
    "shell_cases.json": "make_shell_cases.py",
    "bar_cases.json": "make_bar_cases.py",
    "services_cases.json": "make_services_cases.py",
    "osd_cases.json": "make_osd_cases.py",
    "power_menu_cases.json": "make_power_menu_cases.py",
    "switcher_cases.json": "make_switcher_cases.py",
    "settings_connected_cases.json": "make_settings_connected_cases.py",
    "settings_system_cases.json": "make_settings_system_cases.py",
    "settings_personal_cases.json": "make_settings_personal_cases.py",
    "settings_window_cases.json": "make_settings_window_cases.py",
}
TIMEOUT_S = 120
FILES, FILES_MAKER = "files_", "make_files_cases.py"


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


def test_every_case_file_has_its_maker() -> None:
    # File Explorer's cases come from Files under .NET: tests/integration/test_files_conformance_cases.py keeps them.
    assert sorted(p.name for p in FOLDER.glob("*_cases.json") if not p.name.startswith(FILES)) == sorted(MAKERS)
    assert sorted(p.name for p in FOLDER.glob("make_*_cases.py") if p.name != FILES_MAKER) == sorted(MAKERS.values())
