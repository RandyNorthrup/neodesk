# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Hyprland itself, nested in the test's headless Sway, for what only the owner's compositor shows: its blur.

Glass panels ask the compositor to blur what is behind them (GTK sends CSS ``backdrop-filter`` as ext-background-
effect); Sway has no blur, so on the plain test compositor a frosted panel and a clear one look the same. Here the
real Hyprland runs as a window filling a 2560x1600 headless Sway output (rendered on the GPU), at scale 2 as on the
owner's MacBook, with the owner's blur settings and nothing else of theirs; NeoDesk's programs connect to it. Every
part is private to the test session (``tests/sandbox.py``): Sway's and Hyprland's sockets are in the session's runtime
folder, Hyprland's configuration and logs in the test's folders, and nothing reaches the owner's session.

Hyprland binds ``xdg_wm_base`` at a newer version than Sway offers; ``tests/ui/wayland_clamp.py`` sits between them.
"""

import contextlib
import json
import os
import shutil
import signal
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING

from tests.ui import wayland_clamp
from tests.ui.harness import CompositorUnavailableError, headless_sway

if TYPE_CHECKING:
    from collections.abc import Iterator

HYPRLAND = shutil.which("Hyprland")
HYPRCTL = shutil.which("hyprctl")
GRIM = "/usr/bin/grim"  # by full path: the tests shadow the user's tools
SCREEN = (1280, 800)  # logical pixels
SCALE = 2
SWAY_CONFIG = f"output HEADLESS-1 resolution {SCREEN[0] * SCALE}x{SCREEN[1] * SCALE} scale 1\ndefault_border none\n"
# The owner's Hyprland (~/.config/hypr/hyprland.lua, 2026-11-23): its blur, the rest left at Hyprland's defaults.
# Animations are off, as the owner has them; the logo, splash and start-up warning would be drawn over the screen.
HYPRLAND_CONFIG = f"""
hl.monitor({{ output = "", mode = "preferred", position = "auto", scale = {SCALE} }})
hl.config({{
    decoration = {{
        blur = {{ enabled = true, size = 10, passes = 3, noise = 0.02, vibrancy = 0.25, brightness = 0.9 }},
    }},
    animations = {{ enabled = false }},
    misc = {{ disable_hyprland_logo = true, disable_splash_rendering = true, disable_watchdog_warning = true }},
    ecosystem = {{ no_update_news = true, no_donation_nag = true }},
    xwayland = {{ enabled = false }},
}})
"""
# Hyprland keeps to itself: no systemd notifications, no environment exported to the user manager, no session
# target started, no crash reporter (the session's bus and runtime folder are private in any case).
# Hyprland's own windows (its welcome on a first run, its news after an update, its donation request) would open over
# the desktop under test: these programs, found first on Hyprland's PATH, do nothing.
HELPERS = ("hyprland-welcome", "hyprland-update-screen", "hyprland-donate-screen")
QUIET = {
    "HYPRLAND_NO_SD_NOTIFY": "1",
    "HYPRLAND_NO_SD_VARS": "1",
    "HYPRLAND_NO_SD_TARGET": "1",
    "HYPRLAND_NO_CRASHREPORTER": "1",
}
START_S = 20.0
POLL_S = 0.05
CLAMP_SOCKET = "wayland-clamp"
# A workaround for Hyprland 0.57.1's own defect: as it exits within 500 ms of a wlr-screencopy or toplevel-export copy,
# a share it still counts as running posts its end to the event socket already destroyed, and it crashes
# (docs/native/shell.md). The clients of a nest are stopped before it is, so this long after that no share is running.
SHARES_ENDED_S = 0.6
CRASHES = (-signal.SIGSEGV, -signal.SIGABRT, -signal.SIGBUS)


@dataclass(frozen=True)
class Nest:
    """A running nested Hyprland: the environment its clients use."""

    env: dict[str, str]  # WAYLAND_DISPLAY and HYPRLAND_INSTANCE_SIGNATURE are Hyprland's
    runtime_dir: Path

    def hyprctl(self, *words: str) -> str:
        """``hyprctl`` against this Hyprland (its answer)."""
        if HYPRCTL is None:
            msg = "hyprctl is not installed"
            raise CompositorUnavailableError(msg)
        done = subprocess.run([HYPRCTL, *words], env=self.env, capture_output=True, text=True, check=True)  # noqa: S603
        return done.stdout

    def layers(self) -> list[tuple[str, int, int, int, int]]:
        """Every mapped layer surface: its namespace and its box (logical pixels)."""
        found = []
        for output in json.loads(self.hyprctl("layers", "-j")).values():
            for level in output["levels"].values():
                found += [(s["namespace"], s["x"], s["y"], s["w"], s["h"]) for s in level]
        return found

    def screenshot(self) -> bytes:
        """The screen as Hyprland composited it, blur included: a binary PPM at the output's full resolution."""
        return subprocess.run([GRIM, "-t", "ppm", "-"], env=self.env, check=True, capture_output=True).stdout  # noqa: S603


def _socket(runtime: Path, taken: set[str]) -> str | None:
    return next(
        (p.name for p in runtime.glob("wayland-*") if not p.name.endswith(".lock") and p.name not in taken), None
    )


@contextlib.contextmanager
def nested_hyprland(workdir: Path, extra: str = "") -> Iterator[Nest]:
    """Start Hyprland in a headless Sway under ``workdir`` (``extra`` added to its configuration); stop both on exit."""
    if HYPRLAND is None:
        msg = "Hyprland is not installed"
        raise CompositorUnavailableError(msg)
    with headless_sway(workdir, gpu=True, config=SWAY_CONFIG) as sway:
        runtime = sway.runtime_dir
        config = workdir / "hyprland.lua"
        config.write_text(HYPRLAND_CONFIG + extra, encoding="utf-8")
        helpers = workdir / "hyprland-helpers"
        helpers.mkdir()
        for name in HELPERS:
            (helpers / name).write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            (helpers / name).chmod(0o755)
        taken = {sway.env["WAYLAND_DISPLAY"]}
        clamp = runtime / CLAMP_SOCKET
        with (
            wayland_clamp.clamping(clamp, runtime / sway.env["WAYLAND_DISPLAY"]),
            (workdir / "hyprland.log").open("w") as log,
        ):
            path = f"{helpers}{os.pathsep}{sway.env.get('PATH', os.defpath)}"
            env = sway.env | QUIET | {"WAYLAND_DISPLAY": CLAMP_SOCKET, "PATH": path}
            process = subprocess.Popen(  # noqa: S603 - the system's Hyprland with the test's configuration
                [HYPRLAND, "--config", str(config)], env=env, stdout=log, stderr=subprocess.STDOUT
            )
            try:
                deadline = time.monotonic() + START_S
                taken.add(CLAMP_SOCKET)
                display, signature = None, None
                while display is None or signature is None:
                    if process.poll() is not None or time.monotonic() > deadline:
                        msg = f"Hyprland did not start; see {workdir / 'hyprland.log'}"
                        raise CompositorUnavailableError(msg)
                    display = _socket(runtime, taken)
                    sockets = list((runtime / "hypr").glob("*/.socket.sock")) if (runtime / "hypr").is_dir() else []
                    signature = sockets[0].parent.name if sockets else None
                    time.sleep(POLL_S)
                nest = Nest(sway.env | {"WAYLAND_DISPLAY": display, "HYPRLAND_INSTANCE_SIGNATURE": signature}, runtime)
                while not _answers(nest):
                    if process.poll() is not None or time.monotonic() > deadline:
                        msg = f"Hyprland did not answer; see {workdir / 'hyprland.log'}"
                        raise CompositorUnavailableError(msg)
                    time.sleep(POLL_S)
                yield nest
            finally:
                time.sleep(SHARES_ENDED_S)
                process.terminate()
                try:
                    process.wait(timeout=START_S)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
            if process.returncode in CRASHES:
                msg = f"the nested Hyprland crashed (signal {-process.returncode}); see {workdir / 'hyprland.log'}"
                raise RuntimeError(msg)


def _answers(nest: Nest) -> bool:
    try:
        return bool(json.loads(nest.hyprctl("monitors", "-j")))
    except subprocess.CalledProcessError, json.JSONDecodeError:
        return False
