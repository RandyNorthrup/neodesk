#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Compare NeoDesk with the other Linux compositors and desktops, on this PC's own screen.

    sudo python benchmarks/bench_compare.py --user NAME [--runs 3] [--only KEY,KEY] [--desktops]

Compositors, one after the other, NeoDesk last, each with its default look and without Xwayland:

1. Start: from starting the program until the first picture of a small window was on the screen. Five starts.
2. Memory of everything the compositor started, and the graphics memory it holds, while the window is open.
3. Processor use and wakeups while nobody does anything.
4. How long a program waits for an answer over Wayland.
5. vkmark and glmark2 in full screen, as a game runs, and the frame times with and without waiting for the screen.

With --desktops, whole desktops as they start from a login screen: NeoDesk, KDE Plasma, GNOME and COSMIC. Each is
started twice and the second start counts, because the first one sets up the account. Use an account made for this.

Every compositor draws on the real screen through its usual renderer. The report holds the graphics time that each one
used, and a compositor that used none makes the run fail. So does a screen mode that differs from the others, or a
scale other than 1, because then the programs would not draw the same number of pixels.

Each measurement is made in every run. The report holds all runs, and the middle, smallest and largest value of each.
What didn't work with one of them, such as a program that froze, is in the report too, and the exit code is 1.
"""

from __future__ import annotations

import argparse
import csv
import json
import os
import platform
import pwd
import re
import shutil
import signal
import statistics
import sys
import tempfile
import time
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import subprocess

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from benchmarks.screen_session import ScreenSession, SessionError, Shown, build_first_window, middle  # noqa: E402
from benchmarks.screen_session import run as _run_cmd  # noqa: E402

REPORT_PATH = ROOT / "reports" / "benchmarks-compare.json"
STARTS = 5
SETTLE_S = 10.0
IDLE_S = 10.0
DESKTOP_SETTLE_S = 60.0
DESKTOP_IDLE_S = 30.0
ROUNDTRIPS = 1000
# Draws as fast as it can, and every compositor has it. "immediate" exists only where tearing is allowed: not in GNOME.
UNLIMITED = "mailbox"
COOL_C = 62.0
COOL_WAIT_S = 60.0
# A 3D program that isn't done by then has frozen.
PROGRAM_LIMIT_S = 60
KILLED = 137


@dataclass(frozen=True)
class Compositor:
    """A compositor, and how it starts on its own on a screen."""

    key: str
    title: str
    package: str
    argv: tuple[str, ...]
    config: str = ""
    env: dict[str, str] = field(default_factory=dict)
    # Some enlarge everything on a small screen. Their own tool puts that back, and they remember it in this file.
    to_scale_1: tuple[str, ...] = ()
    remembers: str = ""


# Tiling compositors would change the size of the small window, so they let it float, as the others do.
COMPOSITORS = (
    Compositor(
        "kwin",
        "KWin (KDE Plasma)",
        "kwin",
        ("kwin_wayland", "--drm", "--no-lockscreen"),
        to_scale_1=("/usr/bin/kscreen-doctor", "output.{screen}.scale.1"),
        remembers="kwinoutputconfig.json",
    ),
    Compositor(
        "mutter",
        "Mutter (GNOME)",
        "mutter",
        ("mutter", "--wayland", "--display-server", "--no-x11"),
        to_scale_1=("/usr/bin/gdctl", "set", "-P", "-L", "-p", "-s", "1", "-M", "{screen}"),
        remembers="monitors.xml",
    ),
    Compositor("cosmic", "COSMIC", "cosmic-comp", ("cosmic-comp", "--no-xwayland")),
    Compositor(
        "hyprland",
        "Hyprland",
        "hyprland",
        ("Hyprland", "--config", "{config}"),
        'hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })\n'
        "hl.config({ xwayland = { enabled = false } })\n"
        'hl.window_rule({ name = "float", match = { class = ".*" }, float = true })\n',
    ),
    Compositor(
        "niri",
        "Niri",
        "niri",
        ("niri", "--config", "{config}"),
        "hotkey-overlay {\n    skip-at-startup\n}\nwindow-rule {\n    open-floating true\n}\n"
        'output "{screen}" {\n    scale 1\n}\n',
    ),
    Compositor("river", "River", "river-classic", ("river", "-no-xwayland", "-c", "true")),
    Compositor(
        "wayfire",
        "Wayfire",
        "wayfire",
        ("wayfire", "-c", "{config}"),
        "[core]\nplugins = animate command decoration grid move place resize vswitch wm-actions xdg-activation\n"
        "xwayland = false\n",
    ),
    Compositor(
        "sway",
        "Sway",
        "sway",
        ("sway", "-c", "{config}"),
        'xwayland disable\nfor_window [app_id=".*"] floating enable\n',
    ),
    # Its settings are in its source. Build it with the rule `{ NULL, NULL, 0, 1, -1 }` in config.h: windows float.
    Compositor("dwl", "dwl", "dwl", ("dwl",)),
    Compositor("labwc", "Labwc", "labwc", ("labwc",)),
    Compositor("gamescope", "Gamescope", "gamescope", ("gamescope", "--backend", "drm", "--expose-wayland")),
    Compositor("weston", "Weston", "weston", ("weston", "--backend=drm", "--renderer=gl", "--idle-time=0")),
    Compositor("neodesk", "NeoDesk", "neodesk", ("neodesk-comp", "--drm", "--quiet")),
)
DESKTOPS = (
    ("plasma", "KDE Plasma", "plasma-workspace"),
    ("gnome", "GNOME", "gnome-shell"),
    ("cosmic", "COSMIC", "cosmic-session"),
    ("neodesk", "NeoDesk", "neodesk"),
)

# Two of them open an assistant at every sign-in until somebody has gone through it once.
ASSISTANT_DONE = {
    "cosmic": ".config/cosmic-initial-setup-done",
    "neodesk": ".local/state/neodesk/setup-complete",
}


def _percentile(samples: list[float], pct: float) -> float:
    if not samples:
        return 0.0
    ordered = sorted(samples)
    idx = min(len(ordered) - 1, max(0, round((pct / 100.0) * (len(ordered) - 1))))
    return ordered[idx]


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


def _version(package: str) -> str:
    said = _run_cmd(["/usr/bin/pacman", "-Q", package], timeout=10.0)
    return said.stdout.split()[1] if said.returncode == 0 else ""


def _version_of(compositor: Compositor, program: str, args: argparse.Namespace) -> str:
    """Version of a compositor: of the package, or what a build of one's own says about itself."""
    if compositor.key == "neodesk" and args.release_dir:
        return f"build {args.git_commit[:8]}"
    packaged = _version(compositor.package)
    if packaged:
        return packaged
    said = _run_cmd([program, "-v"], timeout=10.0)
    return ((said.stdout + said.stderr).split() or ["own build"])[-1]


def _program(compositor: Compositor, release_dir: Path | None) -> str | None:
    if compositor.key == "neodesk" and release_dir is not None:
        return str(release_dir / compositor.argv[0])
    return shutil.which(compositor.argv[0])


def _screen() -> str:
    """Name of the screen that is connected, as every compositor calls it."""
    for status in sorted(Path("/sys/class/drm").glob("card*-*/status")):
        if status.read_text(encoding="utf-8").strip() == "connected":
            return status.parent.name.partition("-")[2]
    msg = "no screen is connected"
    raise SessionError(msg)


def _session(
    compositor: Compositor, program: str, user: str, probe: Path, files: dict[str, str] | None = None
) -> ScreenSession:
    return ScreenSession(
        compositor.key,
        [program, *compositor.argv[1:]],
        user,
        probe,
        config=compositor.config.replace("{screen}", _screen()),
        env=compositor.env,
        files=files or {},
    )


def _settings_for_scale_1(compositor: Compositor, program: str, user: str, probe: Path) -> dict[str, str]:
    """Programs must draw the same number of pixels everywhere, so everything runs at scale 1."""
    with _session(compositor, program, user, probe) as session:
        shown = session.show_window()
        if shown.scale == 1.0 or not compositor.to_scale_1:
            return {}
        said = session.run_tool([a.replace("{screen}", _screen()) for a in compositor.to_scale_1], shown.display)
        kept = session.config_file(compositor.remembers)
        if said.returncode or not kept:
            msg = f"{compositor.key}: {compositor.to_scale_1[0]} did not set the scale\n{said.stdout}{said.stderr}"
            raise SessionError(msg)
        return {compositor.remembers: kept}


def _run_inside(
    session: ScreenSession, shown: Shown, argv: list[str], extra: dict[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    """Run a 3D program in the session, and end it if it freezes."""
    limited = ["/usr/bin/timeout", "--signal=KILL", str(PROGRAM_LIMIT_S), *argv]
    said = _run_cmd(session.as_user(limited, shown.display, extra), timeout=PROGRAM_LIMIT_S + 10.0)
    if said.returncode in {KILLED, -signal.SIGKILL}:
        msg = f"{session.name}: froze: {' '.join(argv)}"
        raise SessionError(msg)
    return said


def _scores(session: ScreenSession, shown: Shown, argv: list[str], label: str) -> dict[str, float]:
    said = _run_inside(session, shown, argv)
    found = _parse_scores(said.stdout + "\n" + said.stderr, f"{label} Score")
    if not found["score"]:
        msg = f"{session.name}: {label} gave no score\n{said.stdout[-600:]}{said.stderr[-600:]}"
        raise SessionError(msg)
    return found


def _frame_times(session: ScreenSession, shown: Shown, present: str) -> dict[str, float]:
    """Frame times of vkmark's desktop scene in full screen, as MangoHud records them in games."""
    folder = session.runtime / f"frames-{present}"
    folder.mkdir()
    folder.chmod(0o777)
    config = session.runtime / f"frames-{present}.conf"
    config.write_text(
        f"fps_only\noutput_folder={folder}\nautostart_log=1\nlog_duration=6\nlog_interval=0\nfps_limit=0\n",
        encoding="utf-8",
    )
    config.chmod(0o644)
    argv = ["/usr/bin/mangohud", "/usr/bin/vkmark", "--winsys", "wayland", "--fullscreen", "-p", present]
    _run_inside(session, shown, [*argv, "-b", "desktop:duration=8.5"], {"MANGOHUD_CONFIGFILE": str(config)})
    found = _parse_mangohud_csv(folder)
    if not found.get("frame_count"):
        msg = f"{session.name}: MangoHud recorded no frames"
        raise SessionError(msg)
    return found


def _graphics(session: ScreenSession, shown: Shown) -> dict[str, Any]:
    """Run the 3D programs in full screen, the way a game runs."""
    full = ["--fullscreen"]
    vulkan = ["/usr/bin/vkmark", "--winsys", "wayland", *full, "-p", UNLIMITED]
    scenes = [x for name in ("vertex", "texture", "shading", "desktop") for x in ("-b", f"{name}:duration=3")]
    opengl = ["/usr/bin/glmark2-wayland", *full]
    gl_scenes = [x for name in ("build", "texture", "shading") for x in ("-b", f"{name}:duration=3")]
    return {
        "start_temp_c": _thermal_cooldown(COOL_C, COOL_WAIT_S),
        "vkmark": _scores(session, shown, [*vulkan, *scenes], "vkmark"),
        "glmark2": _scores(session, shown, [*opengl, *gl_scenes], "glmark2"),
        "frames_unlimited": _frame_times(session, shown, UNLIMITED),
        "frames_with_screen": _frame_times(session, shown, "fifo"),
        "end_temp_c": _cpu_temp_c(),
    }


def measure_compositor(compositor: Compositor, program: str, user: str, probe: Path) -> dict[str, Any]:
    """Measure one compositor once."""
    starts, shown = [], None
    files = _settings_for_scale_1(compositor, program, user, probe)
    for _ in range(STARTS):
        with _session(compositor, program, user, probe, files) as session:
            shown = session.show_window()
            starts.append(session.start_ms(shown))
    with _session(compositor, program, user, probe, files) as session:
        shown = session.show_window(ROUNDTRIPS)
        gpu_ns = session.usage().gpu_ns
        time.sleep(SETTLE_S)
        memory = session.memory()
        idle = session.idle(IDLE_S)
        graphics = _graphics(session, shown)
    if gpu_ns == 0:
        msg = f"{compositor.key} drew nothing with the graphics processor, so it can't be compared"
        raise SessionError(msg)
    if shown.scale != 1.0:
        msg = f"{compositor.key} used scale {shown.scale}, so programs draw other sizes than in the rest"
        raise SessionError(msg)
    return {
        "start_ms": middle(starts),
        "shown_by": shown.source,
        "screen": shown.mode,
        "drawing_gpu_ms": None if gpu_ns is None else round(gpu_ns / 1e6, 2),
        "memory": memory,
        "idle": idle,
        "roundtrip": shown.roundtrip_us,
        "graphics": graphics,
    }


def _available_mib() -> float:
    found = re.search(r"^MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text(encoding="utf-8"), re.MULTILINE)
    return int(found[1]) / 1024 if found else 0.0


def _finish_assistant(key: str, user: str) -> None:
    """Note that the assistant for new accounts was completed, as it is on a PC in daily use."""
    if key in ASSISTANT_DONE:
        marker = Path(pwd.getpwnam(user).pw_dir) / ASSISTANT_DONE[key]
        as_user = ["/usr/bin/runuser", "-u", user, "--"]
        _run_cmd([*as_user, "/usr/bin/mkdir", "-p", str(marker.parent)])
        _run_cmd([*as_user, "/usr/bin/touch", str(marker)])


def measure_desktop(key: str, user: str, probe: Path) -> dict[str, Any] | None:
    """Sign in to a whole desktop, as the login screen does, and measure the session."""
    entry = Path(f"/usr/share/wayland-sessions/{key}.desktop")
    if not entry.exists():
        return None
    line = re.search(r"^Exec=(.+)$", entry.read_text(encoding="utf-8"), re.MULTILINE)
    if line is None:
        return None
    result: dict[str, Any] = {}
    names = re.search(r"^DesktopNames=(.+)$", entry.read_text(encoding="utf-8"), re.MULTILINE)
    env = {"XDG_CURRENT_DESKTOP": names[1].strip(";").replace(";", ":"), "DESKTOP_SESSION": key} if names else {}
    for count in (1, 2):
        _thermal_cooldown(COOL_C, COOL_WAIT_S)
        free = _available_mib()
        with ScreenSession(f"desktop-{key}", line[1].split(), user, probe, env=env, private_home=False) as session:
            shown = session.show_window()
            if count == 1:
                time.sleep(SETTLE_S)
                _finish_assistant(key, user)
                continue
            time.sleep(DESKTOP_SETTLE_S)
            result = {
                "ready_ms": session.start_ms(shown),
                "screen": shown.mode,
                "scale": shown.scale,
                "memory": session.memory(),
                "less_free_memory_mib": round(free - _available_mib(), 1),
                "idle": session.idle(DESKTOP_IDLE_S),
            }
    return result


def _leaves(value: object, path: tuple[str, ...] = ()) -> dict[tuple[str, ...], float]:
    if isinstance(value, dict):
        return {k: v for name, part in value.items() for k, v in _leaves(part, (*path, name)).items()}
    return {path: float(value)} if isinstance(value, int | float) and not isinstance(value, bool) else {}


def summary(runs: list[dict[str, Any]]) -> dict[str, dict[str, float]]:
    """Return the middle, smallest and largest value of every number that all runs have."""
    every = [_leaves(r) for r in runs]
    shared = [k for k in every[0] if all(k in e for e in every) and k[-1] not in ("min", "max")]
    return {".".join(k).removesuffix(".median"): middle([e[k] for e in every]) for k in shared}


def _same_screen(results: dict[str, dict[str, Any]]) -> None:
    modes = {key: r["runs"][0]["screen"].partition("@")[0] for key, r in results.items() if r["runs"]}
    if len(set(modes.values())) > 1:
        msg = f"they used different screen modes, so they can't be compared: {modes}"
        raise SessionError(msg)


def _summarize(results: dict[str, dict[str, Any]]) -> None:
    for result in results.values():
        if result["runs"]:
            result["summary"] = summary(result["runs"])


def _scoreboard(results: dict[str, dict[str, Any]]) -> None:
    columns = (
        ("start ms", "start_ms"), ("MiB", "memory.total_mib"), ("gfx MiB", "memory.graphics_mib"),
        ("idle %", "idle.cpu_pct"), ("trip us", "roundtrip.p50_us"), ("vkmark", "graphics.vkmark.score"),
        ("glmark2", "graphics.glmark2.score"), ("fps", "graphics.frames_unlimited.avg_fps"),
        ("1% low", "graphics.frames_unlimited.fps_1pct_low"), ("p99 ms", "graphics.frames_unlimited.frametime_p99_ms"),
        ("p99 sync", "graphics.frames_with_screen.frametime_p99_ms"), ("ready ms", "ready_ms"),
    )  # fmt: skip
    print(f"{'':<20}" + "".join(f"{title:>10}" for title, _ in columns))
    for result in results.values():
        found = result.get("summary", {})
        cells = (f"{found[key]['median']:>10.1f}" if key in found else f"{'-':>10}" for _, key in columns)
        print(f"{result['title']:<20}" + "".join(cells))


def _compositors(args: argparse.Namespace, probe: Path) -> dict[str, dict[str, Any]]:
    wanted = [c for c in COMPOSITORS if not args.only or c.key in args.only]
    programs = {c.key: _program(c, args.release_dir) for c in wanted}
    missing = [c.title for c in wanted if programs[c.key] is None]
    if missing:
        print("not installed, so not compared:", ", ".join(missing), flush=True)
    results: dict[str, dict[str, Any]] = {
        c.key: {"title": c.title, "version": _version_of(c, program, args), "runs": [], "failures": []}
        for c in wanted
        if (program := programs[c.key])
    }
    for count in range(1, args.runs + 1):
        for compositor in wanted:
            program = programs[compositor.key]
            if program is None:
                continue
            print(f"run {count} of {args.runs}: {compositor.title}", flush=True)
            try:
                results[compositor.key]["runs"].append(measure_compositor(compositor, program, args.user, probe))
            except SessionError as error:
                print(error, file=sys.stderr, flush=True)
                results[compositor.key]["failures"].append(str(error).splitlines()[0])
            _same_screen(results)
    _summarize(results)
    return results


def _desktops(args: argparse.Namespace, probe: Path) -> dict[str, dict[str, Any]]:
    results: dict[str, dict[str, Any]] = {}
    for count in range(1, args.runs + 1):
        for key, title, package in DESKTOPS:
            if args.only and key not in args.only:
                continue
            print(f"run {count} of {args.runs}: the whole {title} desktop", flush=True)
            result = {"title": title, "version": _version(package), "runs": [], "failures": []}
            try:
                measured = measure_desktop(key, args.user, probe)
            except SessionError as error:
                print(error, file=sys.stderr, flush=True)
                results.setdefault(key, result)["failures"].append(str(error).splitlines()[0])
                continue
            if measured is None:
                print(f"{title} is not installed, so not compared", flush=True)
                continue
            results.setdefault(key, result)["runs"].append(measured)
            _same_screen(results)
    _summarize(results)
    return results


def main() -> int:
    """Measure, print the table, and write the report."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("--user", default=os.environ.get("SUDO_USER"), help="account that the sessions run as")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--only", type=lambda s: s.split(","), default=None, help="keys of the ones to measure")
    parser.add_argument("--desktops", action="store_true", help="measure whole desktops, not compositors")
    parser.add_argument("--release-dir", type=Path, default=None, help="folder with the release build of neodesk-comp")
    parser.add_argument("--git-commit", default=None, help="commit of that build, if this is not its Git folder")
    parser.add_argument("--output", type=Path, default=REPORT_PATH)
    args = parser.parse_args()
    if os.geteuid() != 0 or not args.user or args.user == "root":
        parser.error("run this with sudo, and name an account that is not root with --user")
    args.git_commit = args.git_commit or _git("rev-parse", "HEAD")
    gpu, mesa = _gpu_and_mesa()
    with tempfile.TemporaryDirectory(prefix="nd-bench-", dir="/var/tmp") as made:
        folder = Path(made)
        folder.chmod(0o755)
        try:
            probe = build_first_window(folder)
            results = _desktops(args, probe) if args.desktops else _compositors(args, probe)
        except SessionError as error:
            print(error, file=sys.stderr)
            return 1
    report = json.loads(args.output.read_text(encoding="utf-8")) if args.output.exists() else {}
    part = "desktops" if args.desktops else "compositors"
    report = {k: v for k, v in report.items() if k in ("compositors", "desktops")} | {
        part: {
            "provenance": {
                "measured_at_utc": datetime.now(UTC).isoformat(timespec="seconds"),
                "git_commit": args.git_commit,
                "kernel": platform.uname().release,
                "cpu": _cpu_model(),
                "cores": os.cpu_count(),
                "gpu": gpu,
                "mesa": mesa,
                "ac_power": _ac_online(),
                "runs": args.runs,
            },
            "results": results,
        }
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    _scoreboard(results)
    print(f"Report written to {args.output}")
    return int(any(result.get("failures") for result in results.values()))


if __name__ == "__main__":
    raise SystemExit(main())
