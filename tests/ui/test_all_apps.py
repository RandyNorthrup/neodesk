"""AC-ALL-1/2/3 in the real All applications overlay."""

from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.test_dock import app_env, run

pytestmark = pytest.mark.ui


def test_all_apps_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    assert run("all_apps_behaviour.py", tmp_path, app_env(tmp_path, xdg_env)) == [
        "grid lists every app by name: True",
        "search filters: True",
        "category chip filters: True",
        "menu entries: True",
        "favourite shows on the back only: True",
        "menu reflects the favourite: True",
        "pin updates the config and the dock: True",
        "menu reflects the pin: True",
        "star flips to favorites: True",
        "a refused uninstall says why and keeps the app: True",
        "uninstall removes the app: True",
        "system apps cannot be uninstalled: True",
        "open launches and closes: True",
    ]
