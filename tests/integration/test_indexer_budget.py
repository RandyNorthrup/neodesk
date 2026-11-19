"""AC-INDEX-4: at 200 000 entries the indexer stays within 80 MB and is idle between filesystem events."""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.integration

ENTRIES = 200_000
FILES_PER_FOLDER = 100
RSS_BUDGET_MB = 80
IDLE_CPU_BUDGET_S = 0.05  # over 3 s of idling: effectively zero
BENCH = Path(__file__).parents[2] / "benchmarks" / "bench_indexer.py"


def make_tree(root: Path) -> None:
    folders = ENTRIES // (FILES_PER_FOLDER + 1)
    for i in range(folders):
        folder = root / f"group{i // 100}" / f"folder{i}"
        folder.mkdir(parents=True)
        for j in range(FILES_PER_FOLDER):
            os.close(os.open(folder / f"document-{j}.txt", os.O_CREAT | os.O_WRONLY, 0o644))


def test_memory_and_idle_cpu_budget(tmp_path: Path) -> None:
    tree = tmp_path / "tree"
    make_tree(tree)
    try:
        result = measure(tree, tmp_path)
    finally:
        shutil.rmtree(tree)  # 200 000 files would otherwise linger in pytest's kept temporary folders
    assert result["entries"] >= ENTRIES * 0.99
    assert result["peak_rss_mb"] <= RSS_BUDGET_MB, result
    assert result["idle_cpu_s"] <= IDLE_CPU_BUDGET_S, result


def measure(tree: Path, tmp_path: Path) -> dict[str, float]:
    proc = subprocess.run(  # noqa: S603 - our interpreter and our own benchmark script
        [sys.executable, str(BENCH), str(tree), str(tmp_path / "index.db")],
        capture_output=True,
        text=True,
        timeout=600,
        check=True,
    )
    result: dict[str, float] = json.loads(proc.stdout.strip().splitlines()[-1])
    return result
