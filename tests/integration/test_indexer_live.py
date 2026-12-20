# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-INDEX-1: creations, renames, moves and deletions show up in searches within one second.

Each scenario runs against both implementations (the Python reference and the native binary), started as the unit
starts them and read through the Python launcher's own query, so the native index is proven readable as it changes.
"""

import os
import shutil
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests import index_seed
from tests.idle import require_idle
from tests.integration.indexer_scenario import IMPLEMENTATIONS, Service, names
from tests.neodesk import paths
from tests.neodesk.config_write import write_config

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = pytest.mark.integration

UPDATE_BUDGET_S = 1.0
TAG = "Signature: 8a477f597d28d172789f06886806bc55"


@pytest.fixture(params=IMPLEMENTATIONS)
def live(request: pytest.FixtureRequest, xdg_env: paths.XdgDirs, tmp_path: Path) -> Iterator[Service]:
    home = xdg_env.home
    (home / "docs").mkdir()
    (home / "docs" / "plan.txt").write_text("x")
    write_config(xdg_env.config_file, {("search", "excluded_folders"): ["~/private"]})
    with Service(request.param, xdg_env, tmp_path / "indexer.log") as service:
        yield service
    assert service.returncode == 0, service.text()


def test_initial_scan_is_searchable(live: Service) -> None:
    assert names(live.db, "plan") == {"plan.txt"}


def test_create_rename_move_delete(live: Service) -> None:
    require_idle("a change searchable within its one second")
    home, db = live.dirs.home, live.db
    (home / "docs" / "budget.ods").write_text("x")
    live.wait_for(lambda: names(db, "budget") == {"budget.ods"}, UPDATE_BUDGET_S)
    (home / "docs" / "budget.ods").rename(home / "docs" / "forecast.ods")
    live.wait_for(lambda: names(db, "forecast") == {"forecast.ods"} and names(db, "budget") == set(), UPDATE_BUDGET_S)
    (home / "archive").mkdir()
    (home / "docs").rename(home / "archive" / "docs")
    live.wait_for(lambda: index_seed.paths(db, "plan") == {str(home / "archive/docs/plan.txt")}, UPDATE_BUDGET_S)
    shutil.rmtree(home / "archive")
    live.wait_for(lambda: names(db, "plan") == set() and names(db, "archive") == set(), UPDATE_BUDGET_S)


def test_new_folder_with_contents_and_late_build_marker(live: Service) -> None:
    home, db = live.dirs.home, live.db
    staging = home.parent / "staging"
    (staging / "proj" / "src").mkdir(parents=True)
    (staging / "proj" / "src" / "engine.rs").write_text("x")
    staging.joinpath("proj").rename(home / "proj")  # moved in with contents
    live.wait_for(lambda: names(db, "engine") == {"engine.rs"}, UPDATE_BUDGET_S)
    (home / "proj" / "src" / "CACHEDIR.TAG").write_text(TAG)
    live.wait_for(lambda: names(db, "engine") == set() and "src" in names(db, "src"), UPDATE_BUDGET_S)
    assert names(db, "cachedir") == set(), "the marker is inside build output too: a rescan does not list it"


def test_a_build_marker_in_the_indexed_folder_itself_hides_nothing(live: Service) -> None:
    """A root's own contents are always indexed (as a scan does); its marker used to empty the whole index."""
    home, db = live.dirs.home, live.db
    (home / "CACHEDIR.TAG").write_text(TAG)
    live.wait_for(lambda: names(db, "cachedir") == {"CACHEDIR.TAG"}, UPDATE_BUDGET_S)
    (home / "docs" / "budget.ods").write_text("x")
    live.wait_for(lambda: names(db, "budget") == {"budget.ods"}, UPDATE_BUDGET_S)
    assert names(db, "plan") == {"plan.txt"}


def test_hidden_and_excluded_paths_never_appear(live: Service) -> None:
    home, db = live.dirs.home, live.db
    (home / "private").mkdir()
    (home / "private" / "secret-plan.txt").write_text("x")
    (home / ".cache-plan").write_text("x")
    (home / "visible-plan.txt").write_text("x")
    live.wait_for(lambda: "visible-plan.txt" in names(db, "plan"), UPDATE_BUDGET_S)
    assert names(db, "plan") == {"plan.txt", "visible-plan.txt"}
    status = live.call("status")
    assert isinstance(status, dict)
    assert status["files"] == 2


def test_names_that_are_not_utf8_are_left_out_and_the_rest_still_lands(live: Service) -> None:
    """A name that is not UTF-8 cannot be stored as text; it used to make the reference drop the whole batch."""
    home, db = live.dirs.home, live.db
    bad = os.fsencode(home / "docs") + b"/bad-\xff-plan.txt"
    os.close(os.open(bad, os.O_CREAT | os.O_WRONLY, 0o600))
    (home / "docs" / "good-plan.txt").write_text("x")
    Path(os.fsdecode(bad)).unlink()
    live.wait_for(lambda: names(db, "plan") == {"plan.txt", "good-plan.txt"}, UPDATE_BUDGET_S)
