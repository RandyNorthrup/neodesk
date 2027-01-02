# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""NeoDesk OS head-to-head comparator benchmark suite (`TASK-PERF-COMPARE` / D3).

Measures real, reproducible, provenance-stamped performance of NeoDesk against installed Wayland
compositors (Sway, Labwc, Weston) on the exact same machine and kernel:

1. Isolated compositor cold-start (ms), idle PSS/RSS (MiB), idle CPU (%), context-switch wakeups/s,
   real `libwayland-client` `wl_display_roundtrip` latency (us), and native IPC round-trip (us).
2. Real hardware GPU 3D workloads on the host GPU (Vulkan `vkmark` + OpenGL `glmark2-wayland` +
   MangoHud per-frame CSV: Avg FPS, 1% Low FPS, 0.1% Low FPS, p50/p95/p99 frametime ms) across
   NeoDesk, Sway, Labwc, Weston, and live dual-monitor DRM NeoDesk Game Mode.
3. Full running live dual-monitor NeoDesk desktop footprint and `systemd-analyze` boot breakdown.

Writes JSON results to `reports/benchmarks-compare.json` and prints an apples-to-apples scoreboard.
"""

from __future__ import annotations

import argparse
import csv
import ctypes
import json
import os
import platform
import re
import shutil
import socket
import statistics
import struct
import subprocess
import tempfile
import time
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
REPORT_PATH = ROOT / "reports" / "benchmarks-compare.json"
KIB_PER_MIB = 1024.0
CLK_TCK = os.sysconf(os.sysconf_names["SC_CLK_TCK"])
IPC_WARMUP = 15
WL_WARMUP = 100
SWAY_IPC_HDR_LEN = 14
STAT_UTIME_IDX = 11
STAT_STIME_IDX = 12


def _percentile(samples: list[float], pct: float) -> float:
    if not samples:
        return 0.0
    ordered = sorted(samples)
    idx = min(len(ordered) - 1, max(0, round((pct / 100.0) * (len(ordered) - 1))))
    return ordered[idx]


def _run_cmd(
    argv: list[str], *, env: dict[str, str] | None = None, timeout: float = 30.0
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - fixed local benchmark binaries
        argv,
        env=env,
        check=False,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def _git(*args: str) -> str:
    res = _run_cmd(["/usr/bin/git", "-C", str(ROOT), *args], timeout=10.0)
    return res.stdout.strip() if res.returncode == 0 else "unknown"


def _cpu_model() -> str:
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "unknown"


def _gpu_and_mesa() -> tuple[str, str]:
    vkinfo = shutil.which("vulkaninfo")
    dev, drv = "", ""
    if vkinfo:
        res = _run_cmd([vkinfo, "--summary"], timeout=10.0)
        for line in res.stdout.splitlines():
            if "deviceName" in line and not dev:
                dev = line.split("=", 1)[1].strip()
            elif "driverInfo" in line and not drv:
                drv = line.split("=", 1)[1].strip()
    mesa = drv
    if not mesa and shutil.which("pacman"):
        res = _run_cmd(["/usr/bin/pacman", "-Q", "mesa"], timeout=5.0)
        if res.returncode == 0:
            mesa = res.stdout.strip()
    return (f"{dev} ({drv})" if dev and drv else (dev or "unknown")), (mesa or "unknown")


def _ac_online() -> bool | None:
    supply = Path("/sys/class/power_supply")
    if not supply.is_dir():
        return None
    for entry in sorted(supply.iterdir()):
        try:
            if (entry / "type").read_text(encoding="utf-8").strip() == "Mains":
                return (entry / "online").read_text(encoding="utf-8").strip() == "1"
        except OSError:
            continue
    return None


def _resolve_neodesk_comp(release_dir: Path | None) -> str:
    if release_dir is not None:
        candidate = release_dir / "neodesk-comp"
        if candidate.is_file():
            return str(candidate)
    default_rel = ROOT / "target" / "release" / "neodesk-comp"
    if default_rel.is_file():
        return str(default_rel)
    return "/usr/bin/neodesk-comp"


_NEODESK_COMP_BIN = "/usr/bin/neodesk-comp"


def _proc_mem_mib(pid: int) -> dict[str, float]:
    rss_kib = 0.0
    pss_kib = 0.0
    try:
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text(encoding="utf-8").splitlines():
            if line.startswith("Rss:"):
                rss_kib = float(line.split()[1])
            elif line.startswith("Pss:"):
                pss_kib = float(line.split()[1])
    except OSError:
        try:
            for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
                if line.startswith("VmRSS:"):
                    rss_kib = float(line.split()[1])
                    pss_kib = rss_kib
        except OSError:
            pass
    return {"pss_mib": round(pss_kib / KIB_PER_MIB, 2), "rss_mib": round(rss_kib / KIB_PER_MIB, 2)}


def _proc_cpu_ticks(pid: int) -> int:
    try:
        raw = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
        rest = raw.rsplit(")", 1)[1].split()
        return int(rest[STAT_UTIME_IDX]) + int(rest[STAT_STIME_IDX])
    except OSError, IndexError, ValueError:
        return 0


def _proc_ctxt_switches(pid: int) -> int:
    total = 0
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith(("voluntary_ctxt_switches:", "nonvoluntary_ctxt_switches:")):
                total += int(line.split()[1])
    except OSError, ValueError:
        pass
    return total


def _measure_idle(pids: list[int], duration_s: float = 2.0) -> dict[str, float]:
    t0 = time.monotonic()
    cpu0 = sum(_proc_cpu_ticks(p) for p in pids)
    sw0 = sum(_proc_ctxt_switches(p) for p in pids)
    time.sleep(duration_s)
    dt = max(time.monotonic() - t0, 0.001)
    cpu1 = sum(_proc_cpu_ticks(p) for p in pids)
    sw1 = sum(_proc_ctxt_switches(p) for p in pids)
    mem_pss = sum(_proc_mem_mib(p)["pss_mib"] for p in pids)
    mem_rss = sum(_proc_mem_mib(p)["rss_mib"] for p in pids)
    cpu_pct = ((cpu1 - cpu0) / CLK_TCK) / dt * 100.0
    wakeups_s = max(0, sw1 - sw0) / dt
    return {
        "pss_mib": round(mem_pss, 2),
        "rss_mib": round(mem_rss, 2),
        "idle_cpu_pct": round(cpu_pct, 3),
        "wakeups_per_s": round(wakeups_s, 1),
    }


def _wayland_roundtrip_us(runtime_dir: str, wayland_display: str, runs: int = 200) -> dict[str, float] | None:
    try:
        wl = ctypes.CDLL("libwayland-client.so.0")
        wl.wl_display_connect.restype = ctypes.c_void_p
        wl.wl_display_connect.argtypes = [ctypes.c_char_p]
        wl.wl_display_roundtrip.restype = ctypes.c_int
        wl.wl_display_roundtrip.argtypes = [ctypes.c_void_p]
        wl.wl_display_disconnect.argtypes = [ctypes.c_void_p]
    except OSError:
        return None
    old_rt = os.environ.get("XDG_RUNTIME_DIR")
    os.environ["XDG_RUNTIME_DIR"] = runtime_dir
    try:
        disp = wl.wl_display_connect(wayland_display.encode("utf-8"))
        if not disp:
            return None
        try:
            for _ in range(WL_WARMUP):
                wl.wl_display_roundtrip(disp)
            samples = []
            for _ in range(runs):
                t0 = time.perf_counter_ns()
                rc = wl.wl_display_roundtrip(disp)
                t1 = time.perf_counter_ns()
                if rc < 0:
                    return None
                samples.append((t1 - t0) / 1000.0)
            return {
                "p50_us": round(statistics.median(samples), 1),
                "p95_us": round(_percentile(samples, 95.0), 1),
                "p99_us": round(_percentile(samples, 99.0), 1),
            }
        finally:
            wl.wl_display_disconnect(disp)
    finally:
        if old_rt is None:
            os.environ.pop("XDG_RUNTIME_DIR", None)
        else:
            os.environ["XDG_RUNTIME_DIR"] = old_rt


def _neodesk_ipc_ping_us(sock_path: str, runs: int = 200) -> dict[str, float]:
    samples = []
    for i in range(runs + IPC_WARMUP):
        t0 = time.perf_counter_ns()
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.connect(sock_path)
            sock.sendall(b'{"cmd":"ping"}\n')
            sock.shutdown(socket.SHUT_WR)
            _ = sock.recv(4096)
        t1 = time.perf_counter_ns()
        if i >= IPC_WARMUP:
            samples.append((t1 - t0) / 1000.0)
    return {
        "p50_us": round(statistics.median(samples), 1),
        "p95_us": round(_percentile(samples, 95.0), 1),
        "p99_us": round(_percentile(samples, 99.0), 1),
    }


def _sway_ipc_ping_us(sock_path: str, runs: int = 200) -> dict[str, float]:
    msg = b"i3-ipc" + struct.pack("<II", 0, 7)
    samples = []
    for i in range(runs + IPC_WARMUP):
        t0 = time.perf_counter_ns()
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.connect(sock_path)
            sock.sendall(msg)
            hdr = sock.recv(SWAY_IPC_HDR_LEN)
            if len(hdr) == SWAY_IPC_HDR_LEN:
                rem = struct.unpack("<I", hdr[6:10])[0]
                while rem > 0:
                    chunk = sock.recv(min(rem, 4096))
                    if not chunk:
                        break
                    rem -= len(chunk)
        t1 = time.perf_counter_ns()
        if i >= IPC_WARMUP:
            samples.append((t1 - t0) / 1000.0)
    return {
        "p50_us": round(statistics.median(samples), 1),
        "p95_us": round(_percentile(samples, 95.0), 1),
        "p99_us": round(_percentile(samples, 99.0), 1),
    }


def _compositor_command(
    name: str,
    work: Path,
    renderer: str,
    env: dict[str, str],
    meta: dict[str, str],
) -> list[str]:
    run_dir = Path(meta["runtime_dir"])
    if name == "neodesk":
        ipc_sock = str(run_dir / "neodesk-comp.sock")
        ev_sock = str(run_dir / "neodesk-comp-events.sock")
        meta["ipc_sock"] = ipc_sock
        if renderer == "gpu":
            env["NEODESK_HEADLESS_GPU"] = "1"
        return [
            _NEODESK_COMP_BIN,
            "--headless",
            "--width",
            "1280",
            "--height",
            "720",
            "--scale",
            "1",
            "--socket",
            "wayland-1",
            "--ipc-socket",
            ipc_sock,
            "--events-socket",
            ev_sock,
        ]
    if name == "sway":
        cfg = work / "sway.cfg"
        cfg.write_text("output HEADLESS-1 resolution 1280x720\n", encoding="utf-8")
        env["WLR_BACKENDS"] = "headless"
        env["WLR_RENDERER"] = "gles2" if renderer == "gpu" else "pixman"
        env["WLR_LIBINPUT_NO_DEVICES"] = "1"
        return ["/usr/bin/sway", "-c", str(cfg)]
    if name == "labwc":
        env["WLR_BACKENDS"] = "headless"
        env["WLR_RENDERER"] = "gles2" if renderer == "gpu" else "pixman"
        env["WLR_LIBINPUT_NO_DEVICES"] = "1"
        return ["/usr/bin/labwc"]
    if name == "weston":
        cfg = work / "weston.ini"
        cfg.write_text("[core]\nidle-time=0\n", encoding="utf-8")
        argv = [
            "/usr/bin/weston",
            "--backend=headless-backend.so",
            f"--config={cfg}",
            "--width=1280",
            "--height=720",
            "--socket=wayland-1",
        ]
        if renderer == "gpu":
            argv.append("--use-gl")
        return argv
    msg = f"unknown compositor {name}"
    raise ValueError(msg)


def _wait_for_socket(
    name: str,
    proc: subprocess.Popen[bytes],
    run_dir: Path,
    meta: dict[str, str],
) -> str:
    deadline = time.monotonic() + 8.0
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            msg = f"{name} exited early ({proc.returncode})"
            raise RuntimeError(msg)
        cands = [p.name for p in run_dir.glob("wayland-*") if not p.name.endswith(".lock")]
        if cands:
            wl_sock = min(cands)
            if name == "sway":
                sways = list(run_dir.glob("sway-ipc.*.sock"))
                if not sways:
                    time.sleep(0.005)
                    continue
                meta["sway_sock"] = str(sways[0])
            elif name == "neodesk" and not Path(meta["ipc_sock"]).exists():
                time.sleep(0.005)
                continue
            return wl_sock
        time.sleep(0.005)
    proc.terminate()
    msg = f"{name} timed out waiting for Wayland socket"
    raise RuntimeError(msg)


def _spawn_compositor(
    name: str,
    work: Path,
    renderer: str = "default",
) -> tuple[subprocess.Popen[bytes], str, dict[str, str], float]:
    run_dir = work / f"run-{name}"
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True)
    run_dir.chmod(0o700)

    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(work),
        "USER": os.environ.get("USER", "randy"),
        "XDG_RUNTIME_DIR": str(run_dir),
        "XDG_CONFIG_HOME": str(work / "cfg"),
        "XDG_DATA_HOME": str(work / "data"),
        "XDG_STATE_HOME": str(work / "state"),
        "XDG_CACHE_HOME": str(work / "cache"),
    }
    for d in ("cfg", "data", "state", "cache"):
        (work / d).mkdir(exist_ok=True)

    meta: dict[str, str] = {"runtime_dir": str(run_dir)}
    argv = _compositor_command(name, work, renderer, env, meta)
    t0 = time.perf_counter()
    proc = subprocess.Popen(  # noqa: S603 - validated local compositor argv
        argv,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    wl_sock = _wait_for_socket(name, proc, run_dir, meta)
    startup_ms = (time.perf_counter() - t0) * 1000.0
    meta["wayland_display"] = wl_sock
    return proc, wl_sock, meta, startup_ms


def _stop_proc(proc: subprocess.Popen[bytes]) -> None:
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=3.0)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=2.0)


def bench_isolated_compositors(work: Path) -> dict[str, Any]:
    """Measure cold-start, idle memory/CPU/wakeups, and Wayland/IPC latency across compositors."""
    results: dict[str, Any] = {}
    for name in ("sway", "labwc", "weston", "neodesk"):
        if name != "neodesk" and not shutil.which(name):
            continue
        startups = []
        for _ in range(5):
            proc, _, _, ms = _spawn_compositor(name, work, renderer="default")
            startups.append(ms)
            _stop_proc(proc)
            time.sleep(0.05)

        proc, wl_disp, meta, _ = _spawn_compositor(name, work, renderer="default")
        try:
            time.sleep(1.5)
            idle = _measure_idle([proc.pid], duration_s=2.0)
            wl_rt = _wayland_roundtrip_us(meta["runtime_dir"], wl_disp, runs=200)
            ipc_rt = None
            if name == "neodesk":
                ipc_rt = _neodesk_ipc_ping_us(meta["ipc_sock"], runs=200)
            elif name == "sway" and "sway_sock" in meta:
                ipc_rt = _sway_ipc_ping_us(meta["sway_sock"], runs=200)
            results[name] = {
                "cold_start_p50_ms": round(statistics.median(startups), 2),
                "cold_start_min_ms": round(min(startups), 2),
                **idle,
                "wayland_roundtrip": wl_rt,
                "ipc_roundtrip": ipc_rt,
            }
        finally:
            _stop_proc(proc)
    return results


def _parse_scores(output: str, score_label: str) -> dict[str, float]:
    scenes: dict[str, float] = {}
    score = 0.0
    for line in output.splitlines():
        m = re.match(r"\[([^\]]+)\].*FPS:\s*([0-9.]+)\s+FrameTime:\s*([0-9.]+)", line.strip())
        if m:
            scenes[m.group(1)] = float(m.group(2))
        sm = re.search(rf"{re.escape(score_label)}:\s*([0-9.]+)", line)
        if sm:
            score = float(sm.group(1))
    scenes["score"] = score
    return scenes


def _cpu_temp_c() -> float | None:
    for p in sorted(Path("/sys/class/hwmon").glob("hwmon*/temp1_input")):
        try:
            name = (p.parent / "name").read_text(encoding="utf-8").strip()
            if name in ("coretemp", "k10temp", "zenpower", "x86_pkg_temp", "acpitz"):
                return round(int(p.read_text(encoding="utf-8").strip()) / 1000.0, 1)
        except OSError:
            continue
    return None


def _thermal_cooldown(target_c: float = 62.0, max_wait_s: float = 45.0) -> float | None:
    deadline = time.monotonic() + max_wait_s
    temp = _cpu_temp_c()
    while temp is not None and temp > target_c and time.monotonic() < deadline:
        time.sleep(0.5)
        temp = _cpu_temp_c()
    return temp


def _parse_mangohud_csv(mh_dir: Path) -> dict[str, float]:
    summary_files = list(mh_dir.glob("*_summary.csv"))
    detail_files = [p for p in mh_dir.glob("*.csv") if not p.name.endswith("_summary.csv")]
    out: dict[str, float] = {}
    if summary_files:
        with summary_files[0].open("r", encoding="utf-8") as fh:
            rows = list(csv.DictReader(fh))
            if rows:
                row = rows[0]
                out["avg_fps"] = round(float(row.get("Average FPS", 0.0)), 1)
                out["fps_1pct_low"] = round(float(row.get("1% Min FPS", 0.0)), 1)
                out["fps_0_1pct_low"] = round(float(row.get("0.1% Min FPS", 0.0)), 1)
    if detail_files:
        lines = detail_files[0].read_text(encoding="utf-8").splitlines()
        hdr_idx = next((i for i, line in enumerate(lines) if line.startswith("fps,frametime")), None)
        if hdr_idx is not None:
            frametimes: list[float] = []
            for row in csv.DictReader(lines[hdr_idx:]):
                ft = row.get("frametime")
                if ft:
                    try:
                        val = float(ft)
                        if val > 0:
                            frametimes.append(val)
                    except ValueError:
                        pass
            if frametimes:
                out["frame_count"] = float(len(frametimes))
                out["frametime_p50_ms"] = round(statistics.median(frametimes), 3)
                out["frametime_p95_ms"] = round(_percentile(frametimes, 95.0), 3)
                out["frametime_p99_ms"] = round(_percentile(frametimes, 99.0), 3)
    return out


def _run_mangohud_frametimes(
    runtime_dir: str,
    wayland_display: str,
    work: Path,
    tag: str,
    *,
    use_gamemoderun: bool = False,
) -> dict[str, float]:
    mh_dir = work / f"mh-{tag}"
    if mh_dir.exists():
        shutil.rmtree(mh_dir)
    mh_dir.mkdir(parents=True)
    mh_cfg = work / f"mh-{tag}.conf"
    mh_cfg.write_text(
        f"fps_only\noutput_folder={mh_dir}\nautostart_log=1\nlog_duration=4\nlog_interval=0\nfps_limit=0\n",
        encoding="utf-8",
    )
    env = os.environ.copy()
    env["XDG_RUNTIME_DIR"] = runtime_dir
    env["WAYLAND_DISPLAY"] = wayland_display
    env["MANGOHUD_CONFIGFILE"] = str(mh_cfg)
    env.pop("DISPLAY", None)
    mh_bin = shutil.which("mangohud") or "/usr/bin/mangohud"
    vk_bin = shutil.which("vkmark") or "/usr/bin/vkmark"
    cmd = [mh_bin, vk_bin, "--winsys", "wayland", "-s", "1280x720", "-p", "immediate", "-b", "desktop:duration=6.5"]
    gm_bin = shutil.which("gamemoderun")
    if use_gamemoderun and gm_bin:
        cmd = [gm_bin, *cmd]
    _run_cmd(cmd, env=env, timeout=45.0)
    return _parse_mangohud_csv(mh_dir)


def _run_gpu_suite(
    runtime_dir: str,
    wayland_display: str,
    work: Path,
    tag: str,
    *,
    use_gamemoderun: bool = False,
) -> dict[str, Any]:
    start_temp = _thermal_cooldown(target_c=62.0, max_wait_s=45.0)
    env = os.environ.copy()
    env["XDG_RUNTIME_DIR"] = runtime_dir
    env["WAYLAND_DISPLAY"] = wayland_display
    env.pop("DISPLAY", None)

    gm_bin = shutil.which("gamemoderun")
    prefix = [gm_bin] if (use_gamemoderun and gm_bin) else []
    vk_bin = shutil.which("vkmark") or "/usr/bin/vkmark"
    gl_bin = shutil.which("glmark2-wayland") or "/usr/bin/glmark2-wayland"

    vk_cmd = [
        *prefix,
        vk_bin,
        "--winsys",
        "wayland",
        "-s",
        "1280x720",
        "-p",
        "immediate",
        "-b",
        "vertex:duration=2.5",
        "-b",
        "texture:duration=2.5",
        "-b",
        "shading:duration=2.5",
        "-b",
        "desktop:duration=2.5",
    ]
    vk_res = _run_cmd(vk_cmd, env=env, timeout=60.0)
    vk_scores = _parse_scores(vk_res.stdout + "\n" + vk_res.stderr, "vkmark Score")

    gl_cmd = [
        *prefix,
        gl_bin,
        "-s",
        "1280x720",
        "-b",
        "build:duration=2.5",
        "-b",
        "texture:duration=2.5",
        "-b",
        "shading:duration=2.5",
    ]
    gl_res = _run_cmd(gl_cmd, env=env, timeout=60.0)
    gl_scores = _parse_scores(gl_res.stdout + "\n" + gl_res.stderr, "glmark2 Score")

    pacing = _run_mangohud_frametimes(runtime_dir, wayland_display, work, tag, use_gamemoderun=use_gamemoderun)
    return {
        "start_cpu_temp_c": start_temp,
        "end_cpu_temp_c": _cpu_temp_c(),
        "gamemoderun": use_gamemoderun,
        "vkmark": vk_scores,
        "glmark2": gl_scores,
        "vulkan_desktop_pacing": pacing,
    }


def _set_live_gamemode(sock_path: str, *, enabled: bool) -> None:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.connect(sock_path)
        sock.sendall((json.dumps({"cmd": "set_game_mode", "enabled": enabled}) + "\n").encode())
        sock.shutdown(socket.SHUT_WR)
        _ = sock.recv(4096)


def _set_scx_lavd(*, enabled: bool) -> bool:
    mode = "lavd" if enabled else "default"
    sudo_bin = shutil.which("sudo") or "/usr/bin/sudo"
    res = _run_cmd([sudo_bin, "-n", "/usr/lib/neodesk/neodesk-helper", "sched-mode", mode], timeout=15.0)
    if res.returncode != 0:
        return False
    target = "enabled" if enabled else "disabled"
    for _ in range(30):
        try:
            if Path("/sys/kernel/sched_ext/state").read_text(encoding="utf-8").strip() == target:
                return True
        except OSError:
            return False
        time.sleep(0.25)
    return False


def _resolve_live_session() -> tuple[str, str, str]:
    uid_rt = f"/run/user/{os.getuid()}"
    live_rt = os.environ.get("XDG_RUNTIME_DIR", uid_rt)
    if not (Path(live_rt) / "neodesk-comp.sock").exists() and (Path(uid_rt) / "neodesk-comp.sock").exists():
        live_rt = uid_rt
    live_wl = os.environ.get("WAYLAND_DISPLAY", "wayland-1")
    if not (Path(live_rt) / live_wl).exists() and (Path(live_rt) / "wayland-1").exists():
        live_wl = "wayland-1"
    live_sock = os.environ.get("NEODESK_COMP_SOCKET", f"{live_rt}/neodesk-comp.sock")
    if not Path(live_sock).exists() and (Path(live_rt) / "neodesk-comp.sock").exists():
        live_sock = f"{live_rt}/neodesk-comp.sock"
    return live_rt, live_wl, live_sock


def _bench_headless_gpu_session(
    name: str,
    work: Path,
    tag: str,
    *,
    use_gamemoderun: bool,
    enable_lavd: bool = False,
) -> dict[str, Any]:
    lavd_active = _set_scx_lavd(enabled=True) if enable_lavd else False
    try:
        proc, wl_disp, meta, _ = _spawn_compositor(name, work, renderer="gpu")
        try:
            time.sleep(0.6)
            res = _run_gpu_suite(meta["runtime_dir"], wl_disp, work, tag, use_gamemoderun=use_gamemoderun)
            if enable_lavd:
                res["scx_lavd_active"] = lavd_active
            return res
        finally:
            _stop_proc(proc)
    except (OSError, RuntimeError, ValueError) as err:
        return {"error": str(err)}
    finally:
        if lavd_active:
            _set_scx_lavd(enabled=False)


def bench_gpu_comparators(work: Path) -> dict[str, Any]:
    """Run identical 1280x720 Vulkan + OpenGL + MangoHud frametime benchmarks across sessions."""
    results: dict[str, Any] = {}
    live_rt, live_wl, live_sock = _resolve_live_session()

    # Strictly fair order: run competitors BEFORE NeoDesk at equalized starting temperature with
    # IDENTICAL flags (use_gamemoderun=False) so NeoDesk never receives any thermal or flag advantage.
    for name in ("sway", "labwc", "weston", "neodesk"):
        if name != "neodesk" and not shutil.which(name):
            continue
        print(f"  -> Running strict apples-to-apples GPU suite on {name} (headless GPU 1280x720)...", flush=True)
        results[f"{name}_headless_gpu"] = _bench_headless_gpu_session(
            name,
            work,
            f"{name}-gpu",
            use_gamemoderun=False,
        )

    # Separately benchmark NeoDesk's full Gaming Stack (gamemoderun + scx_lavd BPF scheduler) vs stock.
    print("  -> Running NeoDesk Gaming Stack (headless GPU + gamemoderun + scx_lavd)...", flush=True)
    results["neodesk_gamestack_gpu"] = _bench_headless_gpu_session(
        "neodesk",
        work,
        "neodesk-gamestack",
        use_gamemoderun=True,
        enable_lavd=True,
    )

    if (Path(live_rt) / live_wl).exists() and Path(live_sock).exists():
        print(
            "  -> Running GPU suite on LIVE Dual-Monitor DRM NeoDesk (Game Mode + scx_lavd + gamemoderun)...",
            flush=True,
        )
        lavd_on = _set_scx_lavd(enabled=True)
        _set_live_gamemode(live_sock, enabled=True)
        time.sleep(0.5)
        try:
            gm_lavd = _run_gpu_suite(live_rt, live_wl, work, "nd-live-gm", use_gamemoderun=True)
            gm_lavd["scx_lavd_active"] = lavd_on
            results["neodesk_live_drm_gamemode"] = gm_lavd
        finally:
            _set_live_gamemode(live_sock, enabled=False)
            if lavd_on:
                _set_scx_lavd(enabled=False)
    return results


def measure_live_desktop_footprint() -> dict[str, Any]:
    """Measure combined PSS, RSS, idle CPU %, and wakeups/s of the running NeoDesk desktop."""
    procs: dict[str, Any] = {}
    pids: list[int] = []
    pgrep = shutil.which("pgrep") or "/usr/bin/pgrep"
    for name in ("neodesk-comp", "neodesk-bar", "neodesk-shell"):
        res = _run_cmd([pgrep, "-x", name], timeout=5.0)
        found = [int(x) for x in res.stdout.split() if x.isdigit()]
        if found:
            pid = found[0]
            pids.append(pid)
            procs[name] = {"pid": pid, **_proc_mem_mib(pid)}
    combined = _measure_idle(pids, duration_s=2.5) if pids else {}
    return {"processes": procs, "combined": combined}


def measure_boot_timings() -> dict[str, Any]:
    """Record host kernel, initrd, and userspace boot phase timings from systemd-analyze."""
    sa = shutil.which("systemd-analyze") or "/usr/bin/systemd-analyze"
    res = _run_cmd([sa, "time"], timeout=10.0)
    cc = _run_cmd([sa, "critical-chain", "basic.target"], timeout=10.0)
    return {
        "systemd_analyze_time": res.stdout.strip(),
        "basic_target_chain": cc.stdout.strip().splitlines()[:6],
    }


def _print_scoreboard(isolated: dict[str, Any], gpu: dict[str, Any], live_session: dict[str, Any]) -> None:
    print("\n================ COMPOSITOR HEAD-TO-HEAD ================")
    hdr = f"{'Compositor':<12} {'Start(ms)':>10} {'PSS(MiB)':>9} {'RSS(MiB)':>9} {'IdleCPU%':>9}"
    print(f"{hdr} {'Wake/s':>8} {'WL_RT p50':>10} {'IPC p50':>9}")
    for name, data in isolated.items():
        wl = (data.get("wayland_roundtrip") or {}).get("p50_us", "-")
        ipc = (data.get("ipc_roundtrip") or {}).get("p50_us", "-")
        left = f"{name:<12} {data['cold_start_p50_ms']:>10.2f} {data['pss_mib']:>9.2f} {data['rss_mib']:>9.2f}"
        print(f"{left} {data['idle_cpu_pct']:>9.3f} {data['wakeups_per_s']:>8.1f} {wl!s:>10} {ipc!s:>9}")

    print("\n================ GPU 3D GAMING HEAD-TO-HEAD ================")
    print(f"{'Session':<24} {'vkmark':>8} {'glmark2':>8} {'AvgFPS':>8} {'1%Low':>8} {'0.1%Low':>8} {'p99(ms)':>8}")
    for name, data in gpu.items():
        if "error" in data:
            print(f"{name:<24} ERROR: {data['error']}")
            continue
        vk = data.get("vkmark", {}).get("score", 0.0)
        gl = data.get("glmark2", {}).get("score", 0.0)
        pc = data.get("vulkan_desktop_pacing", {})
        avg = pc.get("avg_fps", 0.0)
        low1 = pc.get("fps_1pct_low", 0.0)
        low01 = pc.get("fps_0_1pct_low", 0.0)
        p99 = pc.get("frametime_p99_ms", 0.0)
        print(f"{name:<24} {vk:>8.0f} {gl:>8.0f} {avg:>8.1f} {low1:>8.1f} {low01:>8.1f} {p99:>8.3f}")

    print(f"\nLive Dual-Monitor NeoDesk Full Session: {live_session['combined']}")


def main() -> int:
    """Run all comparator benchmarks and write the provenance-stamped JSON report."""
    global _NEODESK_COMP_BIN  # noqa: PLW0603 - configured once from CLI --release-dir
    parser = argparse.ArgumentParser(description="NeoDesk head-to-head comparator benchmark suite")
    parser.add_argument("--output", type=Path, default=REPORT_PATH)
    parser.add_argument("--release-dir", type=Path, default=None, help="directory containing release neodesk-comp")
    parser.add_argument(
        "--git-commit", type=str, default=None, help="override provenance git_commit for archive builds"
    )
    args = parser.parse_args()
    _NEODESK_COMP_BIN = _resolve_neodesk_comp(args.release_dir)

    with tempfile.TemporaryDirectory(prefix="neodesk-cmp-") as tmp:
        work = Path(tmp)
        print(f"==> Using neodesk-comp: {_NEODESK_COMP_BIN}", flush=True)
        print("==> [1/4] Benchmarking isolated compositors (Sway vs Labwc vs Weston vs NeoDesk)...", flush=True)
        isolated = bench_isolated_compositors(work)
        print("==> [2/4] Benchmarking real GPU Vulkan + OpenGL + MangoHud frametimes...", flush=True)
        gpu = bench_gpu_comparators(work)
        print("==> [3/4] Measuring full live dual-monitor NeoDesk session footprint...", flush=True)
        live_session = measure_live_desktop_footprint()
        print("==> [4/4] Recording systemd-analyze boot phase timings...", flush=True)
        boot = measure_boot_timings()

    gpu_str, mesa_str = _gpu_and_mesa()
    report = {
        "provenance": {
            "measured_at_utc": datetime.now(UTC).isoformat(timespec="seconds"),
            "git_commit": args.git_commit or _git("rev-parse", "HEAD"),
            "kernel": platform.uname().release,
            "cpu": _cpu_model(),
            "cores": os.cpu_count(),
            "gpu": gpu_str,
            "mesa": mesa_str,
            "ac_power": _ac_online(),
            "neodesk_comp_bin": _NEODESK_COMP_BIN,
        },
        "isolated_compositors": isolated,
        "gpu_workloads": gpu,
        "live_neodesk_session": live_session,
        "boot_timings": boot,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    _print_scoreboard(isolated, gpu, live_session)
    print(f"Report written to {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
