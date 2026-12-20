# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The private test session (tests/sandbox.py): tests cannot reach the owner's session, and nothing outlives them."""

import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

from tests import sandbox

ROOT = Path(__file__).resolve().parents[2]
GONE_S = 5.0
REAL = str(sandbox.REAL_RUNTIME)
# What an ordinary test adds to a child's environment (the red drill session-guard-real-runtime puts the owner's
# runtime folder here and expects the guard to refuse the child).
CHILD_ENV: dict[str, str] = {}


def _gone(pid: int, timeout: float = GONE_S) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        proc = sandbox._stat(pid)
        if proc is None or proc.state == sandbox.ZOMBIE:
            return True
        time.sleep(sandbox.POLL_S)
    return False


def test_the_test_process_runs_in_a_private_session() -> None:
    root = sandbox.session_root()
    assert root is not None
    assert Path(os.environ["HOME"]) != sandbox.REAL_HOME
    assert os.environ["HOME"].startswith(f"{root}/")
    assert os.environ["XDG_RUNTIME_DIR"].startswith(f"{root}/")
    for variable in sandbox.XDG_FOLDERS:  # they follow HOME
        assert variable not in os.environ, variable
    for variable in ("WAYLAND_DISPLAY", "DISPLAY", "HYPRLAND_INSTANCE_SIGNATURE", "AT_SPI_BUS_ADDRESS"):
        assert variable not in os.environ, variable
    assert (os.environ["NO_AT_BRIDGE"], os.environ["GTK_A11Y"]) == ("1", "none")
    assert not any(sandbox._under_real_runtime(value) for value in os.environ.values())
    assert sandbox.MARKER in os.environ


def test_the_session_bus_can_start_nothing_installed() -> None:
    """The bus answers, and lists no activatable service: the accessibility bus launcher cannot be started on it."""
    proc = subprocess.run(
        ["/usr/bin/gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
         "--object-path", "/org/freedesktop/DBus",
         "--method", "org.freedesktop.DBus.ListActivatableNames"],
        capture_output=True, text=True, check=True, timeout=10,
    )  # fmt: skip
    assert proc.stdout.strip() == "(['org.freedesktop.DBus'],)"
    assert REAL not in os.environ["DBUS_SESSION_BUS_ADDRESS"]


def test_a_private_child_starts() -> None:
    proc = subprocess.run(["/usr/bin/env"], env=os.environ | CHILD_ENV, capture_output=True, text=True, check=True)
    seen = dict(line.partition("=")[::2] for line in proc.stdout.splitlines())
    assert seen["HOME"] == os.environ["HOME"]
    assert sandbox.MARKER in seen


@pytest.mark.parametrize(
    ("change", "why"),
    [
        ({"XDG_RUNTIME_DIR": REAL}, f"XDG_RUNTIME_DIR={REAL}"),
        ({"WAYLAND_DISPLAY": f"{REAL}/wayland-1"}, f"WAYLAND_DISPLAY={REAL}/wayland-1"),
        ({"DBUS_SESSION_BUS_ADDRESS": f"unix:path={REAL}/bus"}, f"DBUS_SESSION_BUS_ADDRESS=unix:path={REAL}/bus"),
        ({"HOME": str(sandbox.REAL_HOME)}, f"HOME={sandbox.REAL_HOME}"),
        ({"DISPLAY": ":1"}, "DISPLAY=:1 (the owner's X server)"),
    ],
)
def test_a_child_reaching_the_real_session_is_refused(change: dict[str, str], why: str) -> None:
    with pytest.raises(sandbox.SandboxError, match="with the owner's real session") as refused:
        subprocess.run(["/usr/bin/true"], env=os.environ | change, check=False)
    assert why in str(refused.value)


@pytest.mark.parametrize(
    "argv",
    [["dbus-daemon", "--session", "--nofork", "--print-address"], ["/usr/bin/dbus-run-session", "--", "true"]],
)
def test_a_bus_that_could_start_installed_programs_is_refused(argv: list[str]) -> None:
    with pytest.raises(sandbox.SandboxError, match="standard configuration"):
        subprocess.Popen(argv)  # noqa: S603 - the refusal is the point; nothing starts
    sandbox.check_spawn([*argv[:1], f"--config-file={sandbox.bus_config()}", *argv[1:]], os.environ)


@pytest.mark.skipif(not Path("/usr/bin/wl-copy").exists(), reason="wl-clipboard is not installed")
def test_the_clipboard_is_out_of_reach() -> None:
    """wl-copy finds no compositor: the session has no display, and only private runtime folders."""
    proc = subprocess.run(
        ["/usr/bin/wl-copy", "--", "from a test"], capture_output=True, text=True, check=False, timeout=10
    )
    assert proc.returncode != 0
    assert "wayland" in proc.stderr.lower()


def test_a_daemon_dies_with_the_process_that_started_it() -> None:
    """A test process killed outright (a mutation worker at its CPU limit) takes its daemons with it."""
    worker = (
        "import os, signal, subprocess, sys\n"
        "from tests import sandbox\n"
        "sandbox.enter()\n"
        "daemon = subprocess.Popen(\n"
        "    ['sh', '-c', 'echo ready; exec sleep 60'], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL\n"
        ")\n"
        "assert daemon.stdout is not None and daemon.stdout.readline() == b'ready\\n'\n"
        "print(daemon.pid, flush=True)\n"
        "os.kill(os.getpid(), signal.SIGKILL)\n"
    )
    proc = subprocess.run(  # noqa: S603 - our interpreter and the fixed program above
        [sys.executable, "-c", worker], cwd=ROOT, capture_output=True, text=True, check=False
    )
    assert proc.returncode == -signal.SIGKILL, proc.stderr
    assert _gone(int(proc.stdout)), "the daemon outlived the killed worker"


def test_children_start_as_python_starts_them() -> None:
    """Through setpriv, but as asked: a shell command, a program found on the given PATH, a missing program's error."""
    shell = subprocess.run("echo $((6 * 7))", shell=True, capture_output=True, text=True, check=True)  # noqa: S602, S607 - a fixed shell command
    assert shell.stdout == "42\n"
    child = subprocess.Popen(["/usr/bin/sleep", "60"])
    try:
        sleep = Path("/usr/bin/sleep").resolve()
        deadline = time.monotonic() + GONE_S
        while Path(f"/proc/{child.pid}/exe").resolve() != sleep and time.monotonic() < deadline:
            time.sleep(sandbox.POLL_S)  # setpriv first, then (the same process) the program
        assert Path(f"/proc/{child.pid}/exe").resolve() == sleep, "setpriv became the program"
        status = Path(f"/proc/{child.pid}/status").read_text(encoding="utf-8")
        assert "\nPPid:\t" + str(os.getpid()) + "\n" in status, "the program itself is the child"
    finally:
        child.kill()
        child.wait()
    with pytest.raises(FileNotFoundError):
        subprocess.run(["/nonexistent/program"], check=False)


def test_leftovers_are_found_killed_and_described() -> None:
    before = {proc.key for proc in sandbox.tracked().values()}
    child = subprocess.Popen(["/usr/bin/sleep", "61"])
    # the second sleep is orphaned when its shell exits: found by the run's marker
    subprocess.run(["/usr/bin/sh", "-c", "/usr/bin/sleep 62 & exit 0"], check=True)
    leaked = sandbox.leftovers(before, grace=0.2)
    assert sorted(line.split(" ", 1)[1] for line in leaked) == ["/usr/bin/sleep 61", "/usr/bin/sleep 62"]
    assert _gone(child.pid)
    assert sandbox.leftovers(before, grace=0) == []


def test_a_finished_daemon_is_not_a_leak() -> None:
    """The guard after each test passes this one: its daemon is stopped (red drill session-guard-leak removes that)."""
    daemon, address = sandbox.bus_daemon()
    try:
        assert address.startswith("unix:")
    finally:
        sandbox.stop(daemon)


def test_orphans_of_dead_runs_are_those_of_this_namespace_only() -> None:
    namespace = sandbox._pid_namespace()
    dead = os.environ | {sandbox.MARKER: f"{namespace}:0:0:/nowhere"}
    elsewhere = os.environ | {sandbox.MARKER: "1:0:0:/nowhere"}
    orphan = subprocess.Popen(["/usr/bin/sleep", "63"], env=dead)
    other = subprocess.Popen(["/usr/bin/sleep", "64"], env=elsewhere)
    try:
        sleep = Path("/usr/bin/sleep").resolve()
        deadline = time.monotonic() + GONE_S
        for proc in (orphan, other):
            while Path(f"/proc/{proc.pid}/exe").resolve() != sleep and time.monotonic() < deadline:
                time.sleep(sandbox.POLL_S)  # wait for exec so /proc/<pid>/environ holds the child's env
        found = {proc.pid for proc in sandbox.orphans_of_dead_runs()}
        assert orphan.pid in found
        assert other.pid not in found
    finally:
        for proc in (orphan, other):
            proc.kill()
            proc.wait()


def test_session_changes_name_what_was_created_removed_or_changed() -> None:
    before = {"/a": (1, 10), "/b": (2, 20), "/c": (3, 30)}
    after = {"/a": (1, 10), "/b": (9, 20), "/d": (4, 40)}
    assert sandbox.session_changes(before, after) == ["  created: /d", "  removed: /c", "  changed: /b"]
    assert sandbox.session_changes(before, before) == []


def test_the_real_session_is_read_only_where_the_owner_keeps_it() -> None:
    allowed = (str(sandbox.REAL_RUNTIME), *(str(folder) for folder in sandbox.REAL_FOLDERS))
    assert all(path.startswith(allowed) for path in sandbox.real_session_state())
    assert not any(Path(path).name.startswith("file-index.db") for path in sandbox.real_session_state())
