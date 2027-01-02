# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""NeoDesk OS-wide performance benchmark suite.

Measures cold-start CLI latency, pure-Rust Wayland compositor (`neodesk-comp`) startup, IPC
ping/workspace/Game Mode round-trip latency, idle CPU & RSS, Windows PE inspection and
installer planning — inside the isolated ``tests.sandbox`` session (never touches the live
desktop). When the ``sort_timing`` example is built it also measures 10k-name sorting; when
it is not built the report says so instead of inventing a number.

Every report carries a ``provenance`` block (when, from which commit, on what machine and
kernel, with how many samples) so a number is never quoted without its origin. Writes
structured JSON results to ``reports/benchmarks-os.json`` and checks every measurement
against strict production performance budgets (``--check`` fails non-zero on any regression
— and on any metric that could not be measured at all).
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import UTC, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tests import sandbox  # noqa: E402

REPORT_PATH = ROOT / "reports" / "benchmarks-os.json"
KIB_PER_MIB = 1024.0
MS_PER_S = 1000.0
US_PER_S = 1_000_000.0
STAT_UTIME = 13
STAT_STIME = 14
CLI_RUNS = 15
WARMUP_RUNS = 3
IPC_RUNS = 200
RELOAD_RUNS = 40
TIMER_JITTER_RUNS = 400
IDLE_SAMPLE_S = 1.5

# Production performance budgets (p50/p95 ceilings in ms/us, RSS in MiB, idle CPU in %).
BUDGETS: dict[str, float] = {
    "cli_version_p50_ms": 12.0,
    "cli_config_check_p50_ms": 18.0,
    "cli_compat_caps_p50_ms": 15.0,
    "cli_compat_recipes_p50_ms": 15.0,
    "cli_compat_systems_p50_ms": 15.0,
    "cli_compat_firmware_p50_ms": 15.0,
    "cli_theme_list_p50_ms": 18.0,
    "indexer_status_p50_ms": 20.0,
    "comp_startup_ms": 100.0,
    "comp_ipc_ping_p95_us": 250.0,
    "comp_ipc_workspace_switch_p95_us": 250.0,
    "comp_ipc_gamemode_toggle_p95_us": 250.0,
    "comp_ipc_reload_config_p95_us": 5000.0,
    "comp_idle_cpu_pct": 0.5,
    "comp_peak_rss_mb": 32.0,
    "compat_pe_inspect_p50_ms": 15.0,
    "compat_rom_inspect_p50_ms": 15.0,
    "installer_gui_cold_start_p50_ms": 95.0,
    "explorer_sort_10k_ms": 35.0,
}


def _percentile(samples: list[float], pct: float) -> float:
    ordered = sorted(samples)
    idx = min(len(ordered) - 1, max(0, round((pct / 100.0) * (len(ordered) - 1))))
    return ordered[idx]


def _stats(samples: list[float], scale: float, digits: int = 2) -> dict[str, float]:
    scaled = [s * scale for s in samples]
    return {
        "p50": round(statistics.median(scaled), digits),
        "p95": round(_percentile(scaled, 95.0), digits),
        "p99": round(_percentile(scaled, 99.0), digits),
        "max": round(max(scaled), digits),
    }


def _git(*args: str) -> str | None:
    res = subprocess.run(  # noqa: S603 - fixed git argv, repository-local
        ["/usr/bin/git", "-C", str(ROOT), *args],
        check=False,
        capture_output=True,
        text=True,
        timeout=10,
    )
    return res.stdout.strip() if res.returncode == 0 else None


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
        res = subprocess.run([vkinfo, "--summary"], check=False, capture_output=True, text=True, timeout=10)  # noqa: S603
        for line in res.stdout.splitlines():
            if "deviceName" in line and not dev:
                dev = line.split("=", 1)[1].strip()
            elif "driverInfo" in line and not drv:
                drv = line.split("=", 1)[1].strip()
    mesa = drv
    if not mesa and shutil.which("pacman"):
        res = subprocess.run(["/usr/bin/pacman", "-Q", "mesa"], check=False, capture_output=True, text=True, timeout=5)
        if res.returncode == 0:
            mesa = res.stdout.strip()
    return (f"{dev} ({drv})" if dev and drv else (dev or "unknown")), (mesa or "unknown")


def _ac_online() -> bool | None:
    supply = Path("/sys/class/power_supply")
    if not supply.is_dir():
        return None
    for entry in sorted(supply.iterdir()):
        kind = _read_text_opt(entry / "type")
        if kind == "Mains":
            val = _read_text_opt(entry / "online")
            if val is not None:
                return val == "1"
    return None


def provenance(git_commit: str | None = None) -> dict[str, object]:
    """Where these numbers came from: commit, machine, GPU, Mesa, kernel, load and sample counts."""
    uname = platform.uname()
    dirty = _git("status", "--porcelain")
    gpu, mesa = _gpu_and_mesa()
    return {
        "measured_at_utc": datetime.now(UTC).isoformat(timespec="seconds"),
        "git_commit": git_commit or _git("rev-parse", "HEAD") or "unknown",
        "git_dirty": None if git_commit is not None else (None if dirty is None else bool(dirty)),
        "os": platform.freedesktop_os_release().get("PRETTY_NAME", uname.system),
        "kernel": uname.release,
        "arch": uname.machine,
        "cpu": _cpu_model(),
        "cores": os.cpu_count(),
        "gpu": gpu,
        "mesa": mesa,
        "ac_power": _ac_online(),
        "python": platform.python_version(),
        "loadavg_at_start": [round(v, 2) for v in os.getloadavg()],
        "samples": {
            "cli_runs": CLI_RUNS,
            "warmup_runs": WARMUP_RUNS,
            "ipc_runs": IPC_RUNS,
            "idle_sample_s": IDLE_SAMPLE_S,
        },
    }


def _time_command(
    argv: list[str],
    runs: int,
    allowed_codes: frozenset[int] = frozenset({0}),
) -> dict[str, float]:
    # Warm OS page cache and CPU P-state before measuring steady-state CLI cold starts.
    for _ in range(WARMUP_RUNS):
        res = subprocess.run(argv, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)  # noqa: S603
        if res.returncode not in allowed_codes:
            msg = f"{argv!r} exited with {res.returncode} (allowed: {sorted(allowed_codes)})"
            raise RuntimeError(msg)
    samples: list[float] = []
    for _ in range(runs):
        t0 = time.perf_counter()
        res = subprocess.run(argv, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)  # noqa: S603
        if res.returncode not in allowed_codes:
            msg = f"{argv!r} exited with {res.returncode} (allowed: {sorted(allowed_codes)})"
            raise RuntimeError(msg)
        samples.append(time.perf_counter() - t0)
    return _stats(samples, MS_PER_S)


def _cpu_seconds(pid: int) -> float:
    stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8").rsplit(")", 1)[1].split()
    ticks = int(stat[STAT_UTIME - 2]) + int(stat[STAT_STIME - 2])
    return ticks / os.sysconf("SC_CLK_TCK")


def _peak_rss_mb(pid: int) -> float:
    for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
        if line.startswith("VmHWM:"):
            return int(line.split()[1]) / KIB_PER_MIB
    return 0.0


def _comp_ipc_call(sock_path: Path, payload: dict[str, object]) -> float:
    raw = (json.dumps(payload) + "\n").encode("utf-8")
    t0 = time.perf_counter()
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(2.0)
        conn.connect(str(sock_path))
        conn.sendall(raw)
        reply = b""
        while not reply.endswith(b"\n"):
            chunk = conn.recv(4096)
            if not chunk:
                break
            reply += chunk
    elapsed = time.perf_counter() - t0
    if b'"status":"error"' in reply or b'"status": "error"' in reply or not reply:
        msg = f"neodesk-comp IPC failed: {reply!r}"
        raise RuntimeError(msg)
    return elapsed


def _bench_compositor(comp_bin: Path, tmp_dir: Path) -> dict[str, object]:
    sock_dir = Path(tempfile.mkdtemp(prefix="nd-comp-bench-", dir="/tmp"))
    control = sock_dir / "ctrl.sock"
    events = sock_dir / "events.sock"
    wayland_sock = f"neodesk-bench-{os.getpid()}"
    t_start = time.perf_counter()
    proc = subprocess.Popen(  # noqa: S603 - repository release binary
        [
            str(comp_bin),
            "--headless",
            "--socket",
            wayland_sock,
            "--ipc-socket",
            str(control),
            "--events-socket",
            str(events),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + 10.0
        while not control.exists():
            if proc.poll() is not None:
                msg = f"neodesk-comp exited early ({proc.returncode})"
                raise RuntimeError(msg)
            if time.monotonic() > deadline:
                msg = "neodesk-comp did not bind IPC socket in time"
                raise RuntimeError(msg)
            time.sleep(0.002)
        _comp_ipc_call(control, {"cmd": "ping"})
        startup_ms = round((time.perf_counter() - t_start) * MS_PER_S, 2)

        ping_samples = [_comp_ipc_call(control, {"cmd": "ping"}) for _ in range(IPC_RUNS)]
        ws_samples = [
            _comp_ipc_call(control, {"cmd": "switch_workspace", "workspace": str((i % 5) + 1)}) for i in range(IPC_RUNS)
        ]
        gm_samples = [
            _comp_ipc_call(control, {"cmd": "set_game_mode", "enabled": (i % 2) == 0}) for i in range(IPC_RUNS)
        ]
        reload_samples = [_comp_ipc_call(control, {"cmd": "reload_config"}) for _ in range(RELOAD_RUNS)]

        cpu_before = _cpu_seconds(proc.pid)
        time.sleep(IDLE_SAMPLE_S)
        idle_cpu_s = _cpu_seconds(proc.pid) - cpu_before
        idle_cpu_pct = round((idle_cpu_s / IDLE_SAMPLE_S) * 100.0, 3)
        peak_mb = round(_peak_rss_mb(proc.pid), 2)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        for child in sock_dir.iterdir():
            child.unlink(missing_ok=True)
        sock_dir.rmdir()
        _ = tmp_dir
    return {
        "startup_ms": startup_ms,
        "ping_us": _stats(ping_samples, US_PER_S, digits=1),
        "workspace_switch_us": _stats(ws_samples, US_PER_S, digits=1),
        "gamemode_toggle_us": _stats(gm_samples, US_PER_S, digits=1),
        "reload_config_us": _stats(reload_samples, US_PER_S, digits=1),
        "idle_cpu_pct": idle_cpu_pct,
        "peak_rss_mb": peak_mb,
    }


def _make_sample_pe(path: Path) -> None:
    pe = bytearray(0x600)
    pe[0:2] = b"MZ"
    pe[0x3C:0x40] = (0x80).to_bytes(4, "little")
    pe[0x80:0x84] = b"PE\x00\x00"
    pe[0x84:0x86] = (0x8664).to_bytes(2, "little")
    pe[0x86:0x88] = (1).to_bytes(2, "little")
    pe[0x94:0x96] = (240).to_bytes(2, "little")
    pe[0x98:0x9A] = (0x020B).to_bytes(2, "little")
    pe[0x98 + 68 : 0x98 + 70] = (2).to_bytes(2, "little")
    # Section header + realistic Inno Setup installer signature in overlay.
    sec = 0x98 + 240
    pe[sec : sec + 8] = b".text\x00\x00\x00"
    pe[sec + 8 : sec + 12] = (0x200).to_bytes(4, "little")
    pe[sec + 12 : sec + 16] = (0x1000).to_bytes(4, "little")
    pe[sec + 16 : sec + 20] = (0x200).to_bytes(4, "little")
    pe[sec + 20 : sec + 24] = (0x200).to_bytes(4, "little")
    marker = b"Inno Setup Setup Data (6.2.0)"
    pe[0x400 : 0x400 + len(marker)] = marker
    path.write_bytes(bytes(pe))


def _make_sample_n64_rom(path: Path) -> None:
    rom = bytearray(0x1000)
    rom[0:4] = bytes([0x80, 0x37, 0x12, 0x40])  # N64 big-endian .z64 magic
    title = b"NEODESK BENCHMARK   "
    rom[0x20 : 0x20 + len(title)] = title
    path.write_bytes(bytes(rom))


def _read_text_opt(path: Path) -> str | None:
    try:
        return path.read_text(encoding="utf-8").strip()
    except OSError:
        return None


def _measure_timer_wakeup_jitter_us() -> dict[str, float]:
    target_ns = 1_000_000
    overshoots_s: list[float] = []
    for _ in range(TIMER_JITTER_RUNS):
        t0 = time.perf_counter_ns()
        time.sleep(0.001)
        elapsed_ns = time.perf_counter_ns() - t0
        overshoots_s.append(max(0, elapsed_ns - target_ns) / 1_000_000_000.0)
    return _stats(overshoots_s, US_PER_S, digits=1)


def _live_desktop_rss_mb() -> dict[str, float]:
    targets = {"neodesk-comp", "neodesk-bar", "neodesk-shell", "neodesk-indexer", "neodesk-explorer"}
    rss: dict[str, float] = {}
    proc_root = Path("/proc")
    for entry in proc_root.iterdir():
        if not entry.name.isdigit():
            continue
        comm = _read_text_opt(entry / "comm")
        if comm not in targets:
            continue
        status = _read_text_opt(entry / "status") or ""
        for line in status.splitlines():
            if line.startswith("VmRSS:"):
                mb = round(int(line.split()[1]) / KIB_PER_MIB, 2)
                rss[comm] = round(rss.get(comm, 0.0) + mb, 2)
                break
    return rss


def _probe_gaming_stack() -> dict[str, object]:
    max_map_raw = _read_text_opt(Path("/proc/sys/vm/max_map_count"))
    return {
        "ntsync_device": Path("/dev/ntsync").exists(),
        "sched_ext_available": Path("/sys/kernel/sched_ext").exists(),
        "sched_ext_state": _read_text_opt(Path("/sys/kernel/sched_ext/state")),
        "sched_ext_ops": _read_text_opt(Path("/sys/kernel/sched_ext/root/ops")),
        "scx_lavd_installed": Path("/usr/bin/scx_lavd").is_file(),
        "gamescope_installed": Path("/usr/bin/gamescope").is_file(),
        "mangohud_installed": Path("/usr/bin/mangohud").is_file(),
        "vm_max_map_count": int(max_map_raw) if max_map_raw and max_map_raw.isdigit() else None,
        "timer_wakeup_jitter_us": _measure_timer_wakeup_jitter_us(),
        "live_desktop_rss_mb": _live_desktop_rss_mb(),
    }


def _resolve_binary(name: str, release_dir: Path) -> Path:
    candidate = release_dir / name
    if candidate.is_file():
        return candidate
    installed = Path("/usr/bin") / name
    if installed.is_file():
        return installed
    msg = f"release binary {name} not built in {release_dir}"
    raise FileNotFoundError(msg)


def _bench_explorer_sort(release_dir: Path) -> dict[str, float]:
    sort_bin = release_dir / "examples" / "sort_timing"
    if not sort_bin.is_file():
        return {"sort_10k_ms": 0.0}
    proc = subprocess.run([str(sort_bin)], check=True, capture_output=True, text=True, timeout=30)  # noqa: S603
    tokens = proc.stdout.strip().split()
    for idx, tok in enumerate(tokens):
        if tok == "ms" and idx > 0:
            return {"sort_10k_ms": round(float(tokens[idx - 1]), 2)}
    msg = f"could not parse sort_timing output: {proc.stdout!r}"
    raise RuntimeError(msg)


def _mapping(container: dict[str, object], key: str) -> dict[str, object]:
    value = container.get(key)
    if not isinstance(value, dict):
        msg = f"expected dict at {key!r}, got {type(value).__name__}"
        raise TypeError(msg)
    return value


def _number(container: dict[str, object], key: str) -> float:
    value = container.get(key)
    if isinstance(value, bool) or not isinstance(value, int | float):
        msg = f"expected numeric value at {key!r}, got {value!r}"
        raise TypeError(msg)
    return float(value)


def check_budgets(results: dict[str, object]) -> list[str]:
    """Compare measured OS figures against ``BUDGETS`` and return every exceeded metric."""
    cli = _mapping(results, "cli")
    comp = _mapping(results, "compositor")
    compat = _mapping(results, "compat")
    installer = _mapping(results, "installer")
    explorer = _mapping(results, "explorer")
    indexer = _mapping(results, "indexer")
    observed: dict[str, float] = {
        "cli_version_p50_ms": _number(_mapping(cli, "version_ms"), "p50"),
        "cli_config_check_p50_ms": _number(_mapping(cli, "config_check_ms"), "p50"),
        "cli_compat_caps_p50_ms": _number(_mapping(cli, "compat_caps_ms"), "p50"),
        "cli_compat_recipes_p50_ms": _number(_mapping(cli, "compat_recipes_ms"), "p50"),
        "cli_compat_systems_p50_ms": _number(_mapping(cli, "compat_systems_ms"), "p50"),
        "cli_compat_firmware_p50_ms": _number(_mapping(cli, "compat_firmware_ms"), "p50"),
        "cli_theme_list_p50_ms": _number(_mapping(cli, "theme_list_ms"), "p50"),
        "indexer_status_p50_ms": _number(_mapping(indexer, "status_ms"), "p50"),
        "comp_startup_ms": _number(comp, "startup_ms"),
        "comp_ipc_ping_p95_us": _number(_mapping(comp, "ping_us"), "p95"),
        "comp_ipc_workspace_switch_p95_us": _number(_mapping(comp, "workspace_switch_us"), "p95"),
        "comp_ipc_gamemode_toggle_p95_us": _number(_mapping(comp, "gamemode_toggle_us"), "p95"),
        "comp_ipc_reload_config_p95_us": _number(_mapping(comp, "reload_config_us"), "p95"),
        "comp_idle_cpu_pct": _number(comp, "idle_cpu_pct"),
        "comp_peak_rss_mb": _number(comp, "peak_rss_mb"),
        "compat_pe_inspect_p50_ms": _number(_mapping(compat, "pe_inspect_ms"), "p50"),
        "compat_rom_inspect_p50_ms": _number(_mapping(compat, "rom_inspect_ms"), "p50"),
        "installer_gui_cold_start_p50_ms": _number(_mapping(installer, "plan_json_ms"), "p50"),
        "explorer_sort_10k_ms": _number(explorer, "sort_10k_ms"),
    }
    violations = [
        f"{metric}: {observed[metric]} > budget {limit}"
        for metric, limit in BUDGETS.items()
        if observed[metric] > limit
    ]
    if observed["explorer_sort_10k_ms"] <= 0.0:
        violations.append("explorer_sort_10k_ms: not measured (build neodesk-explorer --example sort_timing --release)")
    return violations


def main() -> int:
    """Run all NeoDesk OS performance benchmarks inside the private test sandbox."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--release-dir", type=Path, default=ROOT / "target" / "release")
    parser.add_argument("--check", action="store_true", help="exit non-zero if any production budget is exceeded")
    parser.add_argument("--write-report", action="store_true", help="write JSON report")
    parser.add_argument("--output", type=Path, default=REPORT_PATH, help="output JSON path when --write-report is set")
    parser.add_argument(
        "--git-commit", type=str, default=None, help="override provenance git_commit for archive builds"
    )
    args = parser.parse_args()

    sandbox.enter()

    neodesk = _resolve_binary("neodesk", args.release_dir)
    comp = _resolve_binary("neodesk-comp", args.release_dir)
    installer = _resolve_binary("neodesk-installer", args.release_dir)
    indexer = _resolve_binary("neodesk-indexer", args.release_dir)

    with tempfile.TemporaryDirectory(prefix="neodesk-os-bench-") as tmp_str:
        tmp = Path(tmp_str)
        sample_pe = tmp / "Ableton_Live_12_Suite_Installer.exe"
        _make_sample_pe(sample_pe)
        sample_rom = tmp / "Super_Mario_64.z64"
        _make_sample_n64_rom(sample_rom)

        results: dict[str, object] = {
            "provenance": provenance(args.git_commit),
            "cli": {
                "version_ms": _time_command([str(neodesk), "--version"], CLI_RUNS),
                "config_check_ms": _time_command([str(neodesk), "config", "check"], CLI_RUNS),
                "compat_caps_ms": _time_command([str(neodesk), "compat", "--caps"], CLI_RUNS),
                "compat_recipes_ms": _time_command([str(neodesk), "compat", "--recipes"], CLI_RUNS),
                "compat_systems_ms": _time_command([str(neodesk), "compat", "--systems"], CLI_RUNS),
                "compat_firmware_ms": _time_command([str(neodesk), "compat", "--firmware"], CLI_RUNS),
                "theme_list_ms": _time_command([str(neodesk), "theme", "list"], CLI_RUNS),
            },
            "indexer": {
                "status_ms": _time_command([str(indexer), "status"], CLI_RUNS, frozenset({0, 3})),
            },
            "compositor": _bench_compositor(comp, tmp),
            "compat": {
                "pe_inspect_ms": _time_command([str(neodesk), "compat", "--inspect", str(sample_pe)], CLI_RUNS),
                "rom_inspect_ms": _time_command([str(neodesk), "compat", "--inspect", str(sample_rom)], CLI_RUNS),
            },
            "installer": {
                "plan_json_ms": _time_command([str(installer), "--demo", "--plan-json"], CLI_RUNS),
            },
            "explorer": _bench_explorer_sort(args.release_dir),
            "gaming_stack": _probe_gaming_stack(),
            "budgets": BUDGETS,
        }

    violations = check_budgets(results)
    results["violations"] = violations
    rendered = json.dumps(results, indent=2) + "\n"
    if args.write_report:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(rendered, encoding="utf-8")
    sys.stdout.write(rendered)
    if args.check and violations:
        for v in violations:
            sys.stderr.write(f"BUDGET EXCEEDED: {v}\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
