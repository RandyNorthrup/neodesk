#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Verify Windows background session-end and ShutdownBlockReason APIs against Windows 11 (#434).

Usage: end-session.py [WINE]   builds 64-bit and 32-bit end-session.c (GUI + pure console) and runs all tests
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import IO

TWO_WINDOWS = 2
PARALLEL_MAX_S = 4.0
HANG_MIN_S = 4.5
HANG_MAX_S = 8.5
ORDER_GAP_MS = 200


@dataclass(frozen=True)
class WineBins:
    """Paths for a Wine installation under test."""

    wine: Path
    wineserver: Path
    wineboot: Path


@dataclass(frozen=True)
class TestExes:
    """Compiled 64-bit and 32-bit GUI and pure-console test binaries."""

    gui64: Path
    gui32: Path
    con64: Path
    con32: Path


class CheckFailureError(RuntimeError):
    """Raised when a session-end contract assertion fails."""


def _require(*, ok: bool, detail: str) -> None:
    if not ok:
        raise CheckFailureError(detail)


def _kill_prefix(bins: WineBins, env: dict[str, str], prefix: Path | None = None) -> None:
    subprocess.run([str(bins.wineserver), "-k"], env=env, check=False, timeout=15)  # noqa: S603
    subprocess.run([str(bins.wineserver), "-w"], env=env, check=False, timeout=15)  # noqa: S603
    if prefix is not None:
        shutil.rmtree(prefix, ignore_errors=True)


def _wait_for_file(path: Path, timeout_s: float = 20.0) -> None:
    deadline = time.monotonic() + timeout_s
    while not path.exists():
        if time.monotonic() >= deadline:
            raise TimeoutError(path)
        time.sleep(0.05)


def _read_next_non_ready_report(stream: IO[str]) -> dict[str, object]:
    """Read structured NEODESK_WINE_END lines from stdout, skipping the initial ready handshake."""
    while True:
        line = stream.readline()
        if not line:
            _require(ok=False, detail="wineboot stdout reached EOF before emitting a report line")
        line = line.strip()
        if not line.startswith("NEODESK_WINE_END:"):
            continue
        info: dict[str, object] = json.loads(line.split("NEODESK_WINE_END:", 1)[1])
        if info.get("state") == "ready":
            continue
        return info


def _wine_env(bins: WineBins, prefix: Path) -> dict[str, str]:
    env = dict(os.environ)
    env["WINEPREFIX"] = str(prefix)
    env["WINESERVER"] = str(bins.wineserver)
    env["WINELOADER"] = str(bins.wine)
    env["WINEBOOT_HIDE_DIALOG"] = "1"
    env["WINEDEBUG"] = "-all"
    lib_wine = bins.wine.resolve().parent.parent / "lib" / "wine"
    if not (lib_wine / "x86_64-unix").is_dir():
        lib_wine = bins.wine.resolve().parent.parent
    if (lib_wine / "x86_64-unix").is_dir():
        env["WINEDLLPATH"] = str(lib_wine)
    return env


def _build(compiler: str, source: Path, out: Path, *, console_only: bool = False) -> None:
    cmd = [
        compiler,
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-municode",
    ]
    if console_only:
        cmd.append("-DCONSOLE_ONLY")
    cmd.append(str(source))
    if not console_only:
        cmd.extend(["-luser32", "-ladvapi32"])
    cmd.extend(["-o", str(out)])
    subprocess.run(cmd, check=True)  # noqa: S603


def _clone_prefix(template: Path, dest: Path) -> None:
    """Clone a pre-initialized Wine prefix cleanly so each check starts fast and isolated."""
    if dest.exists():
        shutil.rmtree(dest)
    shutil.copytree(template, dest, symlinks=True)


def _check_api_contract(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify 64-bit and 32-bit WoW64 ShutdownBlockReasonCreate/Destroy/Query against Windows 11."""
    pfx = work / "pfx-api"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    try:
        subprocess.run([str(bins.wine), str(exes.gui64), "--api"], env=env, check=True, timeout=60)  # noqa: S603
        subprocess.run([str(bins.wine), str(exes.gui32), "--api"], env=env, check=True, timeout=60)  # noqa: S603
    finally:
        _kill_prefix(bins, env, pfx)


def _check_clean_tray_two_windows_and_msg_only(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify multi-window delivery without WM_CLOSE, HKCU flush, and skipped message-only windows."""
    pfx = work / "pfx-clean"
    _clone_prefix(template, pfx)
    state_two = work / "state-two"
    state_msg = work / "state-msg"
    state_two.mkdir()
    state_msg.mkdir()
    (state_two / "two-windows").touch()
    (state_two / "no-post-quit").touch()
    (state_msg / "msg-only").touch()
    env = _wine_env(bins, pfx)
    app_two: subprocess.Popen[bytes] | None = None
    app_msg: subprocess.Popen[bytes] | None = None
    try:
        app_two = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{state_two}"], env=env)  # noqa: S603
        app_msg = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{state_msg}"], env=env)  # noqa: S603
        _wait_for_file(state_two / "ready")
        _wait_for_file(state_msg / "ready")
        wb_env = dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="log-out")
        res = subprocess.run(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            check=True,
            capture_output=True,
            text=True,
            timeout=20,
        )
        app_two.wait(timeout=10)
        _kill_prefix(bins, env)
        app_msg.wait(timeout=10)

        events_two = (state_two / "events.log").read_text(encoding="utf-8")
        user_reg = (pfx / "user.reg").read_text(encoding="utf-8", errors="replace")
        _require(
            ok=events_two.count("WM_QUERYENDSESSION wparam=0 lparam=0x80000000 blocking=0") == TWO_WINDOWS,
            detail=events_two,
        )
        _require(
            ok=events_two.count("WM_ENDSESSION wparam=1 lparam=0x80000000") == TWO_WINDOWS,
            detail=events_two,
        )
        _require(ok="WM_CLOSE" not in events_two, detail=f"unexpected WM_CLOSE: {events_two}")
        _require(ok='"Status"="saved-cleanly"' in user_reg, detail="HKCU value missing from user.reg")
        _require(ok=not (state_msg / "events.log").exists(), detail="message-only window should receive no messages")
        _require(ok='"state":"blocked"' not in res.stdout, detail=res.stdout)
    finally:
        for proc in (app_two, app_msg):
            if proc is not None and proc.poll() is None:
                proc.kill()
        _kill_prefix(bins, env, pfx)


def _check_hidden_false_without_reason_ignored(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify hidden-window FALSE without ShutdownBlockReasonCreate does not block sign-out."""
    pfx = work / "pfx-hidden-false"
    _clone_prefix(template, pfx)
    state = work / "state-hidden-false"
    state.mkdir()
    (state / "refuse-no-reason").touch()
    env = _wine_env(bins, pfx)
    tray: subprocess.Popen[bytes] | None = None
    try:
        tray = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{state}"], env=env)  # noqa: S603
        _wait_for_file(state / "ready")
        wb_env = dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="log-out")
        res = subprocess.run(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            check=True,
            capture_output=True,
            text=True,
            timeout=20,
        )
        tray.wait(timeout=10)
        events = (state / "events.log").read_text(encoding="utf-8")
        _require(ok="WM_QUERYENDSESSION wparam=0 lparam=0x80000000 blocking=1" in events, detail=events)
        _require(ok="WM_ENDSESSION wparam=1 lparam=0x80000000" in events, detail=events)
        _require(ok='"state":"blocked"' not in res.stdout and '"state":"waiting"' not in res.stdout, detail=res.stdout)
    finally:
        if tray is not None and tray.poll() is None:
            tray.kill()
        _kill_prefix(bins, env, pfx)


def _check_blocking_cancel_and_unblock(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify hidden+reason blocks, survives Cancel with WM_ENDSESSION(0), and finishes after unblock."""
    pfx = work / "pfx-blk"
    _clone_prefix(template, pfx)
    state = work / "state-blk"
    state.mkdir()
    (state / "block-reason").write_text("Uploading backup 1 of 3\n", encoding="utf-8")
    env = _wine_env(bins, pfx)
    tray: subprocess.Popen[bytes] | None = None
    try:
        tray = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{state}"], env=env)  # noqa: S603
        _wait_for_file(state / "ready")
        wb_env = dict(
            env,
            NEODESK_END_SESSION_REPORT="1",
            NEODESK_END_SESSION_CANCEL_STDIN="1",
            NEODESK_END_SESSION_ACTION="log-out",
        )
        wb1 = subprocess.Popen(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        _require(ok=wb1.stdout is not None and wb1.stdin is not None, detail="wineboot pipes unavailable")
        if wb1.stdout is None or wb1.stdin is None:
            return
        info = _read_next_non_ready_report(wb1.stdout)
        _require(
            ok=info.get("state") == "blocked" and info.get("reason") == "Uploading backup 1 of 3",
            detail=str(info),
        )
        wb1.stdin.write("cancel\n")
        wb1.stdin.flush()
        wb1.stdin.close()
        _require(ok=wb1.wait(timeout=5) != 0, detail="cancelled wineboot returned 0")
        _require(ok=tray.poll() is None, detail="Cancel killed the blocking app")
        events_cancel = (state / "events.log").read_text(encoding="utf-8")
        _require(ok="WM_ENDSESSION wparam=0 lparam=0x80000000" in events_cancel, detail=events_cancel)

        wb2 = subprocess.Popen(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        if wb2.stdout is None:
            return
        info2 = _read_next_non_ready_report(wb2.stdout)
        _require(ok=info2.get("state") == "blocked", detail=str(info2))
        (state / "unblock").touch()
        rest = wb2.stdout.read()
        _require(ok=wb2.wait(timeout=10) == 0 and '"state":"clear"' in rest, detail=rest)
        tray.wait(timeout=10)
        _kill_prefix(bins, env)
        user_reg = (pfx / "user.reg").read_text(encoding="utf-8", errors="replace")
        _require(ok='"Status"="saved-cleanly"' in user_reg, detail="HKCU value missing after unblock")
    finally:
        if tray is not None and tray.poll() is None:
            tray.kill()
        _kill_prefix(bins, env, pfx)


def _check_visible_refusal_and_force(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify visible-window refusal without reason blocks sign-out and --force ignores all refusals."""
    pfx = work / "pfx-vis-force"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    tray: subprocess.Popen[bytes] | None = None
    try:
        wb_env = dict(
            env,
            NEODESK_END_SESSION_REPORT="1",
            NEODESK_END_SESSION_CANCEL_STDIN="1",
            NEODESK_END_SESSION_ACTION="log-out",
        )

        state_vis = work / "state-vis-refuse"
        state_vis.mkdir()
        (state_vis / "visible").touch()
        (state_vis / "refuse-no-reason").touch()
        tray = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{state_vis}"], env=env)  # noqa: S603
        _wait_for_file(state_vis / "ready")
        wb_vis = subprocess.Popen(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        _require(ok=wb_vis.stdout is not None and wb_vis.stdin is not None, detail="wineboot pipes unavailable")
        if wb_vis.stdout is None or wb_vis.stdin is None:
            return
        info_vis = _read_next_non_ready_report(wb_vis.stdout)
        _require(ok=info_vis.get("state") == "blocked", detail=f"visible window should block: {info_vis}")
        wb_vis.stdin.write("cancel\n")
        wb_vis.stdin.flush()
        wb_vis.stdin.close()
        _require(ok=wb_vis.wait(timeout=5) != 0, detail="cancelled visible-refusal wineboot returned 0")
        _require(ok=tray.poll() is None, detail="Cancel killed visible refusing app")
        ev_vis = (state_vis / "events.log").read_text(encoding="utf-8")
        _require(ok="WM_ENDSESSION wparam=0 lparam=0x80000000" in ev_vis, detail=ev_vis)
        tray.kill()
        tray.wait(timeout=5)

        state_force = work / "state-force"
        state_force.mkdir()
        (state_force / "block-reason").write_text("Cannot stop me\n", encoding="utf-8")
        tray = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{state_force}"], env=env)  # noqa: S603
        _wait_for_file(state_force / "ready")
        subprocess.run(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--force", "--shutdown"],
            env=wb_env,
            check=True,
            timeout=20,
        )
        tray.wait(timeout=10)
        events_force = (state_force / "events.log").read_text(encoding="utf-8")
        _require(ok="WM_ENDSESSION wparam=1 lparam=0x80000000" in events_force, detail=events_force)
    finally:
        if tray is not None and tray.poll() is None:
            tray.kill()
        _kill_prefix(bins, env, pfx)


def _check_parallel_query(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify two slow hidden apps are queried concurrently and report waiting after ~1 s."""
    pfx = work / "pfx-parallel"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    procs: list[subprocess.Popen[bytes]] = []
    try:
        wb_env = dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="log-out")

        s_a = work / "state-par-a"
        s_b = work / "state-par-b"
        s_a.mkdir()
        s_b.mkdir()
        (s_a / "sleep-query-ms").write_text("1500\n", encoding="utf-8")
        (s_b / "sleep-query-ms").write_text("1500\n", encoding="utf-8")
        pa = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_a}"], env=env)  # noqa: S603
        pb = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_b}"], env=env)  # noqa: S603
        procs = [pa, pb]
        _wait_for_file(s_a / "ready")
        _wait_for_file(s_b / "ready")
        t0 = time.monotonic()
        res_par = subprocess.run(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            check=True,
            capture_output=True,
            text=True,
            timeout=15,
        )
        dt_par = time.monotonic() - t0
        pa.wait(timeout=5)
        pb.wait(timeout=5)
        _require(ok=dt_par < PARALLEL_MAX_S, detail=f"expected parallel query < {PARALLEL_MAX_S}s, took {dt_par:.2f}s")
        _require(
            ok='"state":"waiting"' in res_par.stdout and '"state":"clear"' in res_par.stdout,
            detail=f"slow hidden app (>1 s) must report waiting and clear: {res_par.stdout}",
        )
    finally:
        for proc in procs:
            if proc.poll() is None:
                proc.kill()
        _kill_prefix(bins, env, pfx)


def _check_5s_timeouts(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify 5 s query timeout without WM_ENDSESSION, 5 s end timeout, and ~1 s hung-hidden waiting reports."""
    pfx = work / "pfx-timeout"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    procs: list[subprocess.Popen[bytes]] = []
    try:
        wb_env = dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="log-out")

        s_hq = work / "state-hang-query"
        s_hq.mkdir()
        (s_hq / "sleep-query-ms").write_text("12000\n", encoding="utf-8")
        pq = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_hq}"], env=env)  # noqa: S603
        procs = [pq]
        _wait_for_file(s_hq / "ready")
        t0 = time.monotonic()
        res_hq = subprocess.run(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            check=True,
            capture_output=True,
            text=True,
            timeout=15,
        )
        dt_hq = time.monotonic() - t0
        pq.wait(timeout=5)
        ev_hq = (s_hq / "events.log").read_text(encoding="utf-8")
        _require(ok=HANG_MIN_S <= dt_hq <= HANG_MAX_S, detail=f"expected ~5 s query timeout, took {dt_hq:.2f} s")
        _require(ok="WM_QUERYENDSESSION" in ev_hq and "WM_ENDSESSION" not in ev_hq, detail=ev_hq)
        _require(
            ok='"state":"waiting"' in res_hq.stdout and '"state":"clear"' in res_hq.stdout,
            detail=f"hung hidden app in query must report waiting and clear: {res_hq.stdout}",
        )

        s_he = work / "state-hang-end"
        s_he.mkdir()
        (s_he / "sleep-end-ms").write_text("12000\n", encoding="utf-8")
        pe = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_he}"], env=env)  # noqa: S603
        procs = [pe]
        _wait_for_file(s_he / "ready")
        t0 = time.monotonic()
        res_he = subprocess.run(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            check=True,
            capture_output=True,
            text=True,
            timeout=15,
        )
        dt_he = time.monotonic() - t0
        pe.wait(timeout=5)
        ev_he = (s_he / "events.log").read_text(encoding="utf-8")
        _require(ok=HANG_MIN_S <= dt_he <= HANG_MAX_S, detail=f"expected ~5 s end timeout, took {dt_he:.2f} s")
        _require(ok="WM_ENDSESSION wparam=1" in ev_he, detail=ev_he)
        _require(
            ok='"state":"waiting"' in res_he.stdout and '"state":"clear"' in res_he.stdout,
            detail=f"hung hidden app in end-session must report waiting and clear: {res_he.stdout}",
        )
    finally:
        for proc in procs:
            if proc.poll() is None:
                proc.kill()
        _kill_prefix(bins, env, pfx)


def _check_console_logoff(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify pure 64/32-bit console apps get CTRL_LOGOFF_EVENT last and user32 console apps get none."""
    pfx = work / "pfx-console-logoff"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    procs: list[subprocess.Popen[bytes]] = []
    try:
        s_win = work / "state-con-win"
        s_c64 = work / "state-con-64"
        s_c32 = work / "state-con-32"
        s_u32 = work / "state-con-u32"
        for state_dir in (s_win, s_c64, s_c32, s_u32):
            state_dir.mkdir()
        (s_win / "sleep-end-ms").write_text("300\n", encoding="utf-8")

        p_win = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_win}"], env=env)  # noqa: S603
        p_c64 = subprocess.Popen([str(bins.wine), str(exes.con64), "--console", f"Z:{s_c64}"], env=env)  # noqa: S603
        p_c32 = subprocess.Popen([str(bins.wine), str(exes.con32), "--console", f"Z:{s_c32}"], env=env)  # noqa: S603
        p_u32 = subprocess.Popen([str(bins.wine), str(exes.gui64), "--console-user32", f"Z:{s_u32}"], env=env)  # noqa: S603
        procs = [p_win, p_c64, p_c32, p_u32]
        for state_dir in (s_win, s_c64, s_c32, s_u32):
            _wait_for_file(state_dir / "ready")

        wb_env = dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="log-out")
        subprocess.run([str(bins.wineboot), "--end-session", "--shutdown"], env=wb_env, check=True, timeout=20)  # noqa: S603
        p_win.wait(timeout=5)
        p_c64.wait(timeout=5)
        p_c32.wait(timeout=5)
        _kill_prefix(bins, env)
        p_u32.wait(timeout=5)

        ev_win = (s_win / "events.log").read_text(encoding="utf-8")
        ev_c64 = (s_c64 / "events.log").read_text(encoding="utf-8")
        ev_c32 = (s_c32 / "events.log").read_text(encoding="utf-8")
        _require(ok="CTRL_EVENT=5 " in ev_c64, detail=f"64-bit console logoff: {ev_c64}")
        _require(ok="CTRL_EVENT=5 " in ev_c32, detail=f"32-bit console logoff: {ev_c32}")
        _require(ok=not (s_u32 / "events.log").exists(), detail="console with user32.dll must not get CTRL_EVENT")

        win_tick = int(ev_win.split("WM_ENDSESSION")[1].split("tick=")[1].split()[0])
        c64_tick = int(ev_c64.split("tick=")[1].split()[0])
        _require(
            ok=c64_tick >= win_tick + ORDER_GAP_MS,
            detail=f"console ran before windowed app finished: win={win_tick} con={c64_tick}",
        )
    finally:
        for proc in procs:
            if proc.poll() is None:
                proc.kill()
        _kill_prefix(bins, env, pfx)


def _check_console_shutdown_timeout(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify console apps receive CTRL_SHUTDOWN_EVENT (6) on shut-down and are ended at 5 s if hung."""
    pfx = work / "pfx-console-sd"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    p_sd: subprocess.Popen[bytes] | None = None
    try:
        s_sd = work / "state-con-sd"
        s_sd.mkdir()
        (s_sd / "hang-ctrl").touch()
        p_sd = subprocess.Popen([str(bins.wine), str(exes.con64), "--console", f"Z:{s_sd}"], env=env)  # noqa: S603
        _wait_for_file(s_sd / "ready")
        wb_sd = dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="shut-down")
        t0 = time.monotonic()
        subprocess.run([str(bins.wineboot), "--end-session", "--shutdown"], env=wb_sd, check=True, timeout=15)  # noqa: S603
        dt_sd = time.monotonic() - t0
        p_sd.wait(timeout=5)
        ev_sd = (s_sd / "events.log").read_text(encoding="utf-8")
        _require(ok="CTRL_EVENT=6 " in ev_sd, detail=f"expected CTRL_SHUTDOWN_EVENT(6): {ev_sd}")
        _require(ok=HANG_MIN_S <= dt_sd <= HANG_MAX_S, detail=f"expected ~5 s console hang timeout, took {dt_sd:.2f} s")
    finally:
        if p_sd is not None and p_sd.poll() is None:
            p_sd.kill()
        _kill_prefix(bins, env, pfx)


def _wait_for_text(path: Path, needle: str, timeout_s: float = 10.0) -> str:
    deadline = time.monotonic() + timeout_s
    text = ""
    while time.monotonic() < deadline:
        if path.exists():
            text = path.read_text(encoding="utf-8")
            if needle in text:
                return text
        time.sleep(0.05)
    _require(ok=False, detail=f"timed out waiting for {needle!r} in {path}: {text!r}")
    return text


def _check_force_stdin_completes_passes(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify stdin 'force' overrides blockers and completes Pass 2 (WM_ENDSESSION) and Pass 3 (console)."""
    pfx = work / "pfx-force-stdin"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    procs: list[subprocess.Popen[bytes]] = []
    wb: subprocess.Popen[str] | None = None
    try:
        s_blk, s_ok, s_con = work / "state-fs-blk", work / "state-fs-ok", work / "state-fs-con"
        for state_dir in (s_blk, s_ok, s_con):
            state_dir.mkdir()
        (s_blk / "visible").touch()
        (s_blk / "refuse-no-reason").touch()
        procs = [
            subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_blk}"], env=env),  # noqa: S603
            subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_ok}"], env=env),  # noqa: S603
            subprocess.Popen([str(bins.wine), str(exes.con64), "--console", f"Z:{s_con}"], env=env),  # noqa: S603
        ]
        for state_dir in (s_blk, s_ok, s_con):
            _wait_for_file(state_dir / "ready")

        wb_env = dict(
            env,
            NEODESK_END_SESSION_REPORT="1",
            NEODESK_END_SESSION_CANCEL_STDIN="1",
            NEODESK_END_SESSION_ACTION="log-out",
        )
        wb = subprocess.Popen(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if wb.stdin is None or wb.stdout is None:
            _require(ok=False, detail="expected stdin/stdout pipes on wineboot")
            return
        report = _read_next_non_ready_report(wb.stdout)
        _require(ok=report.get("state") == "blocked", detail=f"expected blocked before force: {report}")
        wb.stdin.write("force\n")
        wb.stdin.flush()
        rc = wb.wait(timeout=15)
        _require(ok=rc == 0, detail=f"expected rc=0 after stdin force, got {rc}")
        for proc in procs:
            proc.wait(timeout=5)
        ev_ok = (s_ok / "events.log").read_text(encoding="utf-8")
        ev_blk = (s_blk / "events.log").read_text(encoding="utf-8")
        ev_con = (s_con / "events.log").read_text(encoding="utf-8")
        _require(ok="WM_ENDSESSION wparam=1 " in ev_ok, detail=f"cooperative app missed WM_ENDSESSION(1): {ev_ok}")
        _require(ok="WM_ENDSESSION wparam=1 " in ev_blk, detail=f"blocker missed WM_ENDSESSION(1): {ev_blk}")
        _require(ok="CTRL_EVENT=5 " in ev_con, detail=f"console app missed CTRL_LOGOFF_EVENT after force: {ev_con}")
    finally:
        if wb is not None and wb.poll() is None:
            wb.kill()
        for proc in procs:
            if proc.poll() is None:
                proc.kill()
        _kill_prefix(bins, env, pfx)


def _check_cancel_during_pending_query(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify Cancel while an app is still processing WM_QUERYENDSESSION delivers WM_ENDSESSION(0)."""
    pfx = work / "pfx-pending-cancel"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    p_slow: subprocess.Popen[bytes] | None = None
    wb: subprocess.Popen[str] | None = None
    try:
        s_slow = work / "state-pending-slow"
        s_slow.mkdir()
        (s_slow / "sleep-query-ms").write_text("500\n", encoding="utf-8")
        p_slow = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_slow}"], env=env)  # noqa: S603
        _wait_for_file(s_slow / "ready")
        wb_env = dict(
            env,
            NEODESK_END_SESSION_REPORT="1",
            NEODESK_END_SESSION_CANCEL_STDIN="1",
            NEODESK_END_SESSION_ACTION="log-out",
        )
        wb = subprocess.Popen(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=wb_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if wb.stdin is None or wb.stdout is None:
            _require(ok=False, detail="expected stdin/stdout pipes on wineboot")
            return
        _wait_for_file(s_slow / "events.log")
        time.sleep(0.1)
        wb.stdin.write("cancel\n")
        wb.stdin.flush()
        wb.stdin.close()
        wb.wait(timeout=10)
        _wait_for_text(s_slow / "events.log", "WM_ENDSESSION wparam=0 ")
        _require(ok=p_slow.poll() is None, detail="pending-query app must remain running after Cancel")
    finally:
        if wb is not None and wb.poll() is None:
            wb.kill()
        if p_slow is not None and p_slow.poll() is None:
            p_slow.kill()
        _kill_prefix(bins, env, pfx)


def _check_destroyed_window_during_query(bins: WineBins, template: Path, work: Path, exes: TestExes) -> None:
    """Verify a window destroyed during WM_QUERYENDSESSION does not trigger a phantom refusal."""
    pfx = work / "pfx-destroy-query"
    _clone_prefix(template, pfx)
    env = _wine_env(bins, pfx)
    p_des: subprocess.Popen[bytes] | None = None
    try:
        s_des = work / "state-destroy-sec"
        s_des.mkdir()
        (s_des / "visible").touch()
        (s_des / "two-windows").touch()
        (s_des / "destroy-secondary-on-query").touch()
        p_des = subprocess.Popen([str(bins.wine), str(exes.gui64), "--tray", f"Z:{s_des}"], env=env)  # noqa: S603
        _wait_for_file(s_des / "ready")
        res = subprocess.run(  # noqa: S603
            [str(bins.wineboot), "--end-session", "--shutdown"],
            env=dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="log-out"),
            check=False,
            timeout=10,
        )
        _require(ok=res.returncode == 0, detail=f"destroyed window must not block shutdown (rc={res.returncode})")
        p_des.wait(timeout=5)
        ev_des = (s_des / "events.log").read_text(encoding="utf-8")
        _require(ok="WM_ENDSESSION wparam=1 " in ev_des, detail=f"surviving window missed WM_ENDSESSION(1): {ev_des}")
    finally:
        if p_des is not None and p_des.poll() is None:
            p_des.kill()
        _kill_prefix(bins, env, pfx)


def run_suite(wine_path: str) -> None:
    """Build 64-bit and 32-bit GUI + pure console test programs and run all #434 session-end checks."""
    wine = Path(shutil.which(wine_path) or wine_path)
    bins = WineBins(wine=wine, wineserver=wine.with_name("wineserver"), wineboot=wine.with_name("wineboot"))
    gcc64 = shutil.which("x86_64-w64-mingw32-gcc")
    gcc32 = shutil.which("i686-w64-mingw32-gcc")
    if not gcc64 or not gcc32:
        sys.exit("end-session.py needs x86_64-w64-mingw32-gcc and i686-w64-mingw32-gcc")

    source = Path(__file__).with_suffix(".c")
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache, prefix="end-session.") as tmp:
        work = Path(tmp)
        exes = TestExes(
            gui64=work / "end-session-64.exe",
            gui32=work / "end-session-32.exe",
            con64=work / "end-session-console-64.exe",
            con32=work / "end-session-console-32.exe",
        )
        _build(gcc64, source, exes.gui64)
        _build(gcc32, source, exes.gui32)
        _build(gcc64, source, exes.con64, console_only=True)
        _build(gcc32, source, exes.con32, console_only=True)

        template = work / "pfx-template"
        tmpl_env = _wine_env(bins, template)
        try:
            subprocess.run([str(bins.wineboot), "-u"], env=tmpl_env, check=True, timeout=90)  # noqa: S603
        finally:
            _kill_prefix(bins, tmpl_env)

        _check_api_contract(bins, template, work, exes)
        _check_clean_tray_two_windows_and_msg_only(bins, template, work, exes)
        _check_hidden_false_without_reason_ignored(bins, template, work, exes)
        _check_blocking_cancel_and_unblock(bins, template, work, exes)
        _check_visible_refusal_and_force(bins, template, work, exes)
        _check_parallel_query(bins, template, work, exes)
        _check_5s_timeouts(bins, template, work, exes)
        _check_console_logoff(bins, template, work, exes)
        _check_console_shutdown_timeout(bins, template, work, exes)
        _check_force_stdin_completes_passes(bins, template, work, exes)
        _check_cancel_during_pending_query(bins, template, work, exes)
        _check_destroyed_window_during_query(bins, template, work, exes)


def main() -> int:
    """CLI entry point."""
    run_suite(sys.argv[1] if len(sys.argv) > 1 else "wine")
    sys.stdout.write("end-session: all checks passed\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
