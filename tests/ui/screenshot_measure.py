# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Measure screenshots on the headless test compositor rendering on the machine's GPU, as the owner's screen is set up.

``python -m tests.ui.screenshot_measure [--rounds N] [--outputs 1|2] [--hyprland]
[--build debug|release]`` writes
reports/screenshot-measurements.json (with two outputs, …-2.json; with ``--hyprland``, on the real Hyprland nested in
the headless Sway with the owner's blur, …-hyprland.json: what the copy costs is the compositor's):

* key to overlay: the native ``neodesk screenshot selection`` (what Alt+Shift+Super+4 runs) and ``toolbar`` (Print
  Screen), from the command's start to the end of the overlay's first frame (``neodesk stats``, kind ``screenshot``),
  the first press after start included (the first round's figure is kept on its own);
* after a pause: the toolbar key once more after PAUSE_S without any key (longer than GTK's renderer keeps what it
  has not used, 15 s by default: ``memory::keep_gpu_caches``), counted on its own and in the figures;
* idle: CPU and wakeups of the whole process over IDLE_S, and of the capture thread alone (``neodesk-screen``), before
  any capture and again after the captures;
* memory: the process's anonymous memory before any capture, after ``rounds`` whole-screen captures (saved, copied,
  thumbnail gone) once freed memory has been handed back, and the difference.

The output is 2560 x 1600 at scale 2 (the owner's MacBook); with ``--outputs 2`` a second one is 1920 x 1080 at scale 1
beside it (the owner's Acer), and every key copies both. Whether the copies were kept on the GPU is in the report
(``on_gpu``). Each part starts only on an idle machine (tests/idle.py); the 1-minute load average as each starts and
ends is in the report. The release build is measured (``--build debug``: the debug one).
"""

import argparse
import functools
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from tests import cargo_target, idle
from tests.neodesk import ipc
from tests.ui import shell_driver
from tests.ui.harness import Session
from tests.ui.screenshot_goldens import backdrop
from tests.ui.shell_driver import Shell, running, wait_for
from tests.ui.shell_measure import cpu_and_switches, descendants, memory_kib

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "reports" / "screenshot-measurements.json"
SWAYMSG = "/usr/bin/swaymsg"
KIND = "screenshot"
CAPTURE_THREAD = "neodesk-screen"
WARM_S = 6.0  # the start-up work (the screenshot surfaces are made ahead) is done
IDLE_S = 10.0
LOOK_S = 0.5
THUMBNAIL_GONE_S = 6.0  # the thumbnail goes 5 s after its capture
HANDED_BACK_S = 3.0  # freed memory is handed back 2 s after the last window hides
BUDGET_MS = 50.0
PAUSE_S = 20.0
SECOND_OUTPUT = ("HEADLESS-2", "1920x1080", "1", "1280")  # name, mode, scale, x: the owner's Acer V226HQL


def _scale_two(session: Session) -> None:
    sock = next(session.runtime_dir.glob("sway-ipc.*.sock"))
    command = [SWAYMSG, "-s", str(sock), "output", "HEADLESS-1", "mode", "2560x1600", "scale", "2"]
    subprocess.run(command, env=session.env, check=True, capture_output=True)  # noqa: S603


def _owners_two(session: Session) -> None:
    _scale_two(session)
    sock = next(session.runtime_dir.glob("sway-ipc.*.sock"))
    sway = [SWAYMSG, "-s", str(sock)]
    name, mode, scale, x = SECOND_OUTPUT
    subprocess.run([*sway, "create_output"], env=session.env, check=True, capture_output=True)  # noqa: S603
    command = [*sway, "output", name, "mode", mode, "scale", scale, "position", x, "0"]
    subprocess.run(command, env=session.env, check=True, capture_output=True)  # noqa: S603


def _status(shell: Shell) -> dict[str, ipc.JsonValue]:
    answer = shell.request("screenshot", action="status")
    assert isinstance(answer, dict)
    return answer


def _figures(shell: Shell) -> dict[str, ipc.JsonValue]:
    stats = shell.request("stats")
    assert isinstance(stats, dict)
    latency = stats["latency"]
    assert isinstance(latency, dict)
    figures = latency.get(KIND)
    return figures if isinstance(figures, dict) else {}


def _last_saved(shell: Shell) -> str | None:
    """The file saved last (None before any)."""
    files = _status(shell)["saved"]
    return str(files[-1]) if isinstance(files, list) and files else None


def _saved_since(shell: Shell, last: str | None) -> bool:
    """Whether a file was saved after ``last``."""
    return _last_saved(shell) != last


def thread_switches(pid: int, name: str) -> int:
    """Context switches so far of the threads of ``pid`` called ``name``."""
    total = 0
    for task in Path(f"/proc/{pid}/task").iterdir():
        try:
            if (task / "comm").read_text().strip() != name:
                continue
            for line in (task / "status").read_text().splitlines():
                if line.startswith(("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches")):
                    total += int(line.split()[1])
        except FileNotFoundError:
            continue
    return total


def _idle(shell: Shell) -> dict[str, object]:
    pid = shell.process.pid
    cpu0, all0 = cpu_and_switches(pid)
    thread0 = thread_switches(pid, CAPTURE_THREAD)
    time.sleep(IDLE_S)
    cpu1, all1 = cpu_and_switches(pid)
    thread1 = thread_switches(pid, CAPTURE_THREAD)
    return {
        "cpu_percent": round(100 * (cpu1 - cpu0) / IDLE_S, 2),
        "wakeups_per_s": round((all1 - all0) / IDLE_S, 1),
        "capture_thread_wakeups": thread1 - thread0,
    }


def _anon_kib(shell: Shell) -> int:
    found = memory_kib(descendants(shell.process.pid))["anon_kib"]
    assert isinstance(found, int)
    return found


def _open_and_cancel(shell: Shell, action: str, done: int) -> None:
    assert shell.neodesk("screenshot", action).returncode == 0
    assert wait_for(lambda: int(str(_figures(shell).get("count", 0))) > done), "the overlay was timed"
    time.sleep(LOOK_S)
    shell.key("Escape")
    assert wait_for(lambda: not _status(shell)["open"])


def measure(tmp_path: Path, rounds: int, outputs: int = 1, *, hyprland: bool = False) -> dict[str, object]:
    """The whole measurement in one process."""
    wallpaper = tmp_path / "backdrop.png"
    backdrop(2560, 1600, wallpaper)
    config = f'[wallpaper]\nmode = "image"\nimage = "{wallpaper}"\n'
    report: dict[str, object] = {}
    prepare = _scale_two if outputs == 1 else _owners_two
    nested = {"hyprland": ""} if hyprland else {"gpu": True, "prepare": prepare}
    with running(tmp_path, config, a11y=False, **nested) as shell:
        time.sleep(WARM_S)
        report["load_at_start"] = idle.wait_idle()
        report["idle_before"] = _idle(shell)
        report["anon_kib_before"] = _anon_kib(shell)
        _open_and_cancel(shell, "selection", 0)
        first = _figures(shell).get("worst_ms")
        report["first_key_ms"] = first
        for done in range(1, rounds):
            _open_and_cancel(shell, "selection" if done % 2 else "toolbar", done)
        time.sleep(PAUSE_S)
        before_pause = _figures(shell)
        report["load_before_pause_key"] = idle.load()
        _open_and_cancel(shell, "toolbar", rounds)
        after_pause = _figures(shell)
        # the figures keep no single sample: the key after the pause took at most the worst after it
        report["after_pause_at_most_ms"] = after_pause.get("worst_ms")
        report["worst_before_pause_ms"] = before_pause.get("worst_ms")
        report["key_to_overlay"] = after_pause
        report["load_after_keys"] = idle.load()
        report["on_gpu"] = _status(shell)["on_gpu"]
        for _ in range(rounds):
            before = _last_saved(shell)
            assert shell.neodesk("screenshot", "screen").returncode == 0
            assert wait_for(functools.partial(_saved_since, shell, before)), "saved"
        time.sleep(THUMBNAIL_GONE_S + HANDED_BACK_S)
        anon_before, anon_after = int(str(report["anon_kib_before"])), _anon_kib(shell)
        report["anon_kib_after_captures"] = anon_after
        report["anon_kib_growth"] = anon_after - anon_before
        report["load_before_idle_after"] = idle.wait_idle()
        report["idle_after"] = _idle(shell)
        report["load_at_end"] = idle.load()
        report["captures"] = _status(shell)["captures"]
    return report


def main() -> int:
    """Measure and write the report; non-zero when the key-to-overlay p95 is over budget."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rounds", type=int, default=20)
    parser.add_argument("--build", choices=("debug", "release"), default="release")
    parser.add_argument("--outputs", type=int, choices=(1, 2), default=1)
    parser.add_argument("--hyprland", action="store_true", help="on the nested Hyprland (one output)")
    args = parser.parse_args()
    if args.build == "release":  # built first: cargo build --release -p neodesk -p neodesk-shell --bins --examples
        release = cargo_target.release()
        shell_driver.BINARY, shell_driver.INPUT = release / "neodesk-shell", release / "examples" / "test_input"
    with tempfile.TemporaryDirectory(prefix="nd-shot-measure-") as folder:
        found = measure(Path(folder), args.rounds, args.outputs, hyprland=args.hyprland)
        compositor = "hyprland" if args.hyprland else "sway"
        report = {
            "build": args.build,
            "compositor": compositor,
            "rounds": args.rounds,
            "outputs": args.outputs,
            **found,
        }
    kind = "-hyprland" if args.hyprland else f"-{args.outputs}" if args.outputs != 1 else ""
    path = REPORT.with_name(f"{REPORT.stem}{kind}.json")
    path.parent.mkdir(exist_ok=True)
    path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    p95 = report["key_to_overlay"].get("p95_ms") if isinstance(report["key_to_overlay"], dict) else None
    return 0 if isinstance(p95, (int, float)) and p95 <= BUDGET_MS else 1


if __name__ == "__main__":
    sys.exit(main())
