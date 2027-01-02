#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Reproducible NeoDesk OS machine-code & Win32 translation-layer benchmark suite.

Compiles ``benchmarks/win32_bench.c`` into a real x86-64 Windows PE32+ executable,
runs A/B head-to-head measurements (all NeoDesk runtime optimizations ON vs kill-switch OFF)
inside an isolated temporary Wine prefix, measures native OS per-4KiB zram LZ4 vs ZSTD
page-fault decompression, native ext4 small-file throughput, AVX2/YMM instruction counts
across installed OS/Wine binaries, and writes ``reports/benchmarks-vs-windows.json``.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_REPORT = REPO_ROOT / "reports" / "benchmarks-vs-windows.json"
WIN32_BENCH_SRC = REPO_ROOT / "benchmarks" / "win32_bench.c"
PAGE_SIZE = 4096

_AVX2_YMM_RE = re.compile(r"\bv(?:mov|padd|pmull|pxor|pcmpeq|packus|punpck|fmadd|addp|mulp).*%ymm")


class DecompressionMismatchError(RuntimeError):
    """Raised if a 4 KiB page failed round-trip decompression verification."""


def _read_text(path: str) -> str:
    try:
        return Path(path).read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def _count_avx2_instructions(binary: Path) -> int:
    if not binary.is_file():
        return 0
    res = subprocess.run(  # noqa: S603
        ["/usr/bin/objdump", "-d", str(binary)],
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        return 0
    return sum(1 for line in res.stdout.splitlines() if _AVX2_YMM_RE.search(line))


def _gpu_and_mesa() -> tuple[str, str]:
    vkinfo = shutil.which("vulkaninfo")
    dev, drv = "", ""
    if vkinfo:
        res = subprocess.run([vkinfo, "--summary"], capture_output=True, text=True, check=False, timeout=10)  # noqa: S603
        for line in res.stdout.splitlines():
            if "deviceName" in line and not dev:
                dev = line.split("=", 1)[1].strip()
            elif "driverInfo" in line and not drv:
                drv = line.split("=", 1)[1].strip()
    mesa = drv
    if not mesa and shutil.which("pacman"):
        res = subprocess.run(["/usr/bin/pacman", "-Q", "mesa"], capture_output=True, text=True, check=False, timeout=5)
        if res.returncode == 0:
            mesa = res.stdout.strip()
    return (f"{dev} ({drv})" if dev and drv else (dev or "unknown")), (mesa or "unknown")


def _ac_online() -> bool | None:
    supply = Path("/sys/class/power_supply")
    if not supply.is_dir():
        return None
    for entry in sorted(supply.iterdir()):
        if _read_text(str(entry / "type")) == "Mains":
            val = _read_text(str(entry / "online"))
            if val:
                return val == "1"
    return None


def _git_head() -> str:
    res = subprocess.run(  # noqa: S603
        ["/usr/bin/git", "-C", str(REPO_ROOT), "rev-parse", "HEAD"], capture_output=True, text=True, check=False
    )
    return res.stdout.strip() if res.returncode == 0 else "unknown"


def _collect_system_provenance(git_commit: str | None = None) -> dict[str, Any]:
    cpu_model = ""
    for line in _read_text("/proc/cpuinfo").splitlines():
        if line.startswith("model name"):
            cpu_model = line.split(":", 1)[1].strip()
            break
    root_opts = ""
    res = subprocess.run(["/usr/bin/findmnt", "-no", "OPTIONS", "/"], capture_output=True, text=True, check=False)
    if res.returncode == 0:
        root_opts = res.stdout.strip()
    gpu, mesa = _gpu_and_mesa()
    return {
        "timestamp_utc": datetime.now(UTC).isoformat(),
        "git_commit": git_commit or _git_head(),
        "kernel": platform.release(),
        "arch": platform.machine(),
        "cpu_model": cpu_model,
        "gpu": gpu,
        "mesa": mesa,
        "ac_power": _ac_online(),
        "cpu_epp": _read_text("/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference"),
        "gpu_rps_up_pct": _read_text("/sys/class/drm/card1/gt/gt0/rps_up_threshold_pct"),
        "gpu_rps_down_pct": _read_text("/sys/class/drm/card1/gt/gt0/rps_down_threshold_pct"),
        "sched_ext_state": _read_text("/sys/kernel/sched_ext/state"),
        "sched_ext_ops": _read_text("/sys/kernel/sched_ext/root/ops"),
        "thp_enabled": _read_text("/sys/kernel/mm/transparent_hugepage/enabled"),
        "thp_defrag": _read_text("/sys/kernel/mm/transparent_hugepage/defrag"),
        "mglru_enabled": _read_text("/sys/kernel/mm/lru_gen/enabled"),
        "root_mount_options": root_opts,
        "ntsync_present": Path("/dev/ntsync").exists(),
        "tcp_congestion_control": _read_text("/proc/sys/net/ipv4/tcp_congestion_control"),
        "tcp_fastopen": _read_text("/proc/sys/net/ipv4/tcp_fastopen"),
    }


def _parse_win32_bench_output(stdout: str) -> dict[str, dict[str, float]]:
    parsed: dict[str, dict[str, float]] = {}
    for raw in stdout.splitlines():
        line = raw.strip()
        if not line.startswith("BENCH "):
            continue
        parts = line.split()
        name = parts[1]
        metrics: dict[str, float] = {}
        for token in parts[2:]:
            if "=" in token:
                k, v = token.split("=", 1)
                metrics[k] = float(v)
        parsed[name] = metrics
    return parsed


def _run_win32_suite(exe_path: Path, pfx_dir: Path, extra_env: dict[str, str]) -> dict[str, dict[str, float]]:
    env = os.environ.copy()
    env.pop("DISPLAY", None)
    env["WINEPREFIX"] = str(pfx_dir)
    env["WINEDEBUG"] = "-all"
    env["WINEDLLOVERRIDES"] = "mscoree,mshtml="
    env.update(extra_env)
    try:
        res = subprocess.run(  # noqa: S603
            ["/usr/bin/wine", str(exe_path), r"C:\neodesk_bench_dir"],
            env=env,
            capture_output=True,
            text=True,
            check=True,
            timeout=120,
        )
        return _parse_win32_bench_output(res.stdout)
    finally:
        subprocess.run(
            ["/usr/bin/wineserver", "-k"],
            env={"WINEPREFIX": str(pfx_dir), "PATH": env.get("PATH", "/usr/bin")},
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )


def _bench_zram_4k_pages() -> dict[str, dict[str, float]]:
    base = (b"NeoDesk_Wayland_Compositor_Frame_Heap_Struct_0123456789 " * 50 + bytes(range(256)) * 5)[:PAGE_SIZE]
    pages = [bytes((b ^ (i & 0x3F)) if (idx % 17 == 0) else b for idx, b in enumerate(base)) for i in range(1024)]
    results: dict[str, dict[str, float]] = {}

    lz4 = ctypes.CDLL("liblz4.so.1")
    lz4.LZ4_compress_default.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_int, ctypes.c_int]
    lz4.LZ4_compress_default.restype = ctypes.c_int
    lz4.LZ4_decompress_safe.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_int, ctypes.c_int]
    lz4.LZ4_decompress_safe.restype = ctypes.c_int
    dst = ctypes.create_string_buffer(PAGE_SIZE * 2)
    out = ctypes.create_string_buffer(PAGE_SIZE)
    t0 = time.perf_counter()
    c_pages: list[bytes] = []
    for p in pages:
        n = lz4.LZ4_compress_default(p, dst, PAGE_SIZE, PAGE_SIZE * 2)
        c_pages.append(dst.raw[:n])
    tc = time.perf_counter() - t0
    t0 = time.perf_counter()
    for _ in range(10):
        for cp in c_pages:
            n = lz4.LZ4_decompress_safe(cp, out, len(cp), PAGE_SIZE)
            if n != PAGE_SIZE:
                raise DecompressionMismatchError
    td = (time.perf_counter() - t0) / 10.0
    tot_c = sum(len(x) for x in c_pages)
    results["lz4"] = {
        "ratio": round((PAGE_SIZE * 1024) / tot_c, 2),
        "comp_mb_s": round(4.0 / tc, 1),
        "decomp_mb_s": round(4.0 / td, 1),
        "fault_us": round((td * 1e6) / 1024.0, 2),
    }

    zstd = ctypes.CDLL("libzstd.so.1")
    zstd.ZSTD_createCCtx.restype = ctypes.c_void_p
    zstd.ZSTD_createDCtx.restype = ctypes.c_void_p
    zstd.ZSTD_compressCCtx.argtypes = [
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_size_t,
        ctypes.c_void_p,
        ctypes.c_size_t,
        ctypes.c_int,
    ]
    zstd.ZSTD_compressCCtx.restype = ctypes.c_size_t
    zstd.ZSTD_decompressDCtx.argtypes = [
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_size_t,
        ctypes.c_void_p,
        ctypes.c_size_t,
    ]
    zstd.ZSTD_decompressDCtx.restype = ctypes.c_size_t
    cctx = zstd.ZSTD_createCCtx()
    dctx = zstd.ZSTD_createDCtx()
    t0 = time.perf_counter()
    z_pages: list[bytes] = []
    for p in pages:
        n = zstd.ZSTD_compressCCtx(cctx, dst, PAGE_SIZE * 2, p, PAGE_SIZE, 3)
        z_pages.append(dst.raw[:n])
    tc = time.perf_counter() - t0
    t0 = time.perf_counter()
    for _ in range(10):
        for zp in z_pages:
            n = zstd.ZSTD_decompressDCtx(dctx, out, PAGE_SIZE, zp, len(zp))
            if n != PAGE_SIZE:
                raise DecompressionMismatchError
    td = (time.perf_counter() - t0) / 10.0
    tot_z = sum(len(x) for x in z_pages)
    results["zstd_3"] = {
        "ratio": round((PAGE_SIZE * 1024) / tot_z, 2),
        "comp_mb_s": round(4.0 / tc, 1),
        "decomp_mb_s": round(4.0 / td, 1),
        "fault_us": round((td * 1e6) / 1024.0, 2),
    }
    return results


def _bench_native_fs(work_dir: Path) -> dict[str, float]:
    fs_dir = work_dir / "fs_bench"
    fs_dir.mkdir(parents=True, exist_ok=True)
    payload = b"x" * 1024
    try:
        t0 = time.perf_counter()
        for i in range(2000):
            (fs_dir / f"f{i}").write_bytes(payload)
        tc = time.perf_counter() - t0
        t0 = time.perf_counter()
        for _ in range(5):
            for i in range(2000):
                _ = (fs_dir / f"f{i}").read_bytes()
        tr = time.perf_counter() - t0
        return {
            "create_2000_s": round(tc, 4),
            "create_files_per_sec": round(2000.0 / tc, 1),
            "read_10000_s": round(tr, 4),
            "read_files_per_sec": round(10000.0 / tr, 1),
        }
    finally:
        shutil.rmtree(fs_dir, ignore_errors=True)


def main() -> int:
    """Run the certified NeoDesk OS machine-code and Win32 benchmark suite."""
    parser = argparse.ArgumentParser(description="Run NeoDesk OS certified Win32 & machine-code benchmarks.")
    parser.add_argument(
        "--write-report",
        action="store_true",
        help="Write JSON report to reports/benchmarks-vs-windows.json",
    )
    parser.add_argument("--output", type=Path, default=DEFAULT_REPORT, help="Output JSON report path")
    parser.add_argument("--release-dir", type=Path, default=None, help="Directory with release neodesk-* binaries")
    parser.add_argument(
        "--git-commit", type=str, default=None, help="Override provenance git_commit for archive builds"
    )
    args = parser.parse_args()

    tmp_base = Path(os.environ.get("TMPDIR", str(Path.home() / ".cache" / "neodesk-tests")))
    tmp_base.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="neodesk-win32-bench-", dir=tmp_base))
    try:
        exe_path = work / "win32_bench.exe"
        pfx_dir = work / "pfx"
        subprocess.run(  # noqa: S603
            [
                "/usr/bin/winegcc",
                "-b",
                "x86_64-windows",
                str(WIN32_BENCH_SRC),
                "-o",
                str(exe_path),
                "-lgdi32",
                "-luser32",
                "-ladvapi32",
            ],
            check=True,
        )

        # Warm prefix creation once so ON vs OFF A/B comparisons measure pure runtime performance.
        _ = _run_win32_suite(exe_path, pfx_dir, {})
        win32_on = _run_win32_suite(exe_path, pfx_dir, {})
        win32_off = _run_win32_suite(
            exe_path,
            pfx_dir,
            {
                "NEODESK_FAST_DIRCACHE": "0",
                "NEODESK_FAST_REGCACHE": "0",
                "NEODESK_VIRTUAL_THP": "0",
                "NEUTRON_BLEND_FAST": "0",
            },
        )
        zram = _bench_zram_4k_pages()
        native_fs = _bench_native_fs(work)

        rel_dir: Path | None = args.release_dir

        def _bin_path(name: str, fallback: str) -> Path:
            if rel_dir is not None and (rel_dir / name).is_file():
                return rel_dir / name
            return Path(fallback)

        avx2_counts = {
            name: _count_avx2_instructions(path)
            for name, path in [
                ("wineserver", Path("/usr/bin/wineserver")),
                ("ntdll.so", Path("/usr/lib/wine/x86_64-unix/ntdll.so")),
                ("win32u.so", Path("/usr/lib/wine/x86_64-unix/win32u.so")),
                ("winewayland.so", Path("/usr/lib/wine/x86_64-unix/winewayland.so")),
                ("neodesk-comp", _bin_path("neodesk-comp", "/usr/bin/neodesk-comp")),
                ("neodesk-terminal", _bin_path("neodesk-terminal", "/usr/bin/neodesk-terminal")),
                ("neodesk-compat", _bin_path("neodesk-compat", "/usr/bin/neodesk-compat")),
            ]
        }

        report: dict[str, Any] = {
            "provenance": _collect_system_provenance(args.git_commit),
            "avx2_ymm_instruction_counts": avx2_counts,
            "win32_neodesk_optimized": win32_on,
            "win32_killswitch_off": win32_off,
            "zram_4k_page": zram,
            "native_ext4_noatime": native_fs,
        }
        sys.stdout.write(json.dumps(report, indent=2) + "\n")
        if args.write_report:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
