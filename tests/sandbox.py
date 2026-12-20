# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The private session every test, harness, drill and measurement runs in, and the guard that proves it.

Tests damaged the owner's desktop (2026-11-20 to 22): a GTK process on a test's bus started a second accessibility
bus launcher with the real ``XDG_RUNTIME_DIR``, which replaced the owner's ``at-spi/bus_1`` socket with a dead one;
hundreds of bus daemons, mocked services and indexers outlived the runs that started them (a mutation worker killed
at its CPU limit never reaches its fixtures' teardown); test processes carried the real ``HOME``,
``XDG_RUNTIME_DIR`` and ``WAYLAND_DISPLAY``. Nothing here depends on a test remembering to ask for it:

* :func:`enter` (called by ``tests/conftest.py`` before any test module is imported, by ``tests/ui/harness.py`` and
  by every standalone tool) replaces this process's environment with a private one: ``HOME``, every ``XDG_*``
  folder and ``XDG_RUNTIME_DIR`` in a fresh folder, a private session bus without service directories (nothing
  installed on the machine can be started by a test), no system bus, no display (``WAYLAND_DISPLAY``, ``DISPLAY``
  and the compositors' sockets removed: nothing reaches the owner's screen or clipboard) and no accessibility bridge
  (``NO_AT_BRIDGE=1``, ``GTK_A11Y=none``; a test about accessibility starts its own private accessibility bus and
  turns it back on for its own processes, as ``tests/ui/shell_driver.py`` does). Every process started from here
  inherits it, with :data:`MARKER` naming the run.
* Every process this one starts through ``subprocess`` is refused if its environment reaches the real session or it
  is a bus daemon that could start installed programs (:func:`check_spawn`), and, started from the main thread, dies
  with this process however that ends (``PR_SET_PDEATHSIG``, set by ``setpriv`` as the child starts, so Python still
  starts it with vfork): a timeout, Ctrl-C, ``SIGKILL``, a CPU limit.
* :func:`leftovers` finds what a test left running, its descendants and every process carrying this run's
  :data:`MARKER` (an orphan has left the tree), and kills it; :func:`real_session_state` read before and after proves
  the owner's accessibility bus, NeoDesk's sockets and NeoDesk's folders were not touched.
* ``python3 tests/sandbox.py COMMAND...`` (which ``packaging/test-scope.sh`` runs in its own PID namespace, so the
  kernel kills whatever is left when it ends) runs a whole test command in one session, adopts and collects its
  orphans (``PR_SET_CHILD_SUBREAPER``; the test process cannot: GLib collects its own children itself) and fails
  when anything outlived it or the owner's session changed.
"""

import contextlib
import ctypes
import os
import pwd
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, override

if TYPE_CHECKING:
    from collections.abc import Iterable, Iterator, Mapping, Sequence

MARKER = "NEODESK_TEST_RUN"  # "<pid namespace>:<owner pid>:<owner start>:<session folder>", inherited by its processes
MARKER_FIELDS = 4
SOCKET_ROOT = "/tmp"  # noqa: S108 - a private 0700 folder made with mkdtemp; socket paths must stay under 108 bytes
REAL_UID = os.getuid()
REAL_RUNTIME = Path(f"/run/user/{REAL_UID}")
REAL_HOME = Path(pwd.getpwuid(REAL_UID).pw_dir)
# What the owner's session keeps that a test must never change: the accessibility bus sockets, NeoDesk's sockets and
# NeoDesk's folders. The file index is left out: the owner's own indexer rewrites it whenever their files change.
REAL_SOCKETS = ((REAL_RUNTIME / "at-spi", "bus*"), (REAL_RUNTIME, "neodesk-*"), (REAL_RUNTIME, "bus"))
REAL_FOLDERS = tuple(REAL_HOME / sub / "neodesk" for sub in (".config", ".cache", ".local/share", ".local/state"))
LIVE_WRITTEN = ("file-index.db",)
# Variables that lead to the owner's live session: its display, X server, compositors, keyring and agent sockets.
LIVE_VARIABLES = (
    "WAYLAND_DISPLAY",
    "WAYLAND_SOCKET",
    "DISPLAY",
    "XAUTHORITY",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "HYPRLAND_CMD",
    "SWAYSOCK",
    "I3SOCK",
    "NIRI_SOCKET",
    "AT_SPI_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
    "GNOME_KEYRING_CONTROL",
    "GPG_AGENT_INFO",
    "XDG_ACTIVATION_TOKEN",
    "DESKTOP_STARTUP_ID",
    "PIPEWIRE_REMOTE",
    "PULSE_SERVER",
    "NOTIFY_SOCKET",
    "XDG_SESSION_ID",
    "XDG_SESSION_PATH",
    "XDG_SEAT_PATH",
    "XDG_SEAT",
    "XDG_VTNR",
)
# Unset, so they follow HOME (a test that gives a process its own HOME gives it its own folders, as before).
XDG_FOLDERS = ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME")
# Tool caches under the real home that are not part of the desktop session: the Rust toolchain's crate registry and
# uv's caches. They stay where they are, so a test run neither downloads nor rebuilds them.
TOOL_HOMES = {
    "CARGO_HOME": ".cargo",
    "RUSTUP_HOME": ".rustup",
    "UV_CACHE_DIR": ".cache/uv",
    "UV_TOOL_DIR": ".local/share/uv/tools",
    "UV_PYTHON_INSTALL_DIR": ".local/share/uv/python",
}
# A bus without service directories: nothing installed on the machine (the accessibility bus launcher, portals,
# notification daemons) can be started on it.
BUS_CONFIG = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir={folder}</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""
BUS_PROGRAMS = frozenset({"dbus-daemon", "dbus-run-session"})
SETPRIV = "/usr/bin/setpriv"  # util-linux
DIE_WITH_PARENT = (SETPRIV, "--pdeathsig", "KILL", "--")
PR_SET_CHILD_SUBREAPER = 36
LEAK_GRACE_S = 5.0  # what a stopped process may take to go (mocked services leave when their bus is stopped)
POLL_S = 0.02
STAT_STATE, STAT_START = 0, 19  # fields after the command name in /proc/PID/stat
ZOMBIE = "Z"
DAEMON_TIMEOUT_S = 10.0
INTERRUPTED = 130
FORWARDED = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)

_libc = ctypes.CDLL(None, use_errno=True)
_own: set[int] = set()  # the session's own processes (its bus): not leaks
_buses: list[subprocess.Popen[str]] = []
_state: dict[str, str] = {}


class SandboxError(RuntimeError):
    """A test tried to reach the owner's real session."""


@dataclass(frozen=True)
class Proc:
    """A process, identified by its pid and start time (pids are reused)."""

    pid: int
    start: int
    state: str

    @property
    def key(self) -> tuple[int, int]:
        """Pid and start time: one process, even when its pid is reused."""
        return self.pid, self.start

    def describe(self) -> str:
        """The pid and command line, for a report."""
        try:
            words = Path(f"/proc/{self.pid}/cmdline").read_bytes().split(b"\0")
        except OSError:
            words = []
        return f"{self.pid} {' '.join(word.decode(errors='replace') for word in words if word)}"


def _stat(pid: int) -> Proc | None:
    try:
        raw = Path(f"/proc/{pid}/stat").read_bytes()
    except OSError:
        return None
    fields = raw[raw.rindex(b")") + 2 :].split()
    return Proc(pid, int(fields[STAT_START]), fields[STAT_STATE].decode())


def processes() -> dict[int, Proc]:
    """Every process this one can see."""
    found = {}
    for entry in os.scandir("/proc"):
        if entry.name.isdigit() and (proc := _stat(int(entry.name))) is not None:
            found[proc.pid] = proc
    return found


def descendants(root: int | None = None) -> dict[int, Proc]:
    """The living (not zombie) descendants of ``root`` (this process)."""
    root = os.getpid() if root is None else root
    found: dict[int, Proc] = {}
    queue = [root]
    while queue:
        for pid in _children(queue.pop()):
            if pid not in found and (child := _stat(pid)) is not None:
                found[pid] = child
                queue.append(pid)
    return {pid: proc for pid, proc in found.items() if proc.state != ZOMBIE}


def _children(pid: int) -> list[int]:
    """The children of ``pid``, from each of its threads' ``children`` list (forks are a thread's children)."""
    found = []
    with contextlib.suppress(OSError):
        for task in os.scandir(f"/proc/{pid}/task"):
            with contextlib.suppress(OSError):
                found += [int(child) for child in Path(f"{task.path}/children").read_text().split()]
    return found


def _environ_of(pid: int) -> dict[str, str]:
    try:
        raw = Path(f"/proc/{pid}/environ").read_bytes()
    except OSError:
        return {}
    pairs = (item.decode(errors="replace").partition("=") for item in raw.split(b"\0") if b"=" in item)
    return {key: value for key, _, value in pairs}


def _alive(pid: int, start: int) -> bool:
    proc = _stat(pid)
    return proc is not None and proc.start == start and proc.state != ZOMBIE


def _pid_namespace() -> str:
    return "".join(c for c in str(Path("/proc/self/ns/pid").readlink()) if c.isdigit())


def _owner() -> str:
    """This process as a run's owner: its PID namespace, pid and start time (pids mean nothing across namespaces)."""
    me = _stat(os.getpid())
    if me is None:
        msg = "/proc is not mounted"
        raise SandboxError(msg)
    return f"{_pid_namespace()}:{me.pid}:{me.start}"


def _marker_fields(marker: str) -> tuple[str, str, str, str]:
    """A marker's PID namespace, owner pid, owner start time and session folder (empty when malformed)."""
    fields = marker.split(":", 3)
    return (fields[0], fields[1], fields[2], fields[3]) if len(fields) == MARKER_FIELDS else ("", "", "", "")


def orphans_of_dead_runs() -> list[Proc]:
    """Processes of earlier runs in this PID namespace whose owner is gone (killed outside a namespace of its own).

    A run in another namespace is left alone: its processes die with that namespace.
    """
    found = []
    namespace = _pid_namespace()
    for proc in processes().values():
        ns, owner, start, _ = _marker_fields(_environ_of(proc.pid).get(MARKER, ""))
        ours = ns == namespace and owner.isdigit() and start.isdigit() and proc.state != ZOMBIE
        if ours and not _alive(int(owner), int(start)):
            found.append(proc)
    return found


def kill(procs: Iterable[Proc]) -> None:
    """Kill each process (if it is still the same process) and collect those that are this process's children."""
    procs = list(procs)
    for proc in procs:
        if _alive(proc.pid, proc.start):
            with contextlib.suppress(ProcessLookupError):
                os.kill(proc.pid, signal.SIGKILL)
    for proc in procs:
        with contextlib.suppress(ChildProcessError):
            os.waitpid(proc.pid, 0)


def tracked() -> dict[int, Proc]:
    """This process's living descendants, and every other living process carrying this run's marker.

    An orphan has left the tree (its parent ended), but not the run.
    """
    found = descendants()
    marker, me = os.environ.get(MARKER), os.getpid()
    if marker:
        for proc in processes().values():
            candidate = proc.pid not in found and proc.pid != me and proc.state != ZOMBIE
            if candidate and _environ_of(proc.pid).get(MARKER) == marker:
                found[proc.pid] = proc
    return found


def leftovers(before: Iterable[tuple[int, int]], grace: float = LEAK_GRACE_S) -> list[str]:
    """Processes started since ``before`` still running after ``grace`` seconds: described, then killed.

    Both are as :func:`tracked` finds them.
    """
    known = set(before)
    deadline = time.monotonic() + grace
    while True:
        new = [proc for proc in tracked().values() if proc.key not in known and proc.pid not in _own]
        if not new or time.monotonic() >= deadline:
            break
        time.sleep(POLL_S)
    described = [proc.describe() for proc in new]
    kill(new)
    return described


def describe_leaks(described: Iterable[str]) -> str:
    """A report of leaked processes, one per line."""
    return "\n".join(f"  {line}" for line in described)


def _entries(folder: Path, pattern: str) -> Iterator[Path]:
    with contextlib.suppress(OSError):
        yield from folder.glob(pattern)


def real_session_state() -> dict[str, tuple[int, int]]:
    """Inode and modification time of everything in the owner's session a test must not touch."""
    paths = [path for folder, pattern in REAL_SOCKETS for path in _entries(folder, pattern)]
    for folder in REAL_FOLDERS:
        paths += [folder, *_entries(folder, "**/*")]
    state: dict[str, tuple[int, int]] = {}
    for path in paths:
        if not path.name.startswith(LIVE_WRITTEN):
            with contextlib.suppress(OSError):
                info = path.lstat()
                state[str(path)] = (info.st_ino, info.st_mtime_ns)
    return state


def session_changes(before: Mapping[str, tuple[int, int]], after: Mapping[str, tuple[int, int]]) -> list[str]:
    """What changed in the owner's session between two :func:`real_session_state` readings."""
    changes = [f"  created: {path}" for path in sorted(after.keys() - before.keys())]
    changes += [f"  removed: {path}" for path in sorted(before.keys() - after.keys())]
    changes += [f"  changed: {path}" for path in sorted(before.keys() & after.keys()) if before[path] != after[path]]
    return changes


def _under_real_runtime(value: str) -> bool:
    runtime = str(REAL_RUNTIME)
    for separator in "=,;:":
        value = value.replace(separator, " ")
    return any(word == runtime or word.startswith(runtime + "/") for word in value.split())


def environment_problems(env: Mapping[str, str]) -> list[str]:
    """Why ``env`` would reach the owner's real session (empty when it is private)."""
    problems = [f"{key}={value}" for key, value in env.items() if _under_real_runtime(value)]
    # A minimal environment without HOME (ctypes runs ldconfig with only the locale) reaches no bus or display: those
    # need the variables refused here. What such a process writes under the real home is caught by the session check.
    if (home := env.get("HOME")) is not None and Path(home) == REAL_HOME:
        problems.append(f"HOME={home}")
    if env.get("DISPLAY"):
        problems.append(f"DISPLAY={env['DISPLAY']} (the owner's X server)")
    return problems


def _argv(args: object) -> list[str]:
    if isinstance(args, (str, bytes, os.PathLike)):
        return [os.fsdecode(args)]
    if isinstance(args, (list, tuple)):
        return [os.fsdecode(word) if isinstance(word, (str, bytes, os.PathLike)) else str(word) for word in args]
    return [str(args)]


def check_spawn(args: object, env: Mapping[str, str]) -> None:
    """Refuse to start a process that would reach the owner's session (raises :class:`SandboxError`)."""
    argv = _argv(args)
    program = Path(argv[0]).name if argv else ""
    if program in BUS_PROGRAMS and not any(word.startswith("--config-file") for word in argv):
        msg = (
            f"a test started {program} with the machine's standard configuration, whose service directories let"
            " anything on the bus start installed programs (an accessibility bus launcher started that way replaced"
            " the owner's socket): pass --config-file with tests.sandbox.bus_config()"
        )
        raise SandboxError(msg)
    if problems := environment_problems(env):
        msg = f"a test tried to start {' '.join(argv[:3])} with the owner's real session: {'; '.join(problems)}"
        raise SandboxError(msg)


def _dying_with_parent(args: object, options: dict[str, Any]) -> object:
    """``args`` started through setpriv, which sets the parent-death signal and becomes the program.

    Left as they are when setpriv cannot stand in: an argv[0] that is not the program (``executable``), or a program
    that is not there (Popen must still raise for it, as the code under test expects).
    """
    if options.get("executable") is not None:
        return args
    argv = _argv(args)
    if options.get("shell"):
        options["shell"] = False
        argv = ["/bin/sh", "-c", *argv]
    env = options.get("env")
    path = (os.environ if env is None else env).get("PATH", os.defpath)
    if not argv or shutil.which(argv[0], path=path) is None or not Path(SETPRIV).exists():
        return args
    return [*DIE_WITH_PARENT, *argv]


class GuardedPopen(subprocess.Popen):  # type: ignore[type-arg]
    """``subprocess.Popen`` in a test session: checked by :func:`check_spawn`, and dying with its starter.

    The parent-death signal is set by setpriv as the child starts (not by a ``preexec_fn``, which makes Python fork
    the whole test process instead of vfork: in a long run that slowed every process start). It follows the thread
    that started the process; only the main thread's children get it, so a process a worker thread starts is not
    killed when that thread ends (the leak check still covers it).
    """

    @override
    def __init__(self, args: Any, *rest: Any, **options: Any) -> None:
        env = options.get("env")
        check_spawn(args, os.environ if env is None else env)
        if threading.current_thread() is threading.main_thread() and not rest:
            args = _dying_with_parent(args, options)
        super().__init__(args, *rest, **options)


def bus_config() -> Path:
    """A bus configuration without service directories, listening in the session's runtime folder."""
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    path = runtime / "neodesk-test-bus.conf"
    if not path.exists():
        path.write_text(BUS_CONFIG.format(folder=runtime), encoding="utf-8")
    return path


def bus_daemon(env: Mapping[str, str] | None = None) -> tuple[subprocess.Popen[str], str]:
    """Start a private bus daemon (:func:`bus_config`); returns it and its address. The caller stops it."""
    daemon = shutil.which("dbus-daemon") or "/usr/bin/dbus-daemon"
    process = subprocess.Popen(  # noqa: S603 - the system's dbus-daemon, with fixed arguments
        [daemon, f"--config-file={bus_config()}", "--nofork", "--print-address=1"],
        env=dict(os.environ if env is None else env),
        stdout=subprocess.PIPE,
        text=True,
    )
    assert process.stdout is not None
    address = process.stdout.readline().strip()
    if not address:
        stop(process)
        msg = "a private bus daemon did not start"
        raise SandboxError(msg)
    return process, address


def stop(process: subprocess.Popen[str]) -> None:
    """Stop a process this session started, and collect it."""
    process.terminate()
    try:
        process.wait(timeout=DAEMON_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
    if process.stdout is not None:
        process.stdout.close()


def session_root() -> Path | None:
    """The folder of the test session this process runs in (its own or one it inherited), if any."""
    if "root" in _state:
        return Path(_state["root"])
    root = Path(_marker_fields(os.environ.get(MARKER, ""))[3])
    return root if root.is_absolute() and root.is_dir() else None


def enter() -> Path:
    """Put this process (and so everything it starts) in a private test session; returns its folder.

    Idempotent; a process started inside a session (a test's script, a nested pytest) stays in that session.
    """
    subprocess.Popen = GuardedPopen  # type: ignore[misc]
    if (inherited := session_root()) is not None:
        _state["root"] = str(inherited)
        return inherited
    root = Path(tempfile.mkdtemp(prefix="nd-test-", dir=SOCKET_ROOT))
    home, runtime = root / "home", root / "run"
    runtime.mkdir(mode=0o700)
    for variable, sub in TOOL_HOMES.items():
        if variable not in os.environ and (REAL_HOME / sub).is_dir():
            os.environ[variable] = str(REAL_HOME / sub)
    home.mkdir()
    real = [key for key, value in os.environ.items() if _under_real_runtime(value)]
    for variable in [*LIVE_VARIABLES, *XDG_FOLDERS, *real]:
        os.environ.pop(variable, None)
    os.environ |= {
        "HOME": str(home),
        "XDG_RUNTIME_DIR": str(runtime),
        "NO_AT_BRIDGE": "1",
        "GTK_A11Y": "none",
        "GSETTINGS_BACKEND": "memory",
        "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={root / 'no-system-bus'}",
        "DBUS_SESSION_BUS_ADDRESS": f"unix:path={root / 'no-session-bus-yet'}",
        MARKER: f"{_owner()}:{root}",
    }
    bus, address = bus_daemon()
    _own.add(bus.pid)
    _buses.append(bus)
    os.environ["DBUS_SESSION_BUS_ADDRESS"] = address
    _state.update(root=str(root), bus=address, system=os.environ["DBUS_SYSTEM_BUS_ADDRESS"])
    return root


def reset_dbusmock() -> None:
    """Stop any bus dbusmock's ``DBusTestCase`` left running and restore the bus addresses it changed.

    ``DBusTestCase`` keeps its buses in class attributes, stops them only in ``tearDownClass`` and never restores
    the addresses it puts in the environment: a fixture that failed before its ``finally`` left them running, and
    every later test pointed at them.
    """
    testcase = sys.modules.get("dbusmock.testcase")
    if testcase is not None:
        testcase.DBusTestCase.tearDownClass()
    if "bus" in _state:
        os.environ["DBUS_SESSION_BUS_ADDRESS"] = _state["bus"]
        os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = _state["system"]


def leave() -> None:
    """Stop the session's own bus; the session folder is removed by the process that made it."""
    for bus in _buses:
        stop(bus)
        _own.discard(bus.pid)
    _buses.clear()
    root = _state.pop("root", None)
    if root and os.environ.get(MARKER, "").startswith(_owner() + ":"):
        shutil.rmtree(root, ignore_errors=True)


def _run_collecting(argv: Sequence[str]) -> int:
    """Run the command; collect every child that ends meanwhile (the orphans this process adopts); its status."""
    command = subprocess.Popen(list(argv))  # noqa: S603 - the developer's test command

    def forward(signum: int, _frame: object) -> None:
        # In its PID namespace this process is the init, which the kernel spares every signal it does not handle:
        # a `timeout` or a `kill` of the run must reach the command, which then tears down as it would.
        with contextlib.suppress(ProcessLookupError):
            os.kill(command.pid, signum)

    for signum in FORWARDED:
        signal.signal(signum, forward)
    while True:
        try:
            pid, status = os.waitpid(-1, 0)
        except ChildProcessError:
            return INTERRUPTED
        if pid == command.pid:
            command.returncode = os.waitstatus_to_exitcode(status)
            return command.returncode


def main(argv: Sequence[str]) -> int:
    """Run ``argv`` in one test session; fail when something outlived it or the owner's session changed."""
    if not argv:
        print("usage: python3 tests/sandbox.py COMMAND [ARGUMENT...]", file=sys.stderr)  # noqa: T201
        return 2
    stale = orphans_of_dead_runs()
    if stale:
        report = describe_leaks(proc.describe() for proc in stale)
        print(f"killing processes earlier killed test runs left behind:\n{report}", file=sys.stderr)  # noqa: T201
        kill(stale)
    before = real_session_state()
    enter()
    _libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)  # the run's orphans come here, and are collected below
    started = {proc.key for proc in tracked().values()}
    status = _run_collecting(argv)
    leaked = leftovers(started)
    leave()
    changes = session_changes(before, real_session_state())
    if leaked:
        print(f"test processes outlived the run (killed):\n{describe_leaks(leaked)}", file=sys.stderr)  # noqa: T201
    if changes:
        print("the tests changed the owner's real session:\n" + "\n".join(changes), file=sys.stderr)  # noqa: T201
    return status or (1 if leaked or changes else 0)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
