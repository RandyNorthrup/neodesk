"""AC-INDEX-4: at 200 000 entries the indexer stays within 80 MB and is idle between filesystem events.

Measured for the Python indexer in its own process (the reference figure), and for both implementations run as the
service (``neodesk indexer serve``), which also gives the time a new file takes to be searchable (AC-INDEX-1).
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests.idle import require_idle
from tests.integration.indexer_scenario import environment, serve_command

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = pytest.mark.integration

ENTRIES = 200_000
FILES_PER_FOLDER = 100
RSS_BUDGET_MB = 80
IDLE_CPU_BUDGET_S = 0.05  # over 3 s of idling: effectively zero
UPDATE_BUDGET_S = 1.0
BENCH = Path(__file__).parents[2] / "benchmarks" / "bench_indexer.py"


def make_tree(root: Path) -> None:
    folders = ENTRIES // (FILES_PER_FOLDER + 1)
    for i in range(folders):
        folder = root / f"group{i // 100}" / f"folder{i}"
        folder.mkdir(parents=True)
        for j in range(FILES_PER_FOLDER):
            os.close(os.open(folder / f"document-{j}.txt", os.O_CREAT | os.O_WRONLY, 0o644))


@pytest.fixture(scope="module")
def tree(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Path]:
    root = tmp_path_factory.mktemp("budget") / "tree"
    make_tree(root)
    yield root
    shutil.rmtree(root)  # 200 000 files would otherwise linger in pytest's kept temporary folders


@pytest.mark.parametrize("subject", ["python-in-process", "python", "native"])
def test_memory_and_idle_cpu_budget(subject: str, tree: Path, tmp_path: Path) -> None:
    require_idle("the indexer's idle CPU and update time")
    command = [] if subject == "python-in-process" else ["--command", *serve_command(subject)]
    result = measure(tree, tmp_path, command)
    print(f"{subject}: {result}")  # noqa: T201 - the figures, for the record (pytest -s)
    assert result["entries"] >= ENTRIES * 0.99
    assert result["peak_rss_mb"] <= RSS_BUDGET_MB, result
    assert result["idle_cpu_s"] <= IDLE_CPU_BUDGET_S, result
    assert result.get("update_s", 0.0) <= UPDATE_BUDGET_S, result


def measure(tree: Path, tmp_path: Path, command: list[str]) -> dict[str, float]:
    proc = subprocess.run(  # noqa: S603 - our interpreter and our own benchmark script
        [sys.executable, str(BENCH), str(tree), str(tmp_path / "index.db"), *command],
        env=environment(),
        capture_output=True,
        text=True,
        timeout=600,
        check=True,
    )
    result: dict[str, float] = json.loads(proc.stdout.strip().splitlines()[-1])
    return result
