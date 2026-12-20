# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Spike (File Explorer, Phase 0): Mica drawn from the wallpaper at the window's place, following moves (THEME-03, Q4).

Runs ``crates/neodesk-explorer/examples/spike_mica.rs`` (see there for how it draws) on the nested Hyprland of the
glass audit (``tests/ui/hyprland_nest.py``), never the owner's, with a staged wallpaper (a left-to-right rainbow, so
the colour at a point of the window says which part of the monitor's wallpaper is drawn there). For each way to blur
(``live``: GTK's blur node every frame; ``baked``: blurred once into a texture), it measures the paint time of 120
frames in a row, the time from moving the window to the frame drawn at the new place, and the window's memory; it
checks on the screen that the wallpaper is drawn at the window's place before and after moves, and keeps
screenshots of Mica and Mica Alt, dark and light, to look at. Every wait has a ceiling.

Run: ``packaging/test-scope.sh .venv/bin/python -m tests.spikes.mica [report.json]``
"""

import colorsys
import itertools
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

import cairo

from tests import cargo_target, idle
from tests.spikes.minimise_special import clients, dispatch, read_line, save_png
from tests.ui.hyprland_nest import SCALE, SCREEN, Nest, nested_hyprland
from tests.ui.shell_driver import decode_ppm

BUILD_TIMEOUT_S = 3600
FRAMES = 120
RADIUS = 60  # logical pixels: Mica's wallpaper shows only as broad colour
WINDOW_W, WINDOW_H = 700, 450
PLACES = ((200, 150), (500, 250), (80, 300), (420, 60), (560, 330), (200, 150))
SAMPLE_X = (40, WINDOW_W - 40)  # window-local logical points whose colour is checked
SAMPLE_Y = WINDOW_H // 2
HUE_SPAN = 300.0  # the wallpaper's hue goes from 0 (left edge) to 300 degrees (right edge)
HUE_TOLERANCE = 12.0  # degrees: the blur and the tint's luminosity keep the hue, within the blur's reach
LINES_PER_WAIT = 400  # frame and move lines read before a wait gives up (each read has its own ceiling)
SHOTS = Path(tempfile.gettempdir()) / "neodesk-spikes"
VARIANTS = (("live", "mica", "dark"), ("baked", "mica", "dark"), ("baked", "alt", "dark"), ("baked", "mica", "light"))


def build() -> Path:
    """The spike's binary, built first."""
    subprocess.run(
        ["cargo", "build", "--quiet", "--locked", "-p", "neodesk-explorer", "--example", "spike_mica"],  # noqa: S607
        cwd=cargo_target.ROOT,
        check=True,
        timeout=BUILD_TIMEOUT_S,
    )
    return cargo_target.debug() / "examples" / "spike_mica"


def wallpaper(path: Path) -> None:
    """A staged wallpaper at the monitor's resolution: a rainbow from left to right."""
    width, height = SCREEN[0] * SCALE, SCREEN[1] * SCALE
    surface = cairo.ImageSurface(cairo.FORMAT_RGB24, width, height)
    context = cairo.Context(surface)
    gradient = cairo.LinearGradient(0, 0, width, 0)
    steps = 60
    for step in range(steps + 1):
        red, green, blue = colorsys.hsv_to_rgb(HUE_SPAN / 360 * step / steps, 1.0, 1.0)
        gradient.add_color_stop_rgb(step / steps, red, green, blue)
    context.set_source(gradient)
    context.paint()
    surface.write_to_png(str(path))


def expected_hue(x: float) -> float:
    """The wallpaper's hue at logical x on the monitor."""
    return HUE_SPAN * x / SCREEN[0]


def hue_at(screen: Any, x: int, y: int) -> float:  # noqa: ANN401 - the decoded screenshot
    """The hue (degrees) of the screenshot at logical (x, y)."""
    at = ((y * SCALE) * screen.width + x * SCALE) * 3
    red, green, blue = (screen.pixels[at + i] / 255 for i in range(3))
    return colorsys.rgb_to_hsv(red, green, blue)[0] * 360


def placement_error(nest: Nest, place: tuple[int, int]) -> float:
    """The largest hue difference (degrees) between the window's samples and the wallpaper behind those points."""
    screen = decode_ppm(nest.screenshot())
    errors = []
    for local in SAMPLE_X:
        x, y = place[0] + local, place[1] + SAMPLE_Y
        errors.append(abs(hue_at(screen, x, y) - expected_hue(x)))
    return max(errors)


def lines_until(window: subprocess.Popen[bytes], done: Any, what: str) -> list[str]:  # noqa: ANN401 - a predicate
    """The window's lines up to and including the first for which ``done`` holds; bounded."""
    seen = []
    for _ in range(LINES_PER_WAIT):
        line = read_line(window, what)
        seen.append(line)
        if done(line):
            return seen
    msg = f"no {what} in {LINES_PER_WAIT} lines"
    raise TimeoutError(msg)


def at(line: str, place: tuple[int, int]) -> bool:
    """Whether a ``frame`` line was drawn at ``place``."""
    words = line.split()
    return words[0] == "frame" and (float(words[2]), float(words[3])) == place


def now_us() -> int:
    """CLOCK_MONOTONIC in microseconds (the clock the window stamps its lines with)."""
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000


def rss_kb(pid: int) -> int:
    """The process's resident memory."""
    status = Path(f"/proc/{pid}/status").read_text(encoding="utf-8")
    return int(next(line for line in status.splitlines() if line.startswith("VmRSS:")).split()[1])


def place_window(nest: Nest, address: str, place: tuple[int, int]) -> None:
    dispatch(nest, f'hl.dsp.window.move({{ x = {place[0]}, y = {place[1]}, window = "address:{address}" }})')


def run_variant(nest: Nest, binary: Path, picture: Path, variant: tuple[str, str, str]) -> dict[str, Any]:  # noqa: PLR0915 - one scripted scenario
    """One way of drawing Mica: its frame times, move latency, memory and placement on screen."""
    strategy, kind, theme = variant
    arguments = [str(picture), str(SCREEN[0]), str(SCREEN[1]), strategy, kind, theme, str(RADIUS)]
    window = subprocess.Popen(  # noqa: S603 - the spike just built, with fixed arguments
        [str(binary), *arguments],
        env=nest.env | {"GDK_BACKEND": "wayland"},
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
    )
    result: dict[str, Any] = {"strategy": strategy, "kind": kind, "theme": theme, "radius": RADIUS}
    try:
        lines_until(window, lambda line: line == "ready", "ready line")
        address = ""
        deadline = time.monotonic() + 10
        while not address:
            if time.monotonic() > deadline:
                msg = "the Mica window never mapped"
                raise TimeoutError(msg)
            address = next((c["address"] for c in clients(nest) if c["pid"] == window.pid), "")
            time.sleep(0.05)
        target = f'window = "address:{address}"'
        dispatch(nest, f'hl.dsp.window.float({{ action = "enable", {target} }})')
        dispatch(nest, f"hl.dsp.window.resize({{ x = {WINDOW_W}, y = {WINDOW_H}, {target} }})")
        place_window(nest, address, PLACES[0])
        lines_until(window, lambda line: at(line, PLACES[0]), "first frame at its place")
        assert window.stdin is not None
        window.stdin.write(f"measure {FRAMES}\n".encode())
        window.stdin.flush()
        frames = lines_until(window, lambda line: line == "measured", "measured frames")
        paints = sorted(int(line.split()[1]) / 1000 for line in frames if line.startswith("frame"))
        result["paint_ms"] = {
            "frames": len(paints),
            "median": round(statistics.median(paints), 2),
            "p95": round(paints[int(len(paints) * 0.95) - 1], 2),
            "max": round(paints[-1], 2),
        }
        stamps = [int(line.split()[4]) for line in frames if line.startswith("frame")]
        gaps = sorted((later - earlier) / 1000 for earlier, later in itertools.pairwise(stamps))
        result["frame_interval_ms"] = {"median": round(statistics.median(gaps), 2), "max": round(gaps[-1], 2)}
        result["rss_mb"] = round(rss_kb(window.pid) / 1024, 1)
        latencies, errors = [], [round(placement_error(nest, PLACES[0]), 1)]
        for place in PLACES[1:]:
            started = now_us()
            place_window(nest, address, place)
            drawn = lines_until(window, lambda line, place=place: at(line, place), f"frame at {place}")[-1]
            latencies.append(round((int(drawn.split()[4]) - started) / 1000, 1))
            time.sleep(0.3)  # the screenshot shows the composited frame
            errors.append(round(placement_error(nest, place), 1))
        result["move_to_frame_ms"] = {"each": latencies, "median": statistics.median(latencies), "max": max(latencies)}
        result["hue_error_degrees"] = errors
        result["follows_moves"] = max(errors) <= HUE_TOLERANCE
        shot = SHOTS / f"mica-{strategy}-{kind}-{theme}.png"
        ppm = SHOTS / "mica.ppm"
        SHOTS.mkdir(parents=True, exist_ok=True)
        ppm.write_bytes(nest.screenshot())
        save_png(ppm, shot)
        result["screenshot"] = str(shot)
    finally:
        window.terminate()
        try:
            window.wait(timeout=10)
        except subprocess.TimeoutExpired:
            window.kill()
            window.wait(timeout=10)
    return result


def run(work: Path) -> dict[str, Any]:
    """Every variant on one nested Hyprland."""
    binary = build()
    picture = work / "wallpaper.png"
    wallpaper(picture)
    result: dict[str, Any] = {"load_before": idle.load(), "variants": []}
    with nested_hyprland(work) as nest:
        for variant in VARIANTS:
            result["variants"].append(run_variant(nest, binary, picture, variant))
    result["load_after"] = idle.load()
    return result


def main(argv: list[str]) -> int:
    """Run the spike and print (or write) what it found."""
    with tempfile.TemporaryDirectory(prefix="spike-mica-") as folder:
        result = run(Path(folder))
    text = json.dumps(result, indent=2, sort_keys=True)
    if argv:
        Path(argv[0]).write_text(text + "\n", encoding="utf-8")
    print(text)  # noqa: T201 - the spike's report
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
