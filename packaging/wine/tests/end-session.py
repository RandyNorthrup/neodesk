#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Verify Windows background session-end and ShutdownBlockReason APIs against Windows 11 (#434).

Usage: end-session.py [WINE]   builds 64-bit and 32-bit end-session.c and runs API + tray-app tests with Wine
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


@dataclass(frozen=True)
class WineBins:
    """Paths for a Wine installation under test."""

    wine: Path
    wineserver: Path
    wineboot: Path


class CheckFailureError(RuntimeError):
    """Raised when a session-end contract assertion fails."""


def _require(*, ok: bool, detail: str) -> None:
    if not ok:
        raise CheckFailureError(detail)


def _kill_prefix(bins: WineBins, env: dict[str, str]) -> None:
    subprocess.run([str(bins.wineserver), "-k"], env=env, check=False, timeout=15)  # noqa: S603
    subprocess.run([str(bins.wineserver), "-w"], env=env, check=False, timeout=15)  # noqa: S603


def _wait_for_file(path: Path, timeout_s: float = 20.0) -> None:
    deadline = time.monotonic() + timeout_s
    while not path.exists():
        if time.monotonic() >= deadline:
            raise TimeoutError(path)
        time.sleep(0.05)


def _wine_env(bins: WineBins, prefix: Path) -> dict[str, str]:
    env = dict(os.environ)
    env["WINEPREFIX"] = str(prefix)
    env["WINESERVER"] = str(bins.wineserver)
    env["WINELOADER"] = str(bins.wine)
    env["WINEBOOT_HIDE_DIALOG"] = "1"
    env["WINEDEBUG"] = "-all"
    lib_wine = bins.wine.resolve().parent.parent
    if (lib_wine / "x86_64-unix").is_dir():
        env["WINEDLLPATH"] = str(lib_wine)
    return env


def _build(compiler: str, source: Path, out: Path) -> None:
    cmd = [
        compiler,
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-municode",
        str(source),
        "-luser32",
        "-ladvapi32",
        "-o",
        str(out),
    ]
    subprocess.run(cmd, check=True)  # noqa: S603


def _check_api_contract(bins: WineBins, work: Path, exe64: Path, exe32: Path) -> None:
    """Verify 64-bit and 32-bit WoW64 ShutdownBlockReasonCreate/Destroy/Query against Windows 11."""
    env = _wine_env(bins, work / "pfx-api")
    try:
        subprocess.run([str(bins.wine), str(exe64), "--api"], env=env, check=True, timeout=60)  # noqa: S603
        subprocess.run([str(bins.wine), str(exe32), "--api"], env=env, check=True, timeout=60)  # noqa: S603
    finally:
        _kill_prefix(bins, env)


def _check_clean_tray_exit(bins: WineBins, work: Path, exe64: Path) -> None:
    """Verify a hidden tray app gets WM_QUERYENDSESSION + WM_ENDSESSION(ENDSESSION_LOGOFF) and flushes HKCU."""
    pfx = work / "pfx-clean"
    state = work / "state-clean"
    state.mkdir()
    env = _wine_env(bins, pfx)
    tray: subprocess.Popen[bytes] | None = None
    try:
        subprocess.run([str(bins.wineboot), "-u"], env=env, check=True, timeout=60)  # noqa: S603
        tray = subprocess.Popen([str(bins.wine), str(exe64), "--tray", f"Z:{state}"], env=env)  # noqa: S603
        _wait_for_file(state / "ready")
        wb_env = dict(env, NEODESK_END_SESSION_REPORT="1", NEODESK_END_SESSION_ACTION="log-out")
        subprocess.run([str(bins.wineboot), "--end-session", "--shutdown"], env=wb_env, check=True, timeout=20)  # noqa: S603
        tray.wait(timeout=10)
        _kill_prefix(bins, env)
        events = (state / "events.log").read_text(encoding="utf-8")
        user_reg = (pfx / "user.reg").read_text(encoding="utf-8", errors="replace")
        _require(ok="WM_QUERYENDSESSION wparam=0 lparam=0x80000000 blocking=0" in events, detail=events)
        _require(ok="WM_ENDSESSION wparam=1 lparam=0x80000000" in events, detail=events)
        _require(ok='"Status"="saved-cleanly"' in user_reg, detail="HKCU value missing from user.reg")
    finally:
        if tray is not None and tray.poll() is None:
            tray.kill()
        _kill_prefix(bins, env)


def _check_blocking_cancel_and_unblock(bins: WineBins, work: Path, exe64: Path) -> None:
    """Verify blocking tray app streams ShutdownBlockReasonCreate, survives Cancel, and exits after unblock."""
    pfx = work / "pfx-blk"
    state = work / "state-blk"
    state.mkdir()
    (state / "block-reason").write_text("Uploading backup 1 of 3\n", encoding="utf-8")
    env = _wine_env(bins, pfx)
    tray: subprocess.Popen[bytes] | None = None
    try:
        subprocess.run([str(bins.wineboot), "-u"], env=env, check=True, timeout=60)  # noqa: S603
        tray = subprocess.Popen([str(bins.wine), str(exe64), "--tray", f"Z:{state}"], env=env)  # noqa: S603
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
        line1 = wb1.stdout.readline().strip()
        _require(ok=line1.startswith("NEODESK_WINE_END:"), detail=line1)
        info = json.loads(line1.split("NEODESK_WINE_END:", 1)[1])
        _require(
            ok=info.get("state") == "blocked" and info.get("reason") == "Uploading backup 1 of 3", detail=str(info)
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
        line2 = wb2.stdout.readline().strip()
        _require(ok='"state":"blocked"' in line2, detail=line2)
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
        _kill_prefix(bins, env)


def run_suite(wine_path: str) -> None:
    """Build 64-bit and 32-bit test programs and run all #434 session-end checks."""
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
        exe64 = work / "end-session-64.exe"
        exe32 = work / "end-session-32.exe"
        _build(gcc64, source, exe64)
        _build(gcc32, source, exe32)
        _check_api_contract(bins, work, exe64, exe32)
        _check_clean_tray_exit(bins, work, exe64)
        _check_blocking_cancel_and_unblock(bins, work, exe64)


def main() -> int:
    """CLI entry point."""
    run_suite(sys.argv[1] if len(sys.argv) > 1 else "wine")
    sys.stdout.write("end-session: all checks passed\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
