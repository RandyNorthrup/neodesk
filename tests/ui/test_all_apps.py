"""AC-ALL-1/2/3 in the real All applications overlay."""

from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.test_dock import app_env, run
from tests.ui.test_uikit import accessible_tree, unreachable

HERE = Path(__file__).parent

pytestmark = pytest.mark.ui


def test_all_apps_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).parents[2]
    env = app_env(tmp_path, xdg_env) | {"PYTHONPATH": f"{root / 'src'}:{root}"}  # the script imports tests.ui
    assert run("all_apps_behaviour.py", tmp_path, env) == [
        "grid lists every app by name: True",
        "tile names are light text on the glass: True",
        "GTK draws its own parts dark: True",
        "search filters: True",
        "category chip filters: True",
        "menu entries: True",
        "favourite shows on the back only: True",
        "menu reflects the favourite: True",
        "pin updates the config and the dock: True",
        "menu reflects the pin: True",
        "star flips to favorites: True",
        "the favourites side is laid out as the front: True",
        "typing keeps every letter in order: True",
        "the cursor stays after the last letter: True",
        "the typed search filters: True",
        "Esc closes it, the search focused: True",
        "opening again starts with an empty search: True",
        "opening again keeps the tiles and reads the packages once: True",
        "a refused uninstall says why and keeps the app: True",
        "uninstall removes the app: True",
        "system apps cannot be uninstalled: True",
        "an app installed while it shows appears: True",
        "open launches and closes: True",
    ]


def test_all_applications_is_named_and_reachable_by_keyboard(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """AC-A11Y-1: search, chips, tiles and the star have names and take keyboard focus."""
    root = Path(__file__).resolve().parents[2]
    extra = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    nodes = accessible_tree(HERE / "all_apps_a11y.py", tmp_path, extra=extra)
    assert any(n["name"] == "Show favorites" for n in nodes)
    assert unreachable(nodes) == []
