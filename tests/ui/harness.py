"""A headless Sway compositor for UI and integration tests.

Sway implements wlr-layer-shell like Hyprland, and runs without a GPU or input devices
(``WLR_BACKENDS=headless``, pixman renderer), so GTK layer-shell surfaces can be exercised in CI.

Each session also has a private D-Bus session bus: what runs inside never reaches the developer's own session (their
notification daemon, accessibility bus, tray). Tests that bring mocked services pass their own bus address.
"""

import contextlib
import os
import shutil
import subprocess
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import IO, TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterator

STARTUP_TIMEOUT_S = 10.0
SOCKET_ROOT = "/tmp"  # noqa: S108 - private 0700 folder created with mkdtemp
POLL_INTERVAL_S = 0.05
SWAY_CONFIG = "output HEADLESS-1 resolution 1280x800 scale 1\n"
# The machine's GPU, for measurements that need real rendering (frame times, key-to-screen latency): the headless
# output is drawn on the render node, and clients then render on the GPU too. Nothing is shown on any screen.
RENDER_NODE = Path("/dev/dri/renderD128")
# A session bus without service directories: nothing installed on the machine (portals, notification daemons) is
# started by a test; a test that needs a service brings a mock of it.
BUS_CONFIG = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={socket}</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""


class CompositorUnavailableError(RuntimeError):
    """Sway is not installed or did not start."""


@dataclass(frozen=True)
class Session:
    """Environment of a running headless compositor."""

    env: dict[str, str]
    runtime_dir: Path


@dataclass(frozen=True)
class Bus:
    """A private D-Bus session bus."""

    process: subprocess.Popen[bytes]
    address: str


def _session_bus(runtime: Path, env: dict[str, str]) -> Bus:
    daemon = shutil.which("dbus-daemon")
    if daemon is None:
        msg = "dbus-daemon is needed for the session's private bus"
        raise CompositorUnavailableError(msg)
    config = runtime / "bus.conf"
    config.write_text(BUS_CONFIG.format(socket=runtime / "bus"), encoding="utf-8")
    process = subprocess.Popen(  # noqa: S603 - the system's dbus-daemon, with fixed arguments
        [daemon, f"--config-file={config}", "--nofork", "--print-address=1"],
        env=env,
        stdout=subprocess.PIPE,
    )
    assert process.stdout is not None
    address = process.stdout.readline().decode().strip()
    if not address:
        process.kill()
        msg = "the session's private bus did not start"
        raise CompositorUnavailableError(msg)
    return Bus(process, address)


@contextlib.contextmanager
def headless_sway(workdir: Path, *, gpu: bool = False) -> Iterator[Session]:
    """Start Sway headless with a private runtime dir under ``workdir``; stop it on exit.

    With ``gpu``, the output is rendered on the machine's GPU (``RENDER_NODE``) instead of in software.
    """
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
        "WLR_RENDERER": "gles2" if gpu else "pixman",
        "WLR_LIBINPUT_NO_DEVICES": "1",
        "GDK_BACKEND": "wayland",
        # One compiled-shader cache for every session: each test has its own HOME, so Mesa's default cache was
        # always empty and a surface's first frame compiled GTK's shaders in software (6-7 s, past the tests'
        # timeouts under load). The cache holds only Mesa's compiled shaders.
        "MESA_SHADER_CACHE_DIR": str(Path(tempfile.gettempdir()) / "neodesk-test-mesa-shaders"),
    }
    if gpu:
        if not RENDER_NODE.exists():
            msg = f"no GPU render node at {RENDER_NODE}"
            raise CompositorUnavailableError(msg)
        env["WLR_RENDER_DRM_DEVICE"] = str(RENDER_NODE)
    log = (workdir / "sway.log").open("w")
    bus = _session_bus(runtime, env)
    try:
        env["DBUS_SESSION_BUS_ADDRESS"] = bus.address
        with _sway(sway, config_path, env, log) as proc:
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
        log.close()
        _stop(bus.process)
        if bus.process.stdout is not None:
            bus.process.stdout.close()
        shutil.rmtree(runtime, ignore_errors=True)


@contextlib.contextmanager
def _sway(sway: str, config_path: Path, env: dict[str, str], log: IO[str]) -> Iterator[subprocess.Popen[bytes]]:
    proc = subprocess.Popen([sway, "-c", str(config_path)], env=env, stdout=log, stderr=subprocess.STDOUT)  # noqa: S603
    try:
        yield proc
    finally:
        _stop(proc)


def _stop(proc: subprocess.Popen[bytes]) -> None:
    proc.terminate()
    try:
        proc.wait(timeout=STARTUP_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()
