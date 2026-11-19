"""A headless Sway compositor for UI and integration tests.

Sway implements wlr-layer-shell like Hyprland, and runs without a GPU or input devices
(``WLR_BACKENDS=headless``, pixman renderer), so GTK layer-shell surfaces can be exercised in CI.
"""

import contextlib
import os
import shutil
import subprocess
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterator

STARTUP_TIMEOUT_S = 10.0
SOCKET_ROOT = "/tmp"  # noqa: S108 - private 0700 folder created with mkdtemp
POLL_INTERVAL_S = 0.05
SWAY_CONFIG = "output HEADLESS-1 resolution 1280x800 scale 1\n"


class CompositorUnavailableError(RuntimeError):
    """Sway is not installed or did not start."""


@dataclass(frozen=True)
class Session:
    """Environment of a running headless compositor."""

    env: dict[str, str]
    runtime_dir: Path


@contextlib.contextmanager
def headless_sway(workdir: Path) -> Iterator[Session]:
    """Start Sway headless with a private runtime dir under ``workdir``; stop it on exit."""
    sway = shutil.which("sway")
    if sway is None:
        msg = "sway is not installed"
        raise CompositorUnavailableError(msg)
    # Socket paths are limited to 108 bytes, so the runtime folder is a short one in /tmp, not under ``workdir``.
    runtime = Path(tempfile.mkdtemp(prefix="nd-run-", dir=SOCKET_ROOT))
    config_path = workdir / "sway.conf"
    config_path.write_text(SWAY_CONFIG, encoding="utf-8")
    env = {
        key: value
        for key, value in os.environ.items()
        if key not in {"WAYLAND_DISPLAY", "DISPLAY", "HYPRLAND_INSTANCE_SIGNATURE", "SWAYSOCK"}
    }
    env |= {
        "XDG_RUNTIME_DIR": str(runtime),
        "WLR_BACKENDS": "headless",
        "WLR_RENDERER": "pixman",
        "WLR_LIBINPUT_NO_DEVICES": "1",
        "GDK_BACKEND": "wayland",
    }
    log = (workdir / "sway.log").open("w")
    proc = subprocess.Popen([sway, "-c", str(config_path)], env=env, stdout=log, stderr=subprocess.STDOUT)  # noqa: S603
    try:
        deadline = time.monotonic() + STARTUP_TIMEOUT_S
        display = None
        while display is None:
            if proc.poll() is not None or time.monotonic() > deadline:
                msg = f"sway did not start; see {workdir / 'sway.log'}"
                raise CompositorUnavailableError(msg)
            display = next((p.name for p in runtime.glob("wayland-*") if not p.name.endswith(".lock")), None)
            time.sleep(POLL_INTERVAL_S)
        yield Session(env | {"WAYLAND_DISPLAY": display}, runtime)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=STARTUP_TIMEOUT_S)
        except subprocess.TimeoutExpired:
            proc.kill()
        log.close()
        shutil.rmtree(runtime, ignore_errors=True)
