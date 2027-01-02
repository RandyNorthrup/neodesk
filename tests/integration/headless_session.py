# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A private session of the real NeoDesk compositor without a screen, for tests that run NeoDesk's programs in it."""

import functools
import json
import os
import re
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Any, Self

from tests import cargo_target

ROOT = Path(__file__).resolve().parents[2]

# What the compositor starts shortcuts with. There is no service manager here, so this only starts the program.
SYSTEMD_RUN = '#!/bin/sh\nwhile [ "$1" != "--" ]; do shift; done; shift\nexec "$@"\n'

BUILD_ENV = dict(os.environ)  # read at import, before tests point HOME at a temporary folder (rustup reads it)
BUILD_TIMEOUT_S = 1800
LOG_TIMEOUT_S = 20.0
PROGRAMS = ("neodesk", "neodesk-comp", "neodesk-shell", "neodesk-bar", "neodesk-indexer", "neodesk-terminal")


@functools.cache
def _built() -> Path:
    """The folder with the programs as the sources are now. A build from before would pass for a change it never saw."""
    packages = [argument for program in PROGRAMS for argument in ("-p", program)]
    subprocess.run(  # noqa: S603 - cargo building this repository
        [cargo_target.CARGO, "build", "--quiet", "--locked", "--bins", *packages],
        cwd=ROOT,
        env=BUILD_ENV,
        check=True,
        timeout=BUILD_TIMEOUT_S,
    )
    return cargo_target.debug()


def binary(name: str) -> str:
    """The path of one of ``PROGRAMS``, built from the sources as they are now."""
    assert name in PROGRAMS, name
    return str(_built() / name)


def wait_path(path: Path, timeout_s: float = 8.0) -> bool:
    """Wait until ``path`` exists."""
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if path.exists():
            return True
        time.sleep(0.05)
    return False


def wait_command(args: list[str], env: dict[str, str], timeout_s: float = 10.0) -> tuple[bool, str]:
    """Run a command until it succeeds: whether it did, and what it said last."""
    deadline = time.monotonic() + timeout_s
    last = ""
    while time.monotonic() < deadline:
        proc = subprocess.run(  # noqa: S603 - fixed local NeoDesk binary paths only
            args, env=env, capture_output=True, text=True, check=False, timeout=5
        )
        if proc.returncode == 0:
            return True, proc.stdout.strip()
        last = (proc.stdout + proc.stderr).strip()
        time.sleep(0.1)
    return False, last


def comp_ipc(sock_path: Path, payload: dict[str, Any]) -> dict[str, Any]:
    """Send the compositor one request and return its reply."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(3.0)
        conn.connect(str(sock_path))
        conn.sendall((json.dumps(payload) + "\n").encode("utf-8"))
        data = b""
        while b"\n" not in data:
            chunk = conn.recv(65536)
            if not chunk:
                break
            data += chunk
    parsed: dict[str, Any] = json.loads(data.decode("utf-8").splitlines()[0])
    return parsed


class HeadlessSession:
    """Private headless ``neodesk-comp`` + private ``dbus-daemon`` session (never touches live desktop)."""

    def __init__(self, initial_config: str | None = None) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="nd-chaos-", dir="/tmp")
        self.root = Path(self._tmp.name)
        self.home = self.root / "home"
        self.rt = self.root / "rt"
        self.cfg = self.root / "cfg"
        self.state = self.root / "state"
        self.data = self.root / "data"
        self.cache = self.root / "cache"
        for directory in (self.home, self.rt, self.cfg / "neodesk", self.state, self.data, self.cache):
            directory.mkdir(parents=True, exist_ok=True)
        if initial_config is not None:
            (self.cfg / "neodesk" / "config.toml").write_text(initial_config, encoding="utf-8")
        (self.home / "sample.txt").write_text("chaos drill sample\n", encoding="utf-8")
        self.rt.chmod(0o700)
        self.procs: list[subprocess.Popen[bytes]] = []
        self.dbus_proc: subprocess.Popen[bytes] | None = None
        self.comp_proc: subprocess.Popen[bytes] | None = None
        self.wayland = "wayland-chaos"
        self.comp_sock = self.rt / "neodesk-comp.sock"
        self.events_sock = self.rt / "neodesk-comp-events.sock"
        self.env = os.environ.copy()
        self.env.update(
            {
                "HOME": str(self.home),
                "XDG_RUNTIME_DIR": str(self.rt),
                "XDG_CONFIG_HOME": str(self.cfg),
                "XDG_STATE_HOME": str(self.state),
                "XDG_DATA_HOME": str(self.data),
                "XDG_CACHE_HOME": str(self.cache),
                "PATH": f"{self._tools()}:{os.environ['PATH']}",
                "WAYLAND_DISPLAY": self.wayland,
                "NEODESK_COMP_SOCKET": str(self.comp_sock),
                "NEODESK_COMP_EVENTS_SOCKET": str(self.events_sock),
            }
        )
        self.env.pop("HYPRLAND_INSTANCE_SIGNATURE", None)
        if not Path("/dev/dri/renderD128").exists():
            self.env.setdefault("GSK_RENDERER", "cairo")
            self.env.setdefault("LIBGL_ALWAYS_SOFTWARE", "1")

    def _tools(self) -> Path:
        """The folder with the programs that shortcuts start by their names."""
        tools = self.root / "tools"
        tools.mkdir()
        (tools / "systemd-run").write_text(SYSTEMD_RUN, encoding="utf-8")
        (tools / "systemd-run").chmod(0o755)
        (tools / "neodesk").symlink_to(binary("neodesk"))
        return tools

    def start_dbus(self) -> None:
        """Start the private session bus."""
        dbus_bin = shutil.which("dbus-daemon") or "/usr/bin/dbus-daemon"
        addr = f"unix:path={self.rt / 'bus'}"
        conf = self.rt / "bus.conf"
        conf.write_text(
            '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"\n'
            ' "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">\n'
            "<busconfig>\n"
            "  <type>session</type>\n"
            f"  <listen>{addr}</listen>\n"
            '  <policy context="default">\n'
            '    <allow send_destination="*" eavesdrop="true"/>\n'
            '    <allow eavesdrop="true"/>\n'
            '    <allow own="*"/>\n'
            "  </policy>\n"
            "</busconfig>\n",
            encoding="utf-8",
        )
        dbus_env = {k: v for k, v in self.env.items() if k not in {"WAYLAND_DISPLAY", "DISPLAY"}}
        self.dbus_proc = subprocess.Popen(  # noqa: S603 - fixed dbus-daemon binary
            [dbus_bin, f"--config-file={conf}", "--nofork"],
            env=dbus_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        assert wait_path(self.rt / "bus", 5.0), "isolated dbus-daemon failed to start"
        self.env["DBUS_SESSION_BUS_ADDRESS"] = addr

    def start_comp(self) -> None:
        """Start the compositor and wait until it answers."""
        with self._log_path("comp").open("wb") as log:
            self.comp_proc = subprocess.Popen(  # noqa: S603 - fixed local neodesk-comp binary
                [
                    binary("neodesk-comp"),
                    "--headless",
                    "--socket",
                    self.wayland,
                    "--ipc-socket",
                    str(self.comp_sock),
                    "--events-socket",
                    str(self.events_sock),
                ],
                env=self.env,
                stdout=log,
                stderr=subprocess.STDOUT,
            )
        assert wait_path(self.rt / self.wayland, 8.0), "headless neodesk-comp failed to open Wayland socket"
        assert wait_path(self.comp_sock, 8.0), "headless neodesk-comp failed to open IPC socket"

    def _log_path(self, tag: str) -> Path:
        return self.root / f"{tag}.log"

    def read_log(self, tag: str) -> str:
        """What the program started with ``tag`` has said so far."""
        p = self._log_path(tag)
        return p.read_text(encoding="utf-8", errors="replace").strip() if p.is_file() else ""

    def wait_for_log(self, tag: str, what: re.Pattern[str], times: int, otherwise: str) -> None:
        """Wait until the log of ``tag`` has told of ``what`` that many times (``WAYLAND_DEBUG`` tells a lot)."""
        deadline = time.monotonic() + LOG_TIMEOUT_S
        while (came := len(what.findall(self.read_log(tag)))) < times:
            assert time.monotonic() < deadline, f"{otherwise} ({came} of {times} times)"
            time.sleep(0.05)

    def press(self, *keycodes: int) -> None:
        """Press the keys one after the other, and let them go in the opposite order."""
        for keycode, pressed in [*((k, True) for k in keycodes), *((k, False) for k in reversed(keycodes))]:
            reply = comp_ipc(self.comp_sock, {"cmd": "inject_key", "keycode": keycode, "pressed": pressed})
            assert reply["status"] == "ok", reply

    def spawn(self, args: list[str], tag: str | None = None) -> subprocess.Popen[bytes]:
        """Start a program in the session (with ``tag``, what it says is kept for ``read_log``)."""
        if tag is not None:
            log_file = self._log_path(tag).open("wb")
            try:
                proc = subprocess.Popen(  # noqa: S603 - fixed local NeoDesk daemon binary
                    args, env=self.env, stdout=log_file, stderr=subprocess.STDOUT
                )
            finally:
                log_file.close()
        else:
            proc = subprocess.Popen(  # noqa: S603 - fixed local NeoDesk daemon binary
                args, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
            )
        self.procs.append(proc)
        return proc

    def close(self) -> None:
        """Stop everything and delete the session's files."""
        for proc in [*self.procs, self.comp_proc, self.dbus_proc]:
            if proc is not None and proc.poll() is None:
                proc.terminate()
        for proc in [*self.procs, self.comp_proc, self.dbus_proc]:
            if proc is not None:
                try:
                    proc.wait(timeout=3.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=2.0)
        self._tmp.cleanup()

    def __enter__(self) -> Self:
        """Start the session."""
        try:
            self.start_dbus()
            self.start_comp()
        except Exception:
            self.close()
            raise
        return self

    def __exit__(self, *_exc: object) -> None:
        """End the session and everything that runs in it."""
        self.close()
