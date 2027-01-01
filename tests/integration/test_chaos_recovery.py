# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Automated chaos recovery drills for NeoDesk core daemons (AC-CHAOS-1).

Exercises real native binaries (``neodesk-comp``, ``neodesk-shell``, ``neodesk-bar``,
``neodesk-indexer``, ``neodesk``) inside an isolated temporary Wayland/D-Bus session:

1. Corrupt ``config.toml`` resilience (no panic; shell starts on safe defaults and answers ``ping``).
2. ``SIGKILL`` crash & clean restart recovery of ``neodesk-shell``, ``neodesk-bar``, and ``neodesk-indexer``.
3. Session D-Bus loss resilience (compositor stays responsive with zero crash; shell recovers on bus restart).
4. Rapid compositor workspace/monitor IPC resilience under stress.

When invoked directly (``python tests/integration/test_chaos_recovery.py --write-report``),
records structured provenance-stamped results to ``reports/chaos-recovery.json``.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import platform
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import pytest

from tests.integration.headless_session import HeadlessSession, binary, comp_ipc, wait_command

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "reports" / "chaos-recovery.json"


def _drill_corrupt_config(neodesk: str, shell_bin: str) -> dict[str, Any]:
    started = time.monotonic()
    with HeadlessSession() as sess:
        cfg_file = sess.cfg / "neodesk" / "config.toml"
        cfg_file.write_text("[appearance\nbroken = !!!\n", encoding="utf-8")
        check = subprocess.run(  # noqa: S603 - fixed local neodesk binary
            [neodesk, "config", "check"], env=sess.env, capture_output=True, text=True, check=False, timeout=5
        )
        assert check.returncode != 0, "corrupt config must be rejected by `neodesk config check`"
        shell = sess.spawn([shell_bin])
        ok, out = wait_command([neodesk, "ping"], sess.env, timeout_s=12.0)
        assert ok, f"neodesk-shell failed to boot on corrupt config: {out}"
        assert shell.poll() is None
    return {
        "drill": "corrupt_config_recovery",
        "ok": True,
        "seconds": round(time.monotonic() - started, 2),
        "detail": "config check rejected malformed TOML; neodesk-shell fell back cleanly and answered ping",
    }


def _drill_sigkill_restart(neodesk: str, shell_bin: str, bar_bin: str, indexer_bin: str) -> dict[str, Any]:
    started = time.monotonic()
    with HeadlessSession(initial_config="[bar]\nenabled = true\n") as sess:
        shell = sess.spawn([shell_bin], tag="shell1")
        bar = sess.spawn([bar_bin], tag="bar1")
        indexer = sess.spawn([indexer_bin, "serve"], tag="indexer1")
        assert wait_command([neodesk, "ping"], sess.env, timeout_s=12.0)[0]
        assert wait_command([neodesk, "indexer", "status"], sess.env, timeout_s=10.0)[0]
        time.sleep(0.5)
        assert bar.poll() is None, f"neodesk-bar exited prematurely ({bar.poll()}): {sess.read_log('bar1')}"

        for victim in (shell, bar, indexer):
            os.kill(victim.pid, signal.SIGKILL)
            victim.wait(timeout=5.0)

        shell2 = sess.spawn([shell_bin], tag="shell2")
        bar2 = sess.spawn([bar_bin], tag="bar2")
        indexer2 = sess.spawn([indexer_bin, "serve"], tag="indexer2")
        ok_ping, out_ping = wait_command([neodesk, "ping"], sess.env, timeout_s=12.0)
        ok_idx, out_idx = wait_command([neodesk, "indexer", "status"], sess.env, timeout_s=10.0)
        time.sleep(0.5)
        assert ok_ping, f"shell failed to recover after SIGKILL: {out_ping} | {sess.read_log('shell2')}"
        assert ok_idx, f"indexer failed to recover after SIGKILL: {out_idx} | {sess.read_log('indexer2')}"
        assert shell2.poll() is None, f"shell2 exited ({shell2.poll()}): {sess.read_log('shell2')}"
        assert bar2.poll() is None, f"bar2 exited ({bar2.poll()}): {sess.read_log('bar2')}"
        assert indexer2.poll() is None, f"indexer2 exited ({indexer2.poll()}): {sess.read_log('indexer2')}"
    return {
        "drill": "daemon_sigkill_restart_recovery",
        "ok": True,
        "seconds": round(time.monotonic() - started, 2),
        "detail": "SIGKILL on shell, bar, and indexer left zero stale socket blockers; all 3 recovered",
    }


def _drill_dbus_loss(neodesk: str, shell_bin: str) -> dict[str, Any]:
    started = time.monotonic()
    with HeadlessSession() as sess:
        shell = sess.spawn([shell_bin], tag="shell")
        assert wait_command([neodesk, "ping"], sess.env, timeout_s=12.0)[0]
        assert sess.dbus_proc is not None
        os.kill(sess.dbus_proc.pid, signal.SIGKILL)
        sess.dbus_proc.wait(timeout=5.0)
        time.sleep(0.5)
        assert sess.comp_proc is not None
        assert sess.comp_proc.poll() is None, "compositor died on D-Bus loss"
        resp = comp_ipc(sess.comp_sock, {"cmd": "monitors"})
        assert resp.get("status") == "monitors", f"compositor IPC failed after D-Bus loss: {resp}"
        assert len(resp.get("monitors", [])) >= 1
        ended = shell.wait(timeout=10.0)
        assert ended == 0, f"the shell did not end cleanly without its bus ({ended}): {sess.read_log('shell')}"
        (sess.rt / "bus").unlink(missing_ok=True)
        sess.start_dbus()
        shell2 = sess.spawn([shell_bin])
        ok_ping, out_ping = wait_command([neodesk, "ping"], sess.env, timeout_s=12.0)
        assert ok_ping, f"shell failed to reconnect after D-Bus restart: {out_ping}"
        assert shell2.poll() is None
    return {
        "drill": "dbus_loss_and_recovery",
        "ok": True,
        "seconds": round(time.monotonic() - started, 2),
        "detail": "compositor survived D-Bus SIGKILL with intact IPC; shell ended cleanly and recovered on bus restart",
    }


def _drill_workspace_ipc_churn() -> dict[str, Any]:
    started = time.monotonic()
    with HeadlessSession() as sess:
        for ws in ("1", "2", "3", "4", "2", "1"):
            resp = comp_ipc(sess.comp_sock, {"cmd": "switch_workspace", "workspace": ws})
            assert resp.get("status") == "ok", f"workspace switch {ws} failed: {resp}"
        monitors = comp_ipc(sess.comp_sock, {"cmd": "monitors"})
        workspaces = comp_ipc(sess.comp_sock, {"cmd": "workspaces"})
        assert monitors.get("status") == "monitors"
        assert workspaces.get("status") == "workspaces"
        assert sess.comp_proc is not None
        assert sess.comp_proc.poll() is None
    return {
        "drill": "compositor_workspace_ipc_churn",
        "ok": True,
        "seconds": round(time.monotonic() - started, 2),
        "detail": "rapid workspace switching and monitor/workspace queries completed with zero errors",
    }


def run_chaos_drills() -> list[dict[str, Any]]:
    """Execute all 4 automated chaos drills and return structured results."""
    neodesk = binary("neodesk")
    shell_bin = binary("neodesk-shell")
    bar_bin = binary("neodesk-bar")
    indexer_bin = binary("neodesk-indexer")
    return [
        _drill_corrupt_config(neodesk, shell_bin),
        _drill_sigkill_restart(neodesk, shell_bin, bar_bin, indexer_bin),
        _drill_dbus_loss(neodesk, shell_bin),
        _drill_workspace_ipc_churn(),
    ]


@pytest.mark.integration
def test_chaos_recovery_drills() -> None:
    """All automated NeoDesk chaos recovery drills pass inside an isolated session."""
    results = run_chaos_drills()
    assert len(results) == 4
    assert all(r["ok"] for r in results)


def _cli() -> int:
    parser = argparse.ArgumentParser(description="Run NeoDesk chaos recovery drills.")
    parser.add_argument("--write-report", action="store_true", help="Write results to reports/chaos-recovery.json")
    args = parser.parse_args()
    results = run_chaos_drills()
    payload = {
        "generated_at": dt.datetime.now(dt.UTC).isoformat(),
        "host": platform.machine(),
        "kernel": platform.release(),
        "passed": sum(1 for r in results if r["ok"]),
        "total": len(results),
        "drills": results,
    }
    if args.write_report:
        REPORT.parent.mkdir(parents=True, exist_ok=True)
        REPORT.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    sys.stdout.write(json.dumps(payload, indent=2) + "\n")
    return 0 if payload["passed"] == payload["total"] else 1


if __name__ == "__main__":
    sys.exit(_cli())
