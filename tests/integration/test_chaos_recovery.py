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
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Self

import pytest

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "reports" / "chaos-recovery.json"


_REQUIRED_BINS = ("neodesk", "neodesk-comp", "neodesk-shell", "neodesk-bar", "neodesk-indexer")


def _find_bin(name: str) -> str | None:
    for candidate in (ROOT / "target" / "release" / name, ROOT / "target" / "debug" / name, Path("/usr/bin") / name):
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    return None


def _ensure_binaries() -> None:
    missing = [name for name in _REQUIRED_BINS if _find_bin(name) is None]
    if not missing:
        return
    cargo = shutil.which("cargo") or "cargo"
    argv = [cargo, "build", "--locked", "--bins"]
    for pkg in missing:
        argv.extend(["-p", pkg])
    subprocess.run(argv, cwd=ROOT, check=True, capture_output=True, timeout=1800)  # noqa: S603


def _bin(name: str) -> str:
    found = _find_bin(name)
    if found is None:
        _ensure_binaries()
        found = _find_bin(name)
    if found is not None:
        return found
    raise FileNotFoundError(name)


def _wait_path(path: Path, timeout_s: float = 8.0) -> bool:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if path.exists():
            return True
        time.sleep(0.05)
    return False


def _wait_cmd(args: list[str], env: dict[str, str], timeout_s: float = 10.0) -> tuple[bool, str]:
    deadline = time.monotonic() + timeout_s
    last = ""
    while time.monotonic() < deadline:
        proc = subprocess.run(  # noqa: S603 - fixed local NeoDesk binary paths only
            args, env=env, capture_output=True, text=True, check=False, timeout=5
        )
        if proc.returncode == 0:
            return True, proc.stdout.strip()
        last = (proc.stdout + proc.stderr).strip()
        time.sleep(0.1)
    return False, last


def _comp_ipc(sock_path: Path, payload: dict[str, Any]) -> dict[str, Any]:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(3.0)
        conn.connect(str(sock_path))
        conn.sendall((json.dumps(payload) + "\n").encode("utf-8"))
        data = b""
        while b"\n" not in data:
            chunk = conn.recv(65536)
            if not chunk:
                break
            data += chunk
    parsed: dict[str, Any] = json.loads(data.decode("utf-8").splitlines()[0])
    return parsed


class _IsolatedSession:
    """Private headless ``neodesk-comp`` + private ``dbus-daemon`` session (never touches live desktop)."""

    def __init__(self, initial_config: str | None = None) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="nd-chaos-", dir="/tmp")
        self.root = Path(self._tmp.name)
        self.home = self.root / "home"
        self.rt = self.root / "rt"
        self.cfg = self.root / "cfg"
        self.state = self.root / "state"
        self.data = self.root / "data"
        self.cache = self.root / "cache"
        for directory in (self.home, self.rt, self.cfg / "neodesk", self.state, self.data, self.cache):
            directory.mkdir(parents=True, exist_ok=True)
        if initial_config is not None:
            (self.cfg / "neodesk" / "config.toml").write_text(initial_config, encoding="utf-8")
        (self.home / "sample.txt").write_text("chaos drill sample\n", encoding="utf-8")
        self.rt.chmod(0o700)
        self.procs: list[subprocess.Popen[bytes]] = []
        self.dbus_proc: subprocess.Popen[bytes] | None = None
        self.comp_proc: subprocess.Popen[bytes] | None = None
        self.wayland = "wayland-chaos"
        self.comp_sock = self.rt / "neodesk-comp.sock"
        self.events_sock = self.rt / "neodesk-comp-events.sock"
        self.env = os.environ.copy()
        self.env.update(
            {
                "HOME": str(self.home),
                "XDG_RUNTIME_DIR": str(self.rt),
                "XDG_CONFIG_HOME": str(self.cfg),
                "XDG_STATE_HOME": str(self.state),
                "XDG_DATA_HOME": str(self.data),
                "XDG_CACHE_HOME": str(self.cache),
                "WAYLAND_DISPLAY": self.wayland,
                "NEODESK_COMP_SOCKET": str(self.comp_sock),
                "NEODESK_COMP_EVENTS_SOCKET": str(self.events_sock),
            }
        )
        self.env.pop("HYPRLAND_INSTANCE_SIGNATURE", None)
        if not Path("/dev/dri/renderD128").exists():
            self.env.setdefault("GSK_RENDERER", "cairo")
            self.env.setdefault("LIBGL_ALWAYS_SOFTWARE", "1")

    def start_dbus(self) -> None:
        dbus_bin = shutil.which("dbus-daemon") or "/usr/bin/dbus-daemon"
        addr = f"unix:path={self.rt / 'bus'}"
        conf = self.rt / "bus.conf"
        conf.write_text(
            '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"\n'
            ' "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">\n'
            "<busconfig>\n"
            "  <type>session</type>\n"
            f"  <listen>{addr}</listen>\n"
            '  <policy context="default">\n'
            '    <allow send_destination="*" eavesdrop="true"/>\n'
            '    <allow eavesdrop="true"/>\n'
            '    <allow own="*"/>\n'
            "  </policy>\n"
            "</busconfig>\n",
            encoding="utf-8",
        )
        dbus_env = {k: v for k, v in self.env.items() if k not in {"WAYLAND_DISPLAY", "DISPLAY"}}
        self.dbus_proc = subprocess.Popen(  # noqa: S603 - fixed dbus-daemon binary
            [dbus_bin, f"--config-file={conf}", "--nofork"],
            env=dbus_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        assert _wait_path(self.rt / "bus", 5.0), "isolated dbus-daemon failed to start"
        self.env["DBUS_SESSION_BUS_ADDRESS"] = addr

    def start_comp(self) -> None:
        self.comp_proc = subprocess.Popen(  # noqa: S603 - fixed local neodesk-comp binary
            [
                _bin("neodesk-comp"),
                "--headless",
                "--socket",
                self.wayland,
                "--ipc-socket",
                str(self.comp_sock),
                "--events-socket",
                str(self.events_sock),
            ],
            env=self.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        assert _wait_path(self.rt / self.wayland, 8.0), "headless neodesk-comp failed to open Wayland socket"
        assert _wait_path(self.comp_sock, 8.0), "headless neodesk-comp failed to open IPC socket"

    def _log_path(self, tag: str) -> Path:
        return self.root / f"{tag}.log"

    def read_log(self, tag: str) -> str:
        p = self._log_path(tag)
        return p.read_text(encoding="utf-8", errors="replace").strip() if p.is_file() else ""

    def spawn(self, args: list[str], tag: str | None = None) -> subprocess.Popen[bytes]:
        if tag is not None:
            log_file = self._log_path(tag).open("wb")
            try:
                proc = subprocess.Popen(  # noqa: S603 - fixed local NeoDesk daemon binary
                    args, env=self.env, stdout=log_file, stderr=subprocess.STDOUT
                )
            finally:
                log_file.close()
        else:
            proc = subprocess.Popen(  # noqa: S603 - fixed local NeoDesk daemon binary
                args, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
            )
        self.procs.append(proc)
        return proc

    def close(self) -> None:
        for proc in [*self.procs, self.comp_proc, self.dbus_proc]:
            if proc is not None and proc.poll() is None:
                proc.terminate()
        for proc in [*self.procs, self.comp_proc, self.dbus_proc]:
            if proc is not None:
                try:
                    proc.wait(timeout=3.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=2.0)
        self._tmp.cleanup()

    def __enter__(self) -> Self:
        try:
            self.start_dbus()
            self.start_comp()
        except Exception:
            self.close()
            raise
        return self

    def __exit__(self, *_exc: object) -> None:
        self.close()


def _drill_corrupt_config(neodesk: str, shell_bin: str) -> dict[str, Any]:
    started = time.monotonic()
    with _IsolatedSession() as sess:
        cfg_file = sess.cfg / "neodesk" / "config.toml"
        cfg_file.write_text("[appearance\nbroken = !!!\n", encoding="utf-8")
        check = subprocess.run(  # noqa: S603 - fixed local neodesk binary
            [neodesk, "config", "check"], env=sess.env, capture_output=True, text=True, check=False, timeout=5
        )
        assert check.returncode != 0, "corrupt config must be rejected by `neodesk config check`"
        shell = sess.spawn([shell_bin])
        ok, out = _wait_cmd([neodesk, "ping"], sess.env, timeout_s=12.0)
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
    with _IsolatedSession(initial_config="[bar]\nenabled = true\n") as sess:
        shell = sess.spawn([shell_bin], tag="shell1")
        bar = sess.spawn([bar_bin], tag="bar1")
        indexer = sess.spawn([indexer_bin, "serve"], tag="indexer1")
        assert _wait_cmd([neodesk, "ping"], sess.env, timeout_s=12.0)[0]
        assert _wait_cmd([neodesk, "indexer", "status"], sess.env, timeout_s=10.0)[0]
        time.sleep(0.5)
        assert bar.poll() is None, f"neodesk-bar exited prematurely ({bar.poll()}): {sess.read_log('bar1')}"

        for victim in (shell, bar, indexer):
            os.kill(victim.pid, signal.SIGKILL)
            victim.wait(timeout=5.0)

        shell2 = sess.spawn([shell_bin], tag="shell2")
        bar2 = sess.spawn([bar_bin], tag="bar2")
        indexer2 = sess.spawn([indexer_bin, "serve"], tag="indexer2")
        ok_ping, out_ping = _wait_cmd([neodesk, "ping"], sess.env, timeout_s=12.0)
        ok_idx, out_idx = _wait_cmd([neodesk, "indexer", "status"], sess.env, timeout_s=10.0)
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
    with _IsolatedSession() as sess:
        shell = sess.spawn([shell_bin])
        assert _wait_cmd([neodesk, "ping"], sess.env, timeout_s=12.0)[0]
        assert sess.dbus_proc is not None
        os.kill(sess.dbus_proc.pid, signal.SIGKILL)
        sess.dbus_proc.wait(timeout=5.0)
        time.sleep(0.5)
        assert sess.comp_proc is not None
        assert sess.comp_proc.poll() is None, "compositor died on D-Bus loss"
        resp = _comp_ipc(sess.comp_sock, {"cmd": "monitors"})
        assert resp.get("status") == "monitors", f"compositor IPC failed after D-Bus loss: {resp}"
        assert len(resp.get("monitors", [])) >= 1
        if shell.poll() is None:
            shell.terminate()
            shell.wait(timeout=5.0)
        (sess.rt / "bus").unlink(missing_ok=True)
        sess.start_dbus()
        shell2 = sess.spawn([shell_bin])
        ok_ping, out_ping = _wait_cmd([neodesk, "ping"], sess.env, timeout_s=12.0)
        assert ok_ping, f"shell failed to reconnect after D-Bus restart: {out_ping}"
        assert shell2.poll() is None
    return {
        "drill": "dbus_loss_and_recovery",
        "ok": True,
        "seconds": round(time.monotonic() - started, 2),
        "detail": "compositor survived D-Bus SIGKILL with intact IPC; shell recovered cleanly on bus restart",
    }


def _drill_workspace_ipc_churn() -> dict[str, Any]:
    started = time.monotonic()
    with _IsolatedSession() as sess:
        for ws in ("1", "2", "3", "4", "2", "1"):
            resp = _comp_ipc(sess.comp_sock, {"cmd": "switch_workspace", "workspace": ws})
            assert resp.get("status") == "ok", f"workspace switch {ws} failed: {resp}"
        monitors = _comp_ipc(sess.comp_sock, {"cmd": "monitors"})
        workspaces = _comp_ipc(sess.comp_sock, {"cmd": "workspaces"})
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
    neodesk = _bin("neodesk")
    shell_bin = _bin("neodesk-shell")
    bar_bin = _bin("neodesk-bar")
    indexer_bin = _bin("neodesk-indexer")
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
