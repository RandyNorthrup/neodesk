"""AC-NETWORK-1 (the password prompt): the agent prompt asks one thing at a time, answers once, and is fully named."""

from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.test_dock import app_env, run
from tests.ui.test_uikit import accessible_tree

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
ROOT = HERE.parents[1]
PYTHONPATH = f"{ROOT / 'src'}:{ROOT}"  # the package under test, not an installed copy


def test_prompt_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    lines = run("prompt_behaviour.py", tmp_path, app_env(tmp_path, xdg_env) | {"PYTHONPATH": PYTHONPATH})
    assert [line for line in lines if not line.endswith("True")] == []
    assert len(lines) == 14


def test_every_prompt_control_is_named(xdg_env: paths.XdgDirs, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for key, value in app_env(tmp_path, xdg_env).items():
        monkeypatch.setenv(key, value)
    monkeypatch.setenv("PYTHONPATH", PYTHONPATH)
    nodes = accessible_tree(HERE / "prompt_show.py", tmp_path)
    interactive = [n for n in nodes if n["interactive"] and n["showing"]]
    assert {"User name", "Password", "Save password", "Cancel", "Connect"} <= {n["name"] for n in interactive}
    assert "password text" in {n["role"] for n in interactive}, "secret fields are checked too"
    assert [n for n in interactive if not n["name"]] == []
