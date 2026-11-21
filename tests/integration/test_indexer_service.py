"""The indexer as a service: neodesk indexer serve/status/search/rebuild end to end, and Rebuild in Settings.

Every behaviour runs against both implementations, the Python reference and the native binary (through the native
``neodesk`` command, which starts ``neodesk-indexer`` as the unit does); each is asked through its own command.
"""

import json
import os
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from neodesk import config, paths
from neodesk.settings import controls as c
from neodesk.settings.context import Desktop
from neodesk.settings.pages import privacy
from tests.integration.indexer_scenario import IMPLEMENTATIONS, START_TIMEOUT_S, Service, cli, names
from tests.settings_fakes import controls

if TYPE_CHECKING:
    from collections.abc import Callable

pytestmark = pytest.mark.integration

CORRUPT_LOG = "the index was corrupt; it was moved aside and is being rebuilt"


def tax_files(home: Path) -> None:
    (home / "Documents").mkdir()
    (home / "Documents" / "tax-return-2026.pdf").write_text("x")
    (home / "Private").mkdir()
    (home / "Private" / "tax-notes.txt").write_text("x")


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_service_indexes_answers_and_rebuilds(implementation: str, xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    tax_files(xdg_env.home)
    cfg = config.with_value(config.DEFAULT, "search", "excluded_folders", ("~/Private",))
    config.write(cfg, xdg_env.config_file)
    assert cli(implementation, "indexer", "search", "tax").returncode == 3, "no index yet: unavailable, not empty"
    with Service(implementation, xdg_env, tmp_path / "indexer.log") as service:
        result = cli(implementation, "indexer", "search", "tax")
        assert result.returncode == 0
        assert "Documents/tax-return-2026.pdf" in result.stdout
        assert "Private" not in result.stdout
        status = cli(implementation, "indexer", "status")
        assert status.returncode == 0
        counts = json.loads(status.stdout.replace("'", '"'))
        assert counts["files"] == 1, "the pdf; Private is excluded and .config is hidden"
        assert counts["folders"] == 1
        assert counts["watched"] == 2, "the home folder and Documents"
        assert cli(implementation, "indexer", "rebuild").stdout.strip() == "rebuilding"
    assert service.returncode == 0, service.text()
    assert cli(implementation, "indexer", "status").returncode == 3, "status reports a stopped service"
    assert "indexed" in service.text()
    assert not xdg_env.socket("indexer").exists(), "the socket goes with the service"


def search_until(implementation: str, service: Service, done: Callable[[str], bool]) -> str:
    """What ``neodesk indexer search tax`` prints, once ``done`` accepts it (the index updates in the background)."""
    found: list[str] = []

    def accepted() -> bool:
        result = cli(implementation, "indexer", "search", "tax")
        found[:] = [result.stdout]
        return result.returncode == 0 and done(result.stdout)

    service.wait_for(accepted, START_TIMEOUT_S)
    return found[0]


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_settings_rebuild_applies_the_folders_saved_since_the_start(
    implementation: str, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    """AC-PRIVACY-2: a folder left out in Settings leaves the index on Rebuild; a bad config is refused, index kept."""
    tax_files(xdg_env.home)
    with Service(implementation, xdg_env, tmp_path / "indexer.log") as service:
        first = search_until(implementation, service, lambda out: "Documents/tax-return" in out)
        assert "Private/tax-notes.txt" in first
        found = controls(privacy.Privacy(Desktop(xdg_env)).advanced())
        found["Leave a folder out"].set("~/Private")
        assert found["Rebuild the index"].run() == "The file index is being rebuilt"
        after = search_until(implementation, service, lambda out: "Private" not in out)
        assert "Documents/tax-return-2026.pdf" in after
        xdg_env.config_file.write_text("[search]\nnope = 1\n", encoding="utf-8")  # broken by hand meanwhile
        with pytest.raises(c.SettingError, match=r"the file index was not rebuilt: rebuild: .*unknown key"):
            found["Rebuild the index"].run()
        refused = cli(implementation, "indexer", "rebuild")
        assert (refused.returncode, refused.stdout) == (1, "")
        assert refused.stderr.startswith("neodesk: rebuild: "), "the command reports the refusal, not a traceback"
        assert "unknown key" in refused.stderr
        assert search_until(implementation, service, lambda _out: True) == after, "the index is left as it was"
    assert service.returncode == 0, service.text()


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_corrupt_index_is_moved_aside_and_rebuilt(
    implementation: str, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    tax_files(xdg_env.home)
    xdg_env.cache_dir.mkdir(parents=True)
    (xdg_env.cache_dir / "file-index.db").write_bytes(b"this is not an SQLite database, whatever it once was" * 20)
    (xdg_env.cache_dir / "file-index.db-wal").write_bytes(b"neither is this")
    with Service(implementation, xdg_env, tmp_path / "indexer.log") as service:
        assert names(service.db, "tax") == {"tax-return-2026.pdf", "tax-notes.txt"}
        assert CORRUPT_LOG in service.text()
        kept = {p.name for p in xdg_env.cache_dir.iterdir() if p.name.endswith(".corrupt")}
        assert kept == {"file-index.db.corrupt", "file-index.db-wal.corrupt", "file-index.db-shm.corrupt"}
        assert (xdg_env.cache_dir / "file-index.db-wal.corrupt").read_bytes() == b"neither is this", "kept whole"
    assert service.returncode == 0, service.text()
    with Service(implementation, xdg_env, tmp_path / "again.log") as again:
        assert CORRUPT_LOG not in again.text(), "a healthy index is kept"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_missing_index_is_built(implementation: str, xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    tax_files(xdg_env.home)
    with Service(implementation, xdg_env, tmp_path / "indexer.log") as service:
        assert names(service.db, "tax") == {"tax-return-2026.pdf", "tax-notes.txt"}
        assert CORRUPT_LOG not in service.text()
    service.db.unlink()
    with Service(implementation, xdg_env, tmp_path / "again.log") as again:
        assert names(again.db, "tax") == {"tax-return-2026.pdf", "tax-notes.txt"}


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_name_that_is_not_utf8_does_not_stop_the_scan(
    implementation: str, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    """One such file anywhere used to leave the reference's index "building" for good."""
    tax_files(xdg_env.home)
    os.close(os.open(os.fsencode(xdg_env.home / "Documents") + b"/tax-\xff.txt", os.O_CREAT | os.O_WRONLY, 0o644))
    with Service(implementation, xdg_env, tmp_path / "indexer.log") as service:
        assert names(service.db, "tax") == {"tax-return-2026.pdf", "tax-notes.txt"}


def test_expand_home(tmp_path: Path) -> None:
    assert config.expand_home("~", tmp_path) == tmp_path
    assert config.expand_home("~/Music", tmp_path) == tmp_path / "Music"
    assert config.expand_home("/srv/data", tmp_path) == Path("/srv/data")
    with pytest.raises(config.ConfigError, match="must be absolute"):
        config.expand_home("Music", tmp_path)
