"""Measure the desktop process against the Python warm host it replaces, on the headless test compositor.

``python -m tests.ui.shell_measure [--rounds N] [--build debug|release]`` runs the same scenario against both, each in
its own headless Sway on the machine's GPU (``harness.RENDER_NODE``) with the fixture apps and default settings
(full animations), and writes reports/shell-measurements.json:

* key to screen: the native ``neodesk`` command opens the dock, All applications, the launcher, the power menu and
  the window switcher and shows the key OSD's card (a key press runs exactly that); the host times each from the
  command's start (``started``) to the end of the first frame the surface paints, and ``neodesk stats`` reports it
  (the measurement shipped in ``neodesk stats``). The card goes by itself (1.6 s after the key), the others with
  their key again.
* idle: CPU time and wakeups (context switches of every thread) of the process and its children over IDLE_S while
  the dock rests (its orb breathing at its low rate), and their memory (resident set, proportional set).
* the transition: with Wayland's request log, the time between the dock surface's commits while All applications
  grows out of the dock (the native process only: the Python host has no transition).
* the switcher as on the owner's desktop: the output at scale 2 (2560 x 1600 pixels), a stand-in Hyprland with three
  windows and a grim that gives each a full-size picture; key to screen over the rounds, then memory.
* start-up: for each surface, a fresh process and its key pressed STARTUP_OFFSETS_S after the process was started
  (a key right after login or a restart); the host's key-to-screen time for it.

The native process's own memory after use (anonymous: what it allocated; the shared libraries' pages, about
95 MB of Mesa, LLVM and GTK mapped from files, are not its to reduce) must stay within MEMORY_BUDGET_KIB, or the
run fails. Each part
starts only on an idle machine (tests/idle.py; the run waits for it, then gives up); the 1-minute load average
as each part starts and ends is in the report.
"""

import argparse
import contextlib
import functools
import itertools
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from tests import cargo_target
from tests import idle as machine
from tests.images import save_png
from tests.ui import osd_look, shell_driver, volumes
from tests.ui.fake_hyprland import SIGNATURE, FakeHyprland
from tests.ui.shell_driver import PYTHON_HOST, ROOT, Shell, running, wait_for

REPORT = ROOT / "reports" / "shell-measurements.json"
OWNER_REPORT = ROOT / "reports" / "shell-measurements-owner-volumes.json"
CONFIG = """[search]
web_suggestions = false
browser_history = false

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]
"""
OWNER_CONFIG = """[search]
web_suggestions = false

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]
"""
SURFACES = {  # the command a key runs, and the name the surface shows (for tools that read the tree)
    "dock": (("dock", "toggle"), "All applications"),
    "all-apps": (("apps",), "Search all applications"),
    "launcher": (("launcher",), "Search"),
    "osd": (("osd", "show-volume"), "Volume"),  # the volume card (no PipeWire here: "No output")
    "power-menu": (("power-menu",), "Power"),
    "switcher": (("switcher",), "Window switcher"),  # outside Hyprland: it says the windows cannot be listed
}
GOES_BY_ITSELF = {"osd"}  # the card: shown again by its key, gone 1.6 s after it
STARTUP_OFFSETS_S = (0.2, 0.5, 1.0, 2.0)  # a key this long after the process was started
NOT_SHOWN = "nothing shown: the key was handled without the host"
# The owner's desktop for the switcher: Hyprland at scale 2 (1280 x 800 logical, 2560 x 1600 pixels) with three
# windows, each captured by grim at the full output size.
LIVE_WINDOWS = (("0x10", "id-browser", "test-browser", "Example page", "1"),
                ("0x20", "id-calc", "test-calculator", "Calculator", "2"),
                ("0x30", "id-term", "foot", "~/coding/neodesk: just rust", "3"))  # fmt: skip
LIVE_MONITOR = {
    "name": "HEADLESS-1", "description": "", "width": 2560, "height": 1600, "refreshRate": 60.0, "x": 0, "y": 0,
    "scale": 2.0, "transform": 0, "focused": True, "disabled": False, "availableModes": [],
}  # fmt: skip
CAPTURE_PX = (2560, 1600)
GRIM_CAT = "#!/bin/sh\nexec cat {picture}\n"
# The native process's anonymous memory after the measured use (KiB). The owner's machine had 130 MB after ten
# switcher openings (2026-11-22, freed pictures held by the allocator); 74 MB with them returned.
MEMORY_BUDGET_KIB = 100 * 1024
SETTLE_S = 3.0
IDLE_S = 10.0
CLOSING_S = 0.5
CARD_S = 1.6  # the key OSD's card goes by itself this long after its key
# A surface stays open this long before the key closes it, as when a person looks at it: the switcher's pictures
# arrive, are drawn and kept. Closed at once, every picture came after the switcher had closed and was dropped, so
# the measurement never held one (live 110 MB anonymous after use, the harness 94).
LOOK_S = 1.0
CARGO = shutil.which("cargo") or "cargo"
COMMIT = re.compile(r"\[(\d+):(\d+):(\d+\.\d+)\][^\n]*?-> wl_surface#(\d+)\.commit\(\)")  # wall clock
SHEET_MS = 360  # the sheet grows in this long (crates/neodesk-shell/src/dock/motion.rs SHEET_MS, at speed 1)
TRANSITION_S = 1.0  # waited out after the key: the transition and the frames after it
TICKS = os.sysconf("SC_CLK_TCK")


def descendants(pid: int) -> list[int]:
    """``pid`` and every process under it (a process that ends while they are listed is left out)."""
    found = [pid]
    with contextlib.suppress(FileNotFoundError):
        for task in Path(f"/proc/{pid}/task").iterdir():
            with contextlib.suppress(FileNotFoundError):
                for child in (task / "children").read_text().split():
                    found += descendants(int(child))
    return found


def cpu_and_switches(root: int) -> tuple[float, int]:
    """Seconds of CPU used and context switches made so far by ``root`` and every process under it (all threads).

    Each process counts its own time and its collected children's (cutime, cstime): a helper that ends between two
    readings (the package lookup All applications starts) is counted in its parent's then. The context switches of a
    process that has ended are not kept anywhere: they are left out.
    """
    seconds, switches = 0.0, 0
    for pid in descendants(root):
        try:
            fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
            statuses = [(task / "status").read_text() for task in Path(f"/proc/{pid}/task").iterdir()]
        except FileNotFoundError:
            continue  # ended meanwhile: its time is in its parent's once collected
        seconds += sum(int(field) for field in fields[11:15]) / TICKS  # utime, stime, cutime, cstime
        for status in statuses:
            for line in status.splitlines():
                if line.startswith(("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches")):
                    switches += int(line.split()[1])
    return seconds, switches


def memory_kib(pids: list[int]) -> dict[str, object]:
    """Resident and proportional set sizes of ``pids`` together and each, in KiB (those still running)."""
    each: dict[str, dict[str, int]] = {}
    for pid in pids:
        sizes = {"rss_kib": 0, "pss_kib": 0, "anon_kib": 0}
        try:
            rollup = Path(f"/proc/{pid}/smaps_rollup").read_text()
            name = " ".join(Path(f"/proc/{pid}/cmdline").read_bytes().decode().split("\0")[:3]).strip()
        except FileNotFoundError:
            continue
        for line in rollup.splitlines():
            if line.startswith("Rss:"):
                sizes["rss_kib"] = int(line.split()[1])
            elif line.startswith("Pss:"):
                sizes["pss_kib"] = int(line.split()[1])
            elif line.startswith("Anonymous:"):
                sizes["anon_kib"] = int(line.split()[1])
        each[f"{pid} {Path(name.split()[0]).name} {' '.join(name.split()[1:])}".strip()] = sizes
    return {
        "rss_kib": sum(v["rss_kib"] for v in each.values()),
        "pss_kib": sum(v["pss_kib"] for v in each.values()),
        "anon_kib": sum(v["anon_kib"] for v in each.values()),
        "each": each,
    }


def idle(shell: Shell) -> dict[str, object]:
    """CPU, wakeups and memory while the dock rests."""
    time.sleep(SETTLE_S)  # started up: the first frames and the app list are behind it
    cpu0, sw0 = cpu_and_switches(shell.process.pid)
    time.sleep(IDLE_S)
    cpu1, sw1 = cpu_and_switches(shell.process.pid)
    pids = descendants(shell.process.pid)
    return {
        "processes": len(pids),
        "cpu_percent": round(100 * (cpu1 - cpu0) / IDLE_S, 2),
        "wakeups_per_s": round((sw1 - sw0) / IDLE_S, 1),
        **memory_kib(pids),
    }


def count(shell: Shell, kind: str) -> int:
    """How many times the host has timed ``kind``."""
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    latency = stats["latency"]
    assert isinstance(latency, dict)
    figures = latency.get(kind)
    return int(figures["count"]) if isinstance(figures, dict) else 0  # type: ignore[arg-type]


def _press(shell: Shell, kind: str, words: tuple[str, ...], done: int) -> None:
    """The key opens ``kind`` (its ``done + 1``-th timing: the frame that shows it was drawn); after a look, closes it.

    Nothing reads the accessibility tree meanwhile: asked for a window by index as a surface hides, GTK 4.24.1
    crashes (tests/ui/test_gtk_atspi_crash.py), and the Python warm host, which has no guard against it, stopped
    answering in the middle of runs ("connection refused").
    """
    assert shell.neodesk(*words).returncode == 0
    assert wait_for(lambda: count(shell, kind) > done), f"{kind} was timed"
    if kind in GOES_BY_ITSELF:
        time.sleep(CARD_S)
    else:
        time.sleep(LOOK_S)
        assert shell.neodesk(*words).returncode == 0  # the key again closes it
    time.sleep(CLOSING_S)  # the closing motion has ended before the next key


def key_to_screen(shell: Shell, rounds: int) -> dict[str, object]:
    """Open and close each surface ``rounds`` times with the ``neodesk`` command; the host's figures."""
    for kind, (words, _shows) in SURFACES.items():
        for done in range(rounds):
            _press(shell, kind, words, done)
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    latency = stats["latency"]
    assert isinstance(latency, dict)
    return {kind: latency[kind] for kind in SURFACES}


def latest(shell: Shell, kind: str) -> float | None:
    """The host's worst key-to-screen time for ``kind`` (with one key: that key's), None before it is timed."""
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    figures = stats["latency"].get(kind) if isinstance(stats["latency"], dict) else None
    worst = figures.get("worst_ms") if isinstance(figures, dict) else None
    return float(worst) if isinstance(worst, (int, float)) else None


def answered(shell: Shell, kind: str) -> bool:
    """Whether the host answers and has timed ``kind``."""
    return shell.answers() and latest(shell, kind) is not None


def startup(tmp_path: Path, command: list[str] | None, config: str, extra: dict[str, str]) -> dict[str, object]:
    """Each surface's key at STARTUP_OFFSETS_S after the process is started (a key right after login or a restart).

    A key before the host's socket is there does nothing: the command's message is recorded instead.

    A fresh process for each: the key is pressed (the ``neodesk`` command run) that long after the process was
    started, as on the owner's machine after ``systemctl --user restart neodesk-warm``; the figure is the host's own
    key-to-screen time for it.
    """
    found: dict[str, object] = {}
    for kind, (words, _shows) in SURFACES.items():
        figures: dict[str, float | str | None] = {}
        found[kind] = figures
        for offset in STARTUP_OFFSETS_S:
            folder = tmp_path / f"{kind}-{offset}"
            folder.mkdir(parents=True)
            with running(folder, config, gpu=True, command=command, extra_env=extra, wait=False) as shell:
                time.sleep(max(0.0, shell.started + offset - time.monotonic()))
                pressed = shell.neodesk(*words)
                if pressed.returncode != 0:  # its socket was not there yet: the key did nothing
                    figures[str(offset)] = pressed.stderr.strip()
                    continue
                if not wait_for(functools.partial(answered, shell, kind)):
                    figures[str(offset)] = NOT_SHOWN  # `neodesk osd` without a host makes the change itself
                    continue
                figures[str(offset)] = latest(shell, kind)
    return found


def _live_clients() -> bytes:
    return json.dumps(
        [
            {
                "address": address, "stableId": stable_id, "class": cls, "initialClass": cls, "title": title,
                "workspace": {"id": index + 1, "name": workspace}, "mapped": True, "focusHistoryID": index,
            }
            for index, (address, stable_id, cls, title, workspace) in enumerate(LIVE_WINDOWS)
        ]
    ).encode()  # fmt: skip


def _live_hyprland(request: str) -> bytes:
    if request == "j/clients":
        return _live_clients()
    if request == "j/monitors all":
        return json.dumps([LIVE_MONITOR]).encode()
    return b"[]" if request.startswith("j/") else b"ok"


def switcher_live(tmp_path: Path, command: list[str] | None, rounds: int, extra: dict[str, str]) -> dict[str, object]:
    """The switcher as on the owner's desktop: key to screen, memory.

    Scale 2, three windows, full-size captures, an image wallpaper, the owner's icon theme.
    """
    picture = tmp_path / "capture.ppm"
    width, height = CAPTURE_PX
    tmp_path.mkdir(parents=True, exist_ok=True)
    volumes.desktop_settings(tmp_path / "home")
    pixels = bytes(range(256)) * (width * height * 3 // 256)
    picture.write_bytes(b"P6\n%d %d\n255\n" % (width, height) + pixels)
    wallpaper = tmp_path / "wallpaper.png"
    save_png(width, height, pixels, wallpaper)
    config = f'{CONFIG}\n[wallpaper]\nmode = "image"\nimage = "{wallpaper}"\n'
    env = extra | {"HYPRLAND_INSTANCE_SIGNATURE": SIGNATURE}
    grim = GRIM_CAT.format(picture=picture)
    with running(tmp_path, config, gpu=True, command=command, extra_env=env, programs={"grim": grim}) as shell:
        osd_look.scale_2x(shell.session)
        hyprland = FakeHyprland(shell.session.runtime_dir, _live_hyprland)
        try:
            time.sleep(SETTLE_S)
            for done in range(rounds):
                _press(shell, "switcher", ("switcher",), done)
            stats = shell.request("stats")
            assert isinstance(stats, dict)
            assert isinstance(stats["latency"], dict)
            return {"key_to_screen": stats["latency"]["switcher"], "after_use": idle(shell)}
        finally:
            hyprland.close()


def transition(tmp_path: Path) -> dict[str, object]:
    """The intervals between the dock surface's frames while All applications grows out of it."""
    with running(tmp_path, CONFIG, gpu=True, extra_env={"WAYLAND_DEBUG": "client"}) as shell:
        time.sleep(SETTLE_S)
        start = shell.log.stat().st_size
        assert shell.neodesk("apps").returncode == 0
        time.sleep(TRANSITION_S)
        with shell.log.open("rb") as log:
            log.seek(start)
            written = log.read().decode(errors="replace")
    commits: dict[str, list[float]] = {}
    for hours, minutes, seconds, surface in COMMIT.findall(written):
        stamp_ms = ((int(hours) * 60 + int(minutes)) * 60 + float(seconds)) * 1000
        commits.setdefault(surface, []).append(stamp_ms)
    frames = max(commits.values(), key=len)  # the dock's surface: the one drawing the motion
    window = [t for t in frames if t - frames[0] <= SHEET_MS]
    gaps = [b - a for a, b in itertools.pairwise(window)]
    return {
        "frames": len(window),
        "frame_gaps_ms": [round(g, 1) for g in gaps],
        "median_frame_ms": round(statistics.median(gaps), 1),
        "worst_frame_ms": round(max(gaps), 1),
        "frames_over_20ms": sum(1 for g in gaps if g > 20),
    }


def measure(tmp_path: Path, command: list[str] | None, rounds: int, *, owner: bool = False) -> dict[str, object]:
    """Every figure for the native process (``command`` None) or the reference (``owner``: at the owner's volumes)."""
    found: dict[str, object] = {}
    for part in ("idle", "transition"):
        (tmp_path / part).mkdir(parents=True)
    config, extra = CONFIG, {}
    if owner:  # the browser history read on each opening, this machine's apps and icons, a full file index
        home = tmp_path / "idle" / "home"
        volumes.populate(home)
        volumes.desktop_settings(home)
        config, extra = OWNER_CONFIG, {"XDG_DATA_DIRS": f"{tmp_path / 'idle' / 'data'}:{volumes.DATA_DIRS}"}
    loads: dict[str, list[float]] = {}  # the 1-minute load average as each part starts (idle) and ends
    found["load"] = loads
    loads["main"] = [machine.wait_idle()]
    with running(tmp_path / "idle", config, gpu=True, command=command, extra_env=extra) as shell:
        found["idle"] = idle(shell)
        found["key_to_screen"] = key_to_screen(shell, rounds)
        found["after_use"] = idle(shell)
    loads["main"].append(machine.load())
    loads["switcher_live"] = [machine.wait_idle()]
    found["switcher_live"] = switcher_live(tmp_path / "switcher-live", command, rounds, extra)
    loads["switcher_live"].append(machine.load())
    loads["startup"] = [machine.wait_idle()]
    found["startup"] = startup(tmp_path / "startup", command, config, extra)
    loads["startup"].append(machine.load())
    if command is None:
        loads["transition"] = [machine.wait_idle()]
        found["transition"] = transition(tmp_path / "transition")
        loads["transition"].append(machine.load())
    return found


def over_budget(native: dict[str, object]) -> list[str]:
    """Where the native process's anonymous memory after use is over MEMORY_BUDGET_KIB."""
    found = []
    for part in ("after_use", "switcher_live"):
        figures = native[part]
        assert isinstance(figures, dict)
        used = figures["after_use"] if part == "switcher_live" else figures
        assert isinstance(used, dict)
        each = used["each"]
        assert isinstance(each, dict)
        anon = next(int(v["anon_kib"]) for k, v in each.items() if "neodesk-shell" in k)  # the process itself
        if anon > MEMORY_BUDGET_KIB:
            found.append(f"{part}: neodesk-shell {anon} KiB anonymous > {MEMORY_BUDGET_KIB} KiB")
    return found


def main() -> int:
    """Measure both and write the report."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--build", choices=["debug", "release"], default="release")
    parser.add_argument("--volumes", choices=["fixtures", "owner"], default="fixtures")
    parser.add_argument("--hosts", choices=["both", "native", "python"], default="both", help="the other is kept")
    args = parser.parse_args()
    if args.build == "release":
        subprocess.run(  # noqa: S603 - builds the repository's own binaries
            [
                CARGO,
                "build",
                "--release",
                "-q",
                "-p",
                "neodesk",
                "-p",
                "neodesk-shell",
                "--bins",
                "--example",
                "test_input",
            ],
            cwd=ROOT,
            check=True,
        )
        release = cargo_target.release()
        shell_driver.BINARY, shell_driver.INPUT = release / "neodesk-shell", release / "examples" / "test_input"
    report = {
        "method": __doc__,
        "build": args.build,
        "rounds": args.rounds,
        "gpu": True,
        "measured": time.strftime("%Y-%m-%d %H:%M"),
    }
    with tempfile.TemporaryDirectory(prefix="neodesk-measure-") as scratch:
        owner = args.volumes == "owner"
        report["volumes"] = args.volumes
        written = OWNER_REPORT if args.volumes == "owner" else REPORT
        written.parent.mkdir(exist_ok=True)
        if args.hosts != "both":  # the other host's figures, as last measured
            earlier = json.loads(written.read_text(encoding="utf-8"))
            report |= {host: earlier[host] for host in ("native", "python") if host != args.hosts and host in earlier}
        for host, command in (("native", None), ("python", PYTHON_HOST)):
            if args.hosts in {"both", host}:
                report[host] = measure(Path(scratch) / host, command, args.rounds, owner=owner)
                written.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")  # kept if the next fails
    print(json.dumps({k: v for k, v in report.items() if k != "method"}, indent=2))
    native = report["native"]
    assert isinstance(native, dict)
    if problems := over_budget(native):
        print("over the memory budget:\n" + "\n".join(problems), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
