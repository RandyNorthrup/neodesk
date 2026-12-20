# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Unit tests verifying that ``benchmarks/bench_os.py`` enforces every OS performance budget."""

from __future__ import annotations

from benchmarks import bench_os


def _healthy_results(gamemode_p95_us: float = 50.0, compat_caps_p50_ms: float = 8.0) -> dict[str, object]:
    return {
        "cli": {
            "version_ms": {"p50": 4.0},
            "config_check_ms": {"p50": 8.0},
            "compat_caps_ms": {"p50": compat_caps_p50_ms},
            "compat_recipes_ms": {"p50": 8.0},
            "compat_systems_ms": {"p50": 8.0},
            "compat_firmware_ms": {"p50": 8.0},
            "theme_list_ms": {"p50": 8.0},
        },
        "indexer": {"status_ms": {"p50": 9.0}},
        "compositor": {
            "startup_ms": 10.0,
            "ping_us": {"p95": 60.0},
            "workspace_switch_us": {"p95": 65.0},
            "gamemode_toggle_us": {"p95": gamemode_p95_us},
            "reload_config_us": {"p95": 650.0},
            "idle_cpu_pct": 0.0,
            "peak_rss_mb": 10.0,
        },
        "compat": {"pe_inspect_ms": {"p50": 8.0}, "rom_inspect_ms": {"p50": 8.0}},
        "installer": {"plan_json_ms": {"p50": 64.0}},
        "explorer": {"sort_10k_ms": 15.0},
    }


def test_os_benchmark_budgets_pass_within_limits_and_flag_regressions() -> None:
    """Healthy figures produce zero violations; any regressed metric is reported."""
    assert bench_os.check_budgets(_healthy_results()) == []

    violations = bench_os.check_budgets(_healthy_results(gamemode_p95_us=999.0, compat_caps_p50_ms=64.4))
    assert any("comp_ipc_gamemode_toggle_p95_us" in v for v in violations)
    assert any("cli_compat_caps_p50_ms" in v for v in violations)
