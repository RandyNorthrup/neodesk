# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Start a program as a login session on this PC's own screen, and measure everything that it starts.

`bench_compare.py` uses this for every compositor and desktop in the same way: a virtual terminal of its own, a session
of systemd-logind, an empty home folder, and the default settings. It needs root, because only root may switch the
virtual terminal and read the memory of another session.
"""

from __future__ import annotations

import ctypes
import os
import pwd
import re
import shutil
import signal
import statistics
import subprocess
import tempfile
import time
from contextlib import suppress
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Self

if TYPE_CHECKING:
    from types import TracebackType

HERE = Path(__file__).resolve().parent
PROTOCOLS = {
    "xdg-shell": "stable/xdg-shell/xdg-shell.xml",
    "presentation-time": "stable/presentation-time/presentation-time.xml",
    "fractional-scale-v1": "staging/fractional-scale/fractional-scale-v1.xml",
}
CGROUPS = Path("/sys/fs/cgroup")
VT = 7
NS_PER_MS = 1e6
NS_PER_US = 1000.0
KIB_PER_MIB = 1024.0
CLK_TCK = os.sysconf("SC_CLK_TCK")
START_TIMEOUT_S = 40.0
# systemd keeps the services of an account for ten seconds after it signed out.
SIGNED_OUT_TIMEOUT_S = 30.0
# Part of every session that we start, whichever compositor runs in it.
HELPERS = frozenset({"(sd-pam)", "dbus-run-session", "dbus-daemon", "first_window"})
COMM_MAX = 15


class SessionError(RuntimeError):
    """The session or the program in it did not do what the measurement needs."""


def run(argv: list[str], timeout: float = 30.0) -> subprocess.CompletedProcess[str]:
    """Run one of the fixed local programs of this benchmark."""
    return subprocess.run(argv, capture_output=True, text=True, timeout=timeout, check=False)  # noqa: S603


def build_first_window(folder: Path) -> Path:
    """Compile the small program whose window every compositor has to show."""
    sources = [str(HERE / "first_window.c")]
    for name, place in PROTOCOLS.items():
        xml = str(Path("/usr/share/wayland-protocols") / place)
        for kind, suffix in (("client-header", "h"), ("private-code", "c")):
            made = run(["/usr/bin/wayland-scanner", kind, xml, str(folder / f"{name}.{suffix}")])
            if made.returncode:
                raise SessionError(made.stderr)
        sources.append(str(folder / f"{name}.c"))
    program = folder / "first_window"
    built = run(["/usr/bin/cc", "-O2", f"-I{folder}", "-o", str(program), *sources, "-lwayland-client"])
    if built.returncode:
        raise SessionError(built.stderr)
    return program


@dataclass(frozen=True)
class Shown:
    """What `first_window show` said."""

    display: str
    joined_ns: int
    shown_ns: int
    source: str
    mode: str
    scale: float
    roundtrip_us: dict[str, float]


@dataclass
class Usage:
    """Processor and graphics time that the processes of a session have used so far."""

    cpu_ticks: int = 0
    switches: int = 0
    gpu_ns: int | None = None


def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""  # the process has ended since it was listed


def _pss_mib(pid: int) -> float:
    found = re.search(r"^Pss:\s+(\d+)", _read(Path(f"/proc/{pid}/smaps_rollup")), re.MULTILINE)
    return int(found[1]) / KIB_PER_MIB if found else 0.0


def _graphics(pid: int) -> tuple[dict[str, int], dict[str, int]]:
    """Graphics time (ns) and resident graphics memory (KiB) for each DRM client of a process."""
    spent: dict[str, int] = {}
    held: dict[str, int] = {}
    folder = Path(f"/proc/{pid}/fdinfo")
    try:
        entries = list(folder.iterdir())
    except OSError:
        return spent, held
    for entry in entries:
        text = _read(entry)
        client = re.search(r"^drm-client-id:\s*(\d+)", text, re.MULTILINE)
        if client is None:
            continue
        times = re.findall(r"^drm-engine-[\w-]+:\s*(\d+) ns", text, re.MULTILINE)
        if times:
            spent[client[1]] = sum(map(int, times))
        held[client[1]] = sum(int(n) for n in re.findall(r"^drm-resident-[\w-]+:\s*(\d+) KiB", text, re.MULTILINE))
    return spent, held


@dataclass
class ScreenSession:
    """One program in a login session of its own on virtual terminal 7. Use it with `with`."""

    name: str
    argv: list[str]
    user: str
    probe: Path
    config: str = ""
    env: dict[str, str] = field(default_factory=dict)
    private_home: bool = True
    # Files for the session's own settings folder.
    files: dict[str, str] = field(default_factory=dict)
    started_ns: int = 0
    _folder: Path = Path()
    _before: str = ""
    _group: Path | None = None

    @property
    def unit(self) -> str:
        """Name of the systemd unit that holds the session."""
        return f"neodesk-bench-{self.name}"

    @property
    def runtime(self) -> Path:
        """The session's XDG_RUNTIME_DIR, where its Wayland socket appears."""
        return self._folder / "run" if self.private_home else Path(f"/run/user/{pwd.getpwnam(self.user).pw_uid}")

    def __enter__(self) -> Self:
        """Switch to the virtual terminal and start the program."""
        account = pwd.getpwnam(self.user)
        if not self.private_home:
            self._wait_until_signed_out(account.pw_uid)
        self._folder = Path(tempfile.mkdtemp(prefix=f"nd-bench-{self.name}-", dir="/var/tmp"))
        for part in ("run", "config", "data", "state", "cache"):
            (self._folder / part).mkdir(mode=0o700)
        for name, text in {"bench.conf": self.config, **self.files}.items():
            (self._folder / "config" / name).write_text(text, encoding="utf-8")
        for path in (self._folder, *self._folder.rglob("*")):
            os.chown(path, account.pw_uid, account.pw_gid)
        self._before = _read(Path("/sys/class/tty/tty0/active")).strip()
        run(["/usr/bin/chvt", str(VT)])
        run(["/usr/bin/systemctl", "reset-failed", self.unit])
        log = f"file:{self._folder / 'log'}"
        unit = {
            "User": self.user, "PAMName": "login", "TTYPath": f"/dev/tty{VT}", "TTYReset": "yes", "TTYVHangup": "yes",
            "StandardInput": "tty", "StandardOutput": log, "StandardError": log,
            "UtmpIdentifier": f"tty{VT}", "UtmpMode": "user",
        }  # fmt: skip
        session = {"XDG_SEAT": "seat0", "XDG_VTNR": str(VT), "XDG_SESSION_TYPE": "wayland", "XDG_SESSION_CLASS": "user"}
        inside = dict(self.env)
        command = [a.replace("{config}", str(self._folder / "config" / "bench.conf")) for a in self.argv]
        if self.private_home:
            inside |= self.places()
            command = ["/usr/bin/dbus-run-session", "--", *command]
        started = run(
            [
                "/usr/bin/systemd-run", "--quiet", "--collect", f"--unit={self.unit}",
                *(f"--property={k}={v}" for k, v in unit.items()),
                *(f"--setenv={k}={v}" for k, v in session.items()),
                "/usr/bin/env", "-u", "WAYLAND_DISPLAY", "-u", "DISPLAY", *(f"{k}={v}" for k, v in inside.items()),
                str(self.probe), "stamp", str(self._folder / "started"), *command,
            ]
        )  # fmt: skip
        if started.returncode:
            self.close()
            raise SessionError(started.stderr)
        return self

    def __exit__(
        self, kind: type[BaseException] | None, error: BaseException | None, trace: TracebackType | None
    ) -> None:
        """Stop the session and go back to the virtual terminal from before."""
        self.close()

    def _wait_until_signed_out(self, uid: int) -> None:
        """A whole desktop needs the account for itself: nothing of an earlier session may run or be counted."""
        group = CGROUPS / "user.slice" / f"user-{uid}.slice"
        deadline = time.monotonic() + SIGNED_OUT_TIMEOUT_S
        while group.exists():
            if time.monotonic() > deadline:
                raise SessionError(f"{self.name}: {self.user} is still signed in")  # noqa: EM102, TRY003
            time.sleep(0.5)

    def places(self) -> dict[str, str]:
        """Folders of this session alone, so that no setting of a person changes the result."""
        f = self._folder
        return {
            "HOME": str(f), "XDG_RUNTIME_DIR": str(f / "run"), "XDG_CONFIG_HOME": str(f / "config"),
            "XDG_DATA_HOME": str(f / "data"), "XDG_STATE_HOME": str(f / "state"), "XDG_CACHE_HOME": str(f / "cache"),
        }  # fmt: skip

    def log(self) -> str:
        """The last lines that the program wrote."""
        return "\n".join(_read(self._folder / "log").splitlines()[-15:])

    def as_user(self, argv: list[str], display: str = "", extra: dict[str, str] | None = None) -> list[str]:
        """Return the command that runs `argv` as the session's user, inside the session."""
        env = {"XDG_RUNTIME_DIR": str(self.runtime), "WAYLAND_DISPLAY": display} | (extra or {})
        if self.private_home:
            env = self.places() | env
        values = (f"{k}={v}" for k, v in env.items())
        return ["/usr/bin/runuser", "-u", self.user, "--", "/usr/bin/env", "-u", "DISPLAY", *values, *argv]

    def run_tool(self, argv: list[str], display: str) -> subprocess.CompletedProcess[str]:
        """Run a tool that talks to the session's compositor over Wayland or D-Bus."""
        bus = {
            found[1]
            for pid in self.processes()
            if (found := re.search(r"(?:^|\0)DBUS_SESSION_BUS_ADDRESS=([^\0]+)", _read(Path(f"/proc/{pid}/environ"))))
        }
        env = {"DBUS_SESSION_BUS_ADDRESS": min(bus, default=""), "QT_QPA_PLATFORM": "wayland"}
        return run(self.as_user(argv, display, env))

    def config_file(self, name: str, seconds: float = 5.0) -> str:
        """Return what the compositor wrote into its settings folder, which can take a moment."""
        deadline = time.monotonic() + seconds
        text = ""
        while time.monotonic() < deadline:
            time.sleep(0.5)
            before, text = text, _read(self._folder / "config" / name)
            if text and text == before:
                break
        return text

    def show_window(self, roundtrips: int = 0) -> Shown:
        """Open the small window and wait until its first picture is on the screen."""
        argv = self.as_user([str(self.probe), "show", str(self.runtime), str(START_TIMEOUT_S), str(roundtrips)])
        try:
            said = run(argv, timeout=START_TIMEOUT_S + 5)
        except subprocess.TimeoutExpired as late:
            raise SessionError(f"{self.name}: the window was never shown\n{self.log()}") from late  # noqa: EM102, TRY003
        if said.returncode:
            raise SessionError(f"{self.name}: {said.stderr.strip()}\n{self.log()}")  # noqa: EM102, TRY003
        lines = dict(line.split(" ", 1) for line in said.stdout.splitlines())
        self.started_ns = int(_read(self._folder / "started"))
        trips = [int(n) / NS_PER_US for n in lines.get("roundtrip_ns", "").split()]
        return Shown(
            display=Path(lines["socket"]).name,
            joined_ns=int(lines["joined_ns"]),
            shown_ns=int(lines["shown_ns"]),
            source=lines["source"],
            mode=lines["mode"],
            scale=float(lines["scale"]),
            roundtrip_us=dict(zip(("p50_us", "p95_us", "p99_us"), (round(t, 1) for t in trips), strict=False)),
        )

    def start_ms(self, shown: Shown) -> float:
        """Time from the start of the program until the window was on the screen."""
        return round((shown.shown_ns - self.started_ns) / NS_PER_MS, 1)

    def group(self) -> Path:
        """The control group that logind made for this session: everything that the program started is in it."""
        if self._group is None:
            pid = run(["/usr/bin/systemctl", "show", "-P", "MainPID", self.unit]).stdout.strip()
            path = _read(Path(f"/proc/{pid}/cgroup")).strip().rpartition(":")[2]
            if "session-" not in path:
                raise SessionError(f"{self.name}: no login session for process {pid}\n{self.log()}")  # noqa: EM102, TRY003
            self._group = CGROUPS / path.lstrip("/")
            if not self.private_home:
                self._group = self._group.parent  # a desktop also runs services of the user's systemd
        return self._group

    def processes(self) -> dict[int, str]:
        """Every process of the session, without the parts that are the same for all."""
        found: dict[int, str] = {}
        for listed in self.group().rglob("cgroup.procs"):
            for pid in _read(listed).split():
                name = _read(Path(f"/proc/{pid}/comm")).strip()
                if name and name not in {h[:COMM_MAX] for h in HELPERS}:
                    found[int(pid)] = name
        return found

    def memory(self) -> dict[str, float | dict[str, float]]:
        """Memory of the session: its own share of every page (PSS), and graphics memory."""
        parts: dict[str, float] = {}
        held: dict[str, int] = {}
        for pid, name in self.processes().items():
            parts[name] = round(parts.get(name, 0.0) + _pss_mib(pid), 1)
            held |= _graphics(pid)[1]
        return {
            "total_mib": round(sum(parts.values()), 1),
            "graphics_mib": round(sum(held.values()) / KIB_PER_MIB, 1),
            "processes_mib": dict(sorted(parts.items(), key=lambda item: -item[1])),
        }

    def usage(self) -> Usage:
        """Processor and graphics time up to now."""
        total = Usage()
        spent: dict[str, int] = {}
        for pid in self.processes():
            stat = _read(Path(f"/proc/{pid}/stat")).rpartition(")")[2].split()
            if stat:
                total.cpu_ticks += int(stat[11]) + int(stat[12])
            total.switches += sum(map(int, re.findall(r"ctxt_switches:\s*(\d+)", _read(Path(f"/proc/{pid}/status")))))
            spent |= _graphics(pid)[0]
        total.gpu_ns = sum(spent.values()) if spent else None
        return total

    def idle(self, seconds: float) -> dict[str, float]:
        """Processor use while nobody does anything."""
        before, began = self.usage(), time.monotonic()
        time.sleep(seconds)
        after, took = self.usage(), time.monotonic() - began
        return {
            "cpu_pct": round((after.cpu_ticks - before.cpu_ticks) / CLK_TCK / took * 100, 2),
            "wakeups_per_s": round(max(0, after.switches - before.switches) / took, 1),
        }

    def close(self) -> None:
        """End the session, also what didn't end by itself, and clean up."""
        group = None
        with suppress(SessionError):
            group = self.group()
        run(["/usr/bin/systemctl", "stop", self.unit])
        if group is not None and self.private_home:
            for listed in group.rglob("cgroup.procs") if group.exists() else ():
                for pid in _read(listed).split():
                    with suppress(ProcessLookupError):
                        os.kill(int(pid), signal.SIGKILL)
        if self._before.startswith("tty"):
            run(["/usr/bin/chvt", self._before.removeprefix("tty")])
        time.sleep(0.5)
        # gvfsd-fuse of a GNOME part leaves its mount behind.
        for mount in re.findall(rf" ({re.escape(str(self._folder))}\S*) ", _read(Path("/proc/self/mounts"))):
            ctypes.CDLL(None).umount2(mount.encode(), 2)
        shutil.rmtree(self._folder, ignore_errors=True)


def middle(values: list[float]) -> dict[str, float]:
    """Return the middle value of several runs, with the smallest and the largest."""
    return {"median": round(statistics.median(values), 3), "min": min(values), "max": max(values)}
