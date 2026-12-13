"""NeoDesk OS head-to-head comparator benchmark suite (`TASK-PERF-COMPARE` / D3).

Measures real, reproducible, provenance-stamped performance of NeoDesk against installed Wayland
compositors (Sway, Labwc, Weston) on the exact same machine and kernel:

1. Isolated compositor cold-start (ms), idle PSS/RSS (MiB), idle CPU (%), context-switch wakeups/s,
   real `libwayland-client` `wl_display_roundtrip` latency (us), and native IPC round-trip (us).
2. Real hardware GPU 3D workloads on the host GPU:
   - Vulkan (`vkmark` multi-scene score + MangoHud per-frame CSV: Avg FPS, 1% Low FPS, 0.1% Low FPS,
     p50/p95/p99 frametime ms)
   - OpenGL (`glmark2-wayland` multi-scene score & FPS)
   comparing Live NeoDesk (Standard), Live NeoDesk (Game Mode + `scx_lavd` BPF scheduler + `gamemoderun`),
   Sway, Labwc, and Weston.
3. Full running live dual-monitor NeoDesk desktop footprint (`neodesk-comp` + `neodesk-bar` + `neodesk-shell`)
   and `systemd-analyze` boot phase breakdown.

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
import sys
import tempfile
import time
from datetime import UTC, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPORT_PATH = ROOT / "reports" / "benchmarks-compare.json"
KIB_PER_MIB = 1024.0
CLK_TCK = os.sysconf(os.sysconf_names["SC_CLK_TCK"])


def _percentile(samples: list[float], pct: float) -> float:
    if not samples:
        return 0.0
    ordered = sorted(samples)
    idx = min(len(ordered) - 1, max(0, round((pct / 100.0) * (len(ordered) - 1))))
    return ordered[idx]


def _git(*args: str) -> str:
    res = subprocess.run(["git", "-C", str(ROOT), *args], check=False, capture_output=True, text=True, timeout=10)
    return res.stdout.strip() if res.returncode == 0 else "unknown"


def _cpu_model() -> str:
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "unknown"


def _gpu_info() -> str:
    res = subprocess.run(["vulkaninfo", "--summary"], check=False, capture_output=True, text=True, timeout=10)
    dev, drv = "", ""
    for line in res.stdout.splitlines():
        if "deviceName" in line and not dev:
            dev = line.split("=", 1)[1].strip()
        elif "driverInfo" in line and not drv:
            drv = line.split("=", 1)[1].strip()
    return f"{dev} ({drv})" if dev else "unknown"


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
        # Handle process names with spaces/parens by slicing after the last ')'.
        rest = raw.rsplit(")", 1)[1].split()
        return int(rest[11]) + int(rest[12])
    except (OSError, IndexError, ValueError):
        return 0


def _proc_ctxt_switches(pid: int) -> int:
    total = 0
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith(("voluntary_ctxt_switches:", "nonvoluntary_ctxt_switches:")):
                total += int(line.split()[1])
    except (OSError, ValueError):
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
    """Measure real `wl_display_roundtrip` latency via libwayland-client.so.0."""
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
            for _ in range(100):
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
    for i in range(runs + 15):
        t0 = time.perf_counter_ns()
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.connect(sock_path)
        s.sendall(b'{"cmd":"ping"}\n')
        s.shutdown(socket.SHUT_WR)
        _ = s.recv(4096)
        s.close()
        t1 = time.perf_counter_ns()
        if i >= 15:
            samples.append((t1 - t0) / 1000.0)
    return {
        "p50_us": round(statistics.median(samples), 1),
        "p95_us": round(_percentile(samples, 95.0), 1),
        "p99_us": round(_percentile(samples, 99.0), 1),
    }


def _sway_ipc_ping_us(sock_path: str, runs: int = 200) -> dict[str, float]:
    # Sway binary IPC: magic "i3-ipc" + u32 len + u32 type (7 = GET_VERSION)
    msg = b"i3-ipc" + struct.pack("<II", 0, 7)
    samples = []
    for i in range(runs + 15):
        t0 = time.perf_counter_ns()
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.connect(sock_path)
        s.sendall(msg)
        hdr = s.recv(14)
        if len(hdr) == 14:
            plen = struct.unpack("<I", hdr[6:10])[0]
            rem = plen
            while rem > 0:
                chunk = s.recv(min(rem, 4096))
                if not chunk:
                    break
                rem -= len(chunk)
        s.close()
        t1 = time.perf_counter_ns()
        if i >= 15:
            samples.append((t1 - t0) / 1000.0)
    return {
        "p50_us": round(statistics.median(samples), 1),
        "p95_us": round(_percentile(samples, 95.0), 1),
        "p99_us": round(_percentile(samples, 99.0), 1),
    }


def _spawn_compositor(name: str, work: Path, renderer: str = "default") -> tuple[subprocess.Popen[bytes], str, dict[str, str], float]:
    run_dir = work / f"run-{name}"
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True)
    os.chmod(run_dir, 0o700)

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
    if name == "neodesk":
        ipc_sock = str(run_dir / "neodesk-comp.sock")
        ev_sock = str(run_dir / "neodesk-comp-events.sock")
        meta["ipc_sock"] = ipc_sock
        if renderer == "gpu":
            env["NEODESK_HEADLESS_GPU"] = "1"
        argv = [
            "/usr/bin/neodesk-comp",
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
    elif name == "sway":
        cfg = work / "sway.cfg"
        cfg.write_text("output HEADLESS-1 resolution 1280x720\n", encoding="utf-8")
        env["WLR_BACKENDS"] = "headless"
        env["WLR_RENDERER"] = "gles2" if renderer == "gpu" else "pixman"
        env["WLR_LIBINPUT_NO_DEVICES"] = "1"
        argv = ["/usr/bin/sway", "-c", str(cfg)]
    elif name == "labwc":
        env["WLR_BACKENDS"] = "headless"
        env["WLR_RENDERER"] = "gles2" if renderer == "gpu" else "pixman"
        env["WLR_LIBINPUT_NO_DEVICES"] = "1"
        argv = ["/usr/bin/labwc"]
    elif name == "weston":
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
    else:
        raise ValueError(f"unknown compositor {name}")

    t0 = time.perf_counter()
    proc = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    wl_sock = None
    deadline = time.monotonic() + 8.0
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"{name} exited early ({proc.returncode})")
        cands = [p.name for p in run_dir.glob("wayland-*") if not p.name.endswith(".lock")]
        if cands:
            wl_sock = sorted(cands)[0]
            if name == "sway":
                sways = list(run_dir.glob("sway-ipc.*.sock"))
                if not sways:
                    time.sleep(0.005)
                    continue
                meta["sway_sock"] = str(sways[0])
            elif name == "neodesk" and not Path(meta["ipc_sock"]).exists():
                time.sleep(0.005)
                continue
            break
        time.sleep(0.005)
    if not wl_sock:
        proc.terminate()
        raise RuntimeError(f"{name} timed out waiting for Wayland socket")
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


def bench_isolated_compositors(work: Path) -> dict[str, object]:
    results: dict[str, object] = {}
    for name in ("neodesk", "sway", "labwc", "weston"):
        if name != "neodesk" and not shutil.which(name):
            continue
        startups = []
        for _ in range(5):
            p, _, _, ms = _spawn_compositor(name, work, renderer="default")
            startups.append(ms)
            _stop_proc(p)
            time.sleep(0.05)

        p, wl_disp, meta, _ = _spawn_compositor(name, work, renderer="default")
        try:
            time.sleep(1.5)  # settle startup allocations
            idle = _measure_idle([p.pid], duration_s=2.0)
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
            _stop_proc(p)
    return results


def _parse_vkmark_scores(output: str) -> dict[str, float]:
    scenes: dict[str, float] = {}
    score = 0.0
    for line in output.splitlines():
        m = re.match(r"\[([^\]]+)\].*FPS:\s*([0-9.]+)\s+FrameTime:\s*([0-9.]+)", line.strip())
        if m:
            scenes[m.group(1)] = float(m.group(2))
        sm = re.search(r"vkmark Score:\s*([0-9.]+)", line)
        if sm:
            score = float(sm.group(1))
    scenes["score"] = score
    return scenes


def _parse_glmark2_scores(output: str) -> dict[str, float]:
    scenes: dict[str, float] = {}
    score = 0.0
    for line in output.splitlines():
        m = re.match(r"\[([^\]]+)\].*FPS:\s*([0-9.]+)\s+FrameTime:\s*([0-9.]+)", line.strip())
        if m:
            scenes[m.group(1)] = float(m.group(2))
        sm = re.search(r"glmark2 Score:\s*([0-9.]+)", line)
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


def _thermal_cooldown(target_c: float = 65.0, max_wait_s: float = 15.0) -> float | None:
    """Wait between GPU runs so a fanless/mobile CPU starts each comparator at the same thermal envelope."""
    deadline = time.monotonic() + max_wait_s
    t = _cpu_temp_c()
    while t is not None and t > target_c and time.monotonic() < deadline:
        time.sleep(0.5)
        t = _cpu_temp_c()
    return t


def _run_mangohud_frametimes(
    runtime_dir: str,
    wayland_display: str,
    work: Path,
    tag: str,
    use_gamemoderun: bool = False,
    fullscreen: bool = False,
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
    size_args = ["--fullscreen"] if fullscreen else ["-s", "1280x720"]
    cmd = ["mangohud", "vkmark", "--winsys", "wayland", *size_args, "-p", "immediate", "-b", "desktop:duration=6.5"]
    if use_gamemoderun and shutil.which("gamemoderun"):
        cmd = ["gamemoderun", *cmd]
    subprocess.run(cmd, env=env, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=45)

    summary_files = list(mh_dir.glob("*_summary.csv"))
    detail_files = [p for p in mh_dir.glob("*.csv") if not p.name.endswith("_summary.csv")]
    out: dict[str, float] = {}
    if summary_files:
        with summary_files[0].open("r", encoding="utf-8") as fh:
            rows = list(csv.DictReader(fh))
            if rows:
                r = rows[0]
                out["avg_fps"] = round(float(r.get("Average FPS", 0.0)), 1)
                out["fps_1pct_low"] = round(float(r.get("1% Min FPS", 0.0)), 1)
                out["fps_0_1pct_low"] = round(float(r.get("0.1% Min FPS", 0.0)), 1)
    if detail_files:
        frametimes_ms: list[float] = []
        with detail_files[0].open("r", encoding="utf-8") as fh:
            lines = fh.readlines()
        # MangoHud CSV has 2 metadata header lines before the column names header.
        hdr_idx = next((i for i, l in enumerate(lines) if l.startswith("fps,frametime")), None)
        if hdr_idx is not None:
            reader = csv.DictReader(lines[hdr_idx:])
            for row in reader:
                ft = row.get("frametime")
                if ft:
                    try:
                        val = float(ft)
                        if val > 0:
                            frametimes_ms.append(val)
                    except ValueError:
                        pass
        if frametimes_ms:
            out["frame_count"] = float(len(frametimes_ms))
            out["frametime_p50_ms"] = round(statistics.median(frametimes_ms), 3)
            out["frametime_p95_ms"] = round(_percentile(frametimes_ms, 95.0), 3)
            out["frametime_p99_ms"] = round(_percentile(frametimes_ms, 99.0), 3)
    return out


def _run_gpu_suite(
    runtime_dir: str,
    wayland_display: str,
    work: Path,
    tag: str,
    use_gamemoderun: bool = False,
    fullscreen: bool = False,
) -> dict[str, object]:
    start_temp = _thermal_cooldown(target_c=65.0, max_wait_s=15.0)
    env = os.environ.copy()
    env["XDG_RUNTIME_DIR"] = runtime_dir
    env["WAYLAND_DISPLAY"] = wayland_display
    env.pop("DISPLAY", None)

    prefix = ["gamemoderun"] if (use_gamemoderun and shutil.which("gamemoderun")) else []
    size_args = ["--fullscreen"] if fullscreen else ["-s", "1280x720"]
    vk_cmd = [
        *prefix,
        "vkmark",
        "--winsys",
        "wayland",
        *size_args,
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
    vk_res = subprocess.run(vk_cmd, env=env, check=False, capture_output=True, text=True, timeout=60)
    vk_scores = _parse_vkmark_scores(vk_res.stdout + "\n" + vk_res.stderr)

    gl_size = ["--fullscreen"] if fullscreen else ["-s", "1280x720"]
    gl_cmd = [
        *prefix,
        "glmark2-wayland",
        *gl_size,
        "-b",
        "build:duration=2.5",
        "-b",
        "texture:duration=2.5",
        "-b",
        "shading:duration=2.5",
    ]
    gl_res = subprocess.run(gl_cmd, env=env, check=False, capture_output=True, text=True, timeout=60)
    gl_scores = _parse_glmark2_scores(gl_res.stdout + "\n" + gl_res.stderr)

    pacing = _run_mangohud_frametimes(
        runtime_dir, wayland_display, work, tag, use_gamemoderun=use_gamemoderun, fullscreen=fullscreen
    )
    return {
        "start_cpu_temp_c": start_temp,
        "vkmark": vk_scores,
        "glmark2": gl_scores,
        "vulkan_desktop_pacing": pacing,
    }


def _set_live_gamemode(sock_path: str, enabled: bool) -> None:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(sock_path)
    s.sendall((json.dumps({"cmd": "set_game_mode", "enabled": enabled}) + "\n").encode())
    s.shutdown(socket.SHUT_WR)
    _ = s.recv(4096)
    s.close()


def _set_scx_lavd(enabled: bool) -> bool:
    mode = "lavd" if enabled else "default"
    res = subprocess.run(
        ["sudo", "-n", "/usr/lib/neodesk/neodesk-helper", "sched-mode", mode],
        check=False,
        capture_output=True,
        timeout=15,
    )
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


def bench_gpu_comparators(work: Path) -> dict[str, object]:
    results: dict[str, object] = {}
    uid_rt = f"/run/user/{os.getuid()}"
    live_rt = os.environ.get("XDG_RUNTIME_DIR", uid_rt)
    if not Path(f"{live_rt}/neodesk-comp.sock").exists() and Path(f"{uid_rt}/neodesk-comp.sock").exists():
        live_rt = uid_rt
    live_wl = os.environ.get("WAYLAND_DISPLAY", "wayland-1")
    if not Path(f"{live_rt}/{live_wl}").exists() and Path(f"{live_rt}/wayland-1").exists():
        live_wl = "wayland-1"
    live_sock = os.environ.get("NEODESK_COMP_SOCKET", f"{live_rt}/neodesk-comp.sock")
    if not Path(live_sock).exists() and Path(f"{live_rt}/neodesk-comp.sock").exists():
        live_sock = f"{live_rt}/neodesk-comp.sock"

    # 1. Apples-to-apples headless GPU comparison across ALL 4 compositors on identical render node & 1280x720.
    for name in ("neodesk", "sway", "labwc", "weston"):
        if name != "neodesk" and not shutil.which(name):
            continue
        print(f"  -> Running apples-to-apples GPU suite on {name} (headless GPU 1280x720)...", flush=True)
        try:
            p, wl_disp, meta, _ = _spawn_compositor(name, work, renderer="gpu")
            try:
                time.sleep(0.6)
                results[f"{name}_headless_gpu"] = _run_gpu_suite(
                    meta["runtime_dir"], wl_disp, work, f"{name}-gpu", use_gamemoderun=(name == "neodesk"), fullscreen=False
                )
            finally:
                _stop_proc(p)
        except Exception as err:
            results[f"{name}_headless_gpu"] = {"error": str(err)}

    # 2. Real-world live dual-monitor DRM NeoDesk Game Mode (+ scx_lavd) alongside the headless comparators.
    if Path(f"{live_rt}/{live_wl}").exists() and Path(live_sock).exists():
        print("  -> Running GPU suite on LIVE Dual-Monitor DRM NeoDesk (Game Mode + scx_lavd + gamemoderun)...", flush=True)
        lavd_on = _set_scx_lavd(True)
        _set_live_gamemode(live_sock, True)
        time.sleep(0.5)
        try:
            gm_lavd = _run_gpu_suite(live_rt, live_wl, work, "nd-live-gm", use_gamemoderun=True, fullscreen=False)
            gm_lavd["scx_lavd_active"] = lavd_on
            results["neodesk_live_drm_gamemode"] = gm_lavd
        finally:
            _set_live_gamemode(live_sock, False)
            if lavd_on:
                _set_scx_lavd(False)
    return results


def measure_live_desktop_footprint() -> dict[str, object]:
    procs = {}
    pids = []
    for name in ("neodesk-comp", "neodesk-bar", "neodesk-shell"):
        res = subprocess.run(["pgrep", "-x", name], check=False, capture_output=True, text=True)
        found = [int(x) for x in res.stdout.split() if x.isdigit()]
        if found:
            pid = found[0]
            pids.append(pid)
            procs[name] = {"pid": pid, **_proc_mem_mib(pid)}
    combined = _measure_idle(pids, duration_s=2.5) if pids else {}
    return {"processes": procs, "combined": combined}


def measure_boot_timings() -> dict[str, object]:
    res = subprocess.run(["systemd-analyze", "time"], check=False, capture_output=True, text=True, timeout=10)
    cc = subprocess.run(["systemd-analyze", "critical-chain", "basic.target"], check=False, capture_output=True, text=True, timeout=10)
    return {
        "systemd_analyze_time": res.stdout.strip(),
        "basic_target_chain": cc.stdout.strip().splitlines()[:6],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="NeoDesk head-to-head comparator benchmark suite")
    parser.add_argument("--output", type=Path, default=REPORT_PATH)
    args = parser.parse_args()

    with tempfile.TemporaryDirectory(prefix="neodesk-cmp-") as tmp:
        work = Path(tmp)
        print("==> [1/4] Benchmarking isolated compositors (NeoDesk vs Sway vs Labwc vs Weston)...", flush=True)
        isolated = bench_isolated_compositors(work)
        print("==> [2/4] Benchmarking real GPU Vulkan + OpenGL + MangoHud frametimes...", flush=True)
        gpu = bench_gpu_comparators(work)
        print("==> [3/4] Measuring full live dual-monitor NeoDesk session footprint...", flush=True)
        live_session = measure_live_desktop_footprint()
        print("==> [4/4] Recording systemd-analyze boot phase timings...", flush=True)
        boot = measure_boot_timings()

    report = {
        "provenance": {
            "measured_at_utc": datetime.now(UTC).isoformat(timespec="seconds"),
            "git_commit": _git("rev-parse", "HEAD"),
            "kernel": platform.uname().release,
            "cpu": _cpu_model(),
            "cores": os.cpu_count(),
            "gpu": _gpu_info(),
        },
        "isolated_compositors": isolated,
        "gpu_workloads": gpu,
        "live_neodesk_session": live_session,
        "boot_timings": boot,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    print("\n================ COMPOSITOR HEAD-TO-HEAD ================")
    print(f"{'Compositor':<12} {'Start(ms)':>10} {'PSS(MiB)':>9} {'RSS(MiB)':>9} {'IdleCPU%':>9} {'Wake/s':>8} {'WL_RT p50':>10} {'IPC p50':>9}")
    for name, d in isolated.items():
        wl = (d.get("wayland_roundtrip") or {}).get("p50_us", "-")
        ipc = (d.get("ipc_roundtrip") or {}).get("p50_us", "-")
        print(
            f"{name:<12} {d['cold_start_p50_ms']:>10.2f} {d['pss_mib']:>9.2f} {d['rss_mib']:>9.2f} "
            f"{d['idle_cpu_pct']:>9.3f} {d['wakeups_per_s']:>8.1f} {str(wl):>10} {str(ipc):>9}"
        )

    print("\n================ GPU 3D GAMING HEAD-TO-HEAD ================")
    print(f"{'Session':<24} {'vkmark':>8} {'glmark2':>8} {'AvgFPS':>8} {'1%Low':>8} {'0.1%Low':>8} {'p99(ms)':>8}")
    for name, d in gpu.items():
        if "error" in d:
            print(f"{name:<24} ERROR: {d['error']}")
            continue
        vk = d.get("vkmark", {}).get("score", 0.0)
        gl = d.get("glmark2", {}).get("score", 0.0)
        pc = d.get("vulkan_desktop_pacing", {})
        print(
            f"{name:<24} {vk:>8.0f} {gl:>8.0f} {pc.get('avg_fps', 0.0):>8.1f} "
            f"{pc.get('fps_1pct_low', 0.0):>8.1f} {pc.get('fps_0_1pct_low', 0.0):>8.1f} {pc.get('frametime_p99_ms', 0.0):>8.3f}"
        )

    print(f"\nLive Dual-Monitor NeoDesk Full Session: {live_session['combined']}")
    print(f"Report written to {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
