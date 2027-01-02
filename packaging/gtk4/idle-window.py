#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
"""What an idle window gives back, and what its next frame costs (`patches/04-idle-window-images.patch`).

Needs a running desktop: a fullscreen window draws some frames, rests, and draws again. Prints the memory of this
program while it draws and after the rest, and how long a usual frame takes and the first ones after the rest. Start it
with `LD_LIBRARY_PATH` set to another build's folder to compare two of them.
"""

import argparse
import statistics
import sys
import time
from pathlib import Path

import gi

for name, version in (("Gdk", "4.0"), ("Gtk", "4.0")):
    gi.require_version(name, version)
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

USUAL_FRAMES, FIRST_FRAMES = 20, 5
WARM_UP = 5  # of the usual frames: the ones that fill GTK's caches
BETWEEN_FRAMES = 0.05  # seconds
UNTIL_SHOWN = 2.0  # seconds


def memory() -> dict[str, int]:
    """This program's memory in KiB: its share of the normal one, and what the graphics driver counts for it."""
    found = {"memory": 0}
    for line in Path("/proc/self/smaps_rollup").read_text(encoding="ascii").splitlines():
        if line.startswith("Pss:"):
            found["memory"] = int(line.split()[1])
    clients: dict[tuple[str, str], int] = {}  # several files may belong to one client of the driver
    for path in Path("/proc/self/fdinfo").iterdir():
        try:
            lines = dict(line.split(":", 1) for line in path.read_text(encoding="utf-8").splitlines() if ":" in line)
        except OSError:
            continue  # closed meanwhile
        for key, value in lines.items():
            if key.startswith(("drm-total-", "drm-shared-")):
                clients[lines.get("drm-client-id", "").strip(), key] = int(value.split()[0])
    for (_, key), size in sorted(clients.items()):
        found[key] = found.get(key, 0) + size
    return {key: size for key, size in found.items() if size}


def rest(seconds: float) -> None:
    """Let the main loop run for `seconds`."""
    loop = GLib.MainLoop()
    GLib.timeout_add(int(seconds * 1000), loop.quit)
    loop.run()


def frame(label: Gtk.Label, clock: Gdk.FrameClock) -> float:
    """Change the label; milliseconds from the start of its frame to the end."""
    loop = GLib.MainLoop()
    started = [0.0]
    handlers = (
        clock.connect("before-paint", lambda _clock: started.__setitem__(0, time.monotonic())),
        clock.connect("after-paint", lambda _clock: loop.quit()),
    )
    label.set_label(str(int(label.get_label()) + 1))
    loop.run()
    took = time.monotonic() - started[0]
    for handler in handlers:
        clock.disconnect(handler)
    return took * 1000


def main() -> int:
    """Measure and print."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rest", type=float, default=35, help="seconds without a frame")
    parser.add_argument("--rounds", type=int, default=3)
    options = parser.parse_args()
    label = Gtk.Label(label="0")
    window = Gtk.Window(title="Idle window", child=label)
    window.fullscreen()
    window.present()
    rest(UNTIL_SHOWN)
    clock = window.get_frame_clock()
    if clock is None:
        sys.stderr.write("the window is not on a screen\n")
        return 1
    sys.stdout.write(f"{type(window.get_renderer()).__name__}, {window.get_width()}x{window.get_height()}\n")
    for _ in range(options.rounds):
        usual = []
        for _ in range(USUAL_FRAMES):
            usual.append(frame(label, clock))
            rest(BETWEEN_FRAMES)
        drawn = memory()
        rest(options.rest)
        rested = memory()
        first = [frame(label, clock) for _ in range(FIRST_FRAMES)]
        after = " ".join(f"{milliseconds:.2f}" for milliseconds in first)
        sys.stdout.write(f"usual frame {statistics.median(usual[WARM_UP:]):.2f} ms, after the rest {after}\n")
        changes = (f"{key}: {drawn.get(key, 0)} -> {rested.get(key, 0)} KiB" for key in drawn | rested)
        sys.stdout.write(", ".join(changes) + "\n")
        sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
