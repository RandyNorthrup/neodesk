"""The indexer as a service: neodesk indexer serve/status/search/rebuild end to end, and Rebuild in Settings."""

import json
import os
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

import pytest

from neodesk import config, paths
from neodesk.settings import controls as c
from neodesk.settings.context import Desktop
from neodesk.settings.pages import privacy
from tests.settings_fakes import controls

pytestmark = pytest.mark.integration

START_TIMEOUT_S = 10.0


def neodesk(env: dict[str, str], *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - our interpreter running our own CLI
        [sys.executable, "-m", "neodesk", *args], env=env, capture_output=True, text=True, timeout=30, check=False
    )


def test_service_indexes_answers_and_rebuilds(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    env = dict(os.environ)
    (xdg_env.home / "Documents").mkdir()
    (xdg_env.home / "Documents" / "tax-return-2026.pdf").write_text("x")
    (xdg_env.home / "Private").mkdir()
    (xdg_env.home / "Private" / "tax-notes.txt").write_text("x")
    cfg = config.with_value(config.DEFAULT, "search", "excluded_folders", ("~/Private",))
    config.write(cfg, xdg_env.config_file)
    assert neodesk(env, "indexer", "search", "tax").returncode == 3, "no index yet: unavailable, not empty"
    log = (tmp_path / "indexer.log").open("w")
    service = subprocess.Popen([sys.executable, "-m", "neodesk", "indexer", "serve"], env=env, stdout=log, stderr=log)
    try:
        deadline = time.monotonic() + START_TIMEOUT_S
        while (result := neodesk(env, "indexer", "search", "tax")).returncode != 0:
            assert time.monotonic() < deadline, (tmp_path / "indexer.log").read_text()
            time.sleep(0.1)
        assert "Documents/tax-return-2026.pdf" in result.stdout
        assert "Private" not in result.stdout
        status = neodesk(env, "indexer", "status")
        assert status.returncode == 0
        counts = json.loads(status.stdout.replace("'", '"'))
        assert counts["files"] == 1, "the pdf; Private is excluded and .config is hidden"
        assert counts["folders"] == 1
        assert neodesk(env, "indexer", "rebuild").stdout.strip() == "rebuilding"
    finally:
        service.terminate()
        service.wait(timeout=10)
        log.close()
    assert service.returncode == 0
    assert neodesk(env, "indexer", "status").returncode == 3, "status reports a stopped service"
    assert "indexed" in (tmp_path / "indexer.log").read_text()


def search_until(env: dict[str, str], log: Path, done: Callable[[str], bool]) -> str:
    """What ``neodesk indexer search tax`` prints, once ``done`` accepts it (the index updates in the background)."""
    deadline = time.monotonic() + START_TIMEOUT_S
    while True:
        result = neodesk(env, "indexer", "search", "tax")
        if result.returncode == 0 and done(result.stdout):
            return result.stdout
        assert time.monotonic() < deadline, f"{result.stdout}\n{log.read_text()}"
        time.sleep(0.1)


def test_settings_rebuild_applies_the_folders_saved_since_the_start(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """AC-PRIVACY-2: a folder left out in Settings leaves the index on Rebuild; a bad config is refused, index kept."""
    env = dict(os.environ)
    (xdg_env.home / "Documents").mkdir()
    (xdg_env.home / "Documents" / "tax-return-2026.pdf").write_text("x")
    (xdg_env.home / "Private").mkdir()
    (xdg_env.home / "Private" / "tax-notes.txt").write_text("x")
    log_path = tmp_path / "indexer.log"
    log = log_path.open("w")
    service = subprocess.Popen([sys.executable, "-m", "neodesk", "indexer", "serve"], env=env, stdout=log, stderr=log)
    try:
        assert "Private/tax-notes.txt" in search_until(env, log_path, lambda out: "Documents/tax-return" in out)
        found = controls(privacy.Privacy(Desktop(xdg_env)).advanced())
        found["Leave a folder out"].set("~/Private")
        assert found["Rebuild the index"].run() == "The file index is being rebuilt"
        after = search_until(env, log_path, lambda out: "Private" not in out)
        assert "Documents/tax-return-2026.pdf" in after
        xdg_env.config_file.write_text("[search]\nnope = 1\n", encoding="utf-8")  # broken by hand meanwhile
        with pytest.raises(c.SettingError, match=r"the file index was not rebuilt: rebuild: .*unknown key"):
            found["Rebuild the index"].run()
        assert search_until(env, log_path, lambda _out: True) == after, "the index is left as it was"
    finally:
        service.terminate()
        service.wait(timeout=10)
        log.close()
    assert service.returncode == 0, log_path.read_text()


def test_expand_home(tmp_path: Path) -> None:
    assert config.expand_home("~", tmp_path) == tmp_path
    assert config.expand_home("~/Music", tmp_path) == tmp_path / "Music"
    assert config.expand_home("/srv/data", tmp_path) == Path("/srv/data")
    with pytest.raises(config.ConfigError, match="must be absolute"):
        config.expand_home("Music", tmp_path)
