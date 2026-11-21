"""Key-to-screen latency: the process start a command sends, and the host's per-surface figures."""

import os
import time
from pathlib import Path

from neodesk import ipc
from neodesk.ui import latency


def test_a_process_start_is_read_from_the_kernel(tmp_path: Path) -> None:
    ticks = os.sysconf("SC_CLK_TCK")
    (tmp_path / "42").mkdir()
    # the command name may hold spaces and parentheses: fields are counted after its closing parenthesis
    fields = ["S", *["0"] * 18, str(150 * ticks)]
    (tmp_path / "42" / "stat").write_text(f"42 (odd (name) x) {' '.join(fields)} 7 8\n", encoding="ascii")
    assert ipc.process_started(42, tmp_path) == 150.0
    assert ipc.process_started(43, tmp_path) is None
    (tmp_path / "44").mkdir()
    (tmp_path / "44" / "stat").write_text("44 (short) S 1\n", encoding="ascii")
    assert ipc.process_started(44, tmp_path) is None


def test_this_process_started_moments_ago_on_the_boot_clock() -> None:
    started = ipc.process_started()
    assert started is not None
    assert 0 <= time.clock_gettime(time.CLOCK_BOOTTIME) - started < 3600


def test_a_request_without_a_number_carries_no_start() -> None:
    assert latency.started_of({"started": 12.5}) == 12.5
    assert latency.started_of({"started": 12}) == 12.0
    assert latency.started_of({"started": True}) is None
    assert latency.started_of({"started": "12"}) is None
    assert latency.started_of({}) is None


def test_figures_per_surface_and_a_bounded_memory() -> None:
    kept = latency.Latency()
    for value in range(1, 101):
        kept.record("launcher", float(value))
    kept.record("dock", 20.0)
    stats = kept.stats()
    assert stats["launcher"] == {"count": 100, "median_ms": 51.0, "p95_ms": 96.0, "worst_ms": 100.0}
    assert stats["dock"] == {"count": 1, "median_ms": 20.0, "p95_ms": 20.0, "worst_ms": 20.0}
    for value in range(latency.SAMPLES_KEPT * 2):
        kept.record("osd", float(value))
    assert kept.stats()["osd"] == {
        "count": latency.SAMPLES_KEPT,
        "median_ms": 750.0,
        "p95_ms": 975.0,
        "worst_ms": 999.0,
    }, "the host keeps the latest 500 and never grows with use"
