# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The comparison with other compositors and desktops reads its tools right and compares only equal work (#508)."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

import pytest

from benchmarks import bench_compare, claims
from benchmarks.screen_session import SessionError, middle

if TYPE_CHECKING:
    from pathlib import Path

VKMARK = """
    Window Size:    1920x1080 fullscreen
[vertex] duration=3.0: FPS: 2034 FrameTime: 0.492 ms
[desktop] <default>: FPS: 1210 FrameTime: 0.826 ms
                                   vkmark Score: 1622
"""


def _result(title: str, runs: list[dict[str, Any]], failures: tuple[str, ...] = ()) -> dict[str, Any]:
    made: dict[str, Any] = {"title": title, "version": "1.0", "runs": runs, "failures": list(failures)}
    return made | ({"summary": bench_compare.summary(runs)} if runs else {})


def _desktop(ready: float, memory: float) -> dict[str, Any]:
    return {
        "ready_ms": ready,
        "screen": "1920x1080@60.00",
        "memory": {"total_mib": memory, "graphics_mib": 30.0},
        "idle": {"cpu_pct": 0.4},
    }


def _report(results: dict[str, Any]) -> dict[str, Any]:
    about = {"measured_at_utc": "2027-01-02T05:00:00+00:00", "git_commit": "0123456789", "cpu": "A CPU", "gpu": "A GPU"}
    return {"desktops": {"provenance": about | {"kernel": "7.3", "runs": 3}, "results": results}}


def test_the_scores_of_both_programs_are_read() -> None:
    assert bench_compare._parse_scores(VKMARK, "vkmark Score") == {"vertex": 2034.0, "desktop": 1210.0, "score": 1622.0}


def test_frame_times_come_from_what_the_program_recorded(tmp_path: Path) -> None:
    frames = "\n".join(f"{1000 / ms:.0f},{ms}" for ms in [1.0] * 98 + [9.0] * 2)
    (tmp_path / "vkmark.csv").write_text(f"os,cpu\nLinux,A CPU\nfps,frametime\n{frames}\n", encoding="utf-8")
    found = bench_compare._parse_mangohud_csv(tmp_path)
    assert (found["frame_count"], found["frametime_p50_ms"], found["frametime_p99_ms"]) == (100.0, 1.0, 9.0)


def test_settings_name_the_screen_that_is_connected(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setattr(bench_compare, "_screen", lambda: "eDP-1")
    niri = next(c for c in bench_compare.COMPOSITORS if c.key == "niri")
    session = bench_compare._session(niri, "/usr/bin/niri", "somebody", tmp_path)
    assert 'output "eDP-1" {' in session.config


def test_the_summary_is_the_middle_of_all_runs() -> None:
    runs = [{"start_ms": middle([start]), "idle": {"cpu_pct": 0.1}, "screen": "x"} for start in (30.0, 10.0, 20.0)]
    found = bench_compare.summary(runs)
    assert found["start_ms"] == {"median": 20.0, "min": 10.0, "max": 30.0}
    assert found["idle.cpu_pct"]["median"] == 0.1
    assert "screen" not in found


def test_different_screen_modes_are_not_compared() -> None:
    small, large = {"runs": [{"screen": "1024x768@60.00"}]}, {"runs": [{"screen": "1920x1080@60.00"}]}
    bench_compare._same_screen({"a": large, "b": large, "broken": {"runs": []}})
    with pytest.raises(SessionError, match="different screen modes"):
        bench_compare._same_screen({"a": small, "b": large})


def test_the_table_shows_wins_losses_and_what_did_not_work() -> None:
    results = {
        "gnome": _result("GNOME", [_desktop(4000.0, 1200.0)]),
        "plasma": _result("KDE Plasma", [_desktop(2000.0, 900.0)]),
        "neodesk": _result("NeoDesk", [_desktop(3000.0, 700.0)]),
        "cosmic": _result("COSMIC", [], ("cosmic: the window was never shown",)),
    }
    table = claims.comparison_tables(_report(results)).splitlines()
    assert [line.split(" | ")[:3] for line in table[2:5]] == [
        ["| NeoDesk 1.0", "3.0", "**700**"],
        ["| GNOME 1.0", "4.0", "1,200"],
        ["| KDE Plasma 1.0", "**2.0**", "900"],
    ]
    assert "Not measured: COSMIC (cosmic: the window was never shown)." in table[-1]
