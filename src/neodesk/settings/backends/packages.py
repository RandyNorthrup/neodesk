"""Which package installed an app, how big it is, and whether it may be uninstalled.

Arch packages are looked up with pacman (one query for all desktop files, one for all sizes, cached per call of
``catalogue``); Flatpak apps are recognised by where their desktop entry lives.
"""

import re
import subprocess
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass
from enum import StrEnum

from neodesk.helper.main import PROTECTED

PACMAN = "/usr/bin/pacman"
TIMEOUT_S = 20
FLATPAK_EXPORT = "/flatpak/exports/share/applications/"
SIZE_UNITS = {"B": 1, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3, "TiB": 1024**4}
_OWNER = re.compile(r"^(?P<path>/\S.*?) is owned by (?P<pkg>\S+) (?P<version>\S+)$")
_FIELD = re.compile(r"^(?P<key>[A-Za-z ]+?)\s*:\s(?P<value>.*)$")

type Run = Callable[[Sequence[str]], str]


class Source(StrEnum):
    """Where an app came from."""

    REPOSITORY = "repository"  # an official repository package
    FOREIGN = "foreign"  # AUR or locally built
    FLATPAK = "flatpak"
    UNKNOWN = "unknown"  # a desktop file no package owns


@dataclass(frozen=True)
class PackageInfo:
    """What installed an app."""

    source: Source
    package: str | None
    size_bytes: int | None
    system: bool  # removing it would break the system or NeoDesk

    @property
    def removable(self) -> bool:
        """Whether Uninstall is offered."""
        return not self.system and self.source in {Source.REPOSITORY, Source.FOREIGN, Source.FLATPAK}


def _run(argv: Sequence[str]) -> str:
    proc = subprocess.run(list(argv), capture_output=True, text=True, timeout=TIMEOUT_S, check=False)  # noqa: S603
    return proc.stdout


def parse_size(text: str) -> int | None:
    """``"318.42 MiB"`` → bytes."""
    try:
        number, unit = text.split()
        return int(float(number) * SIZE_UNITS[unit])
    except ValueError, KeyError:
        return None


def parse_info(text: str) -> dict[str, dict[str, str]]:
    """``pacman -Qi`` output → {package: {field: value}}."""
    packages: dict[str, dict[str, str]] = {}
    current: dict[str, str] = {}
    for line in text.splitlines():
        match = _FIELD.match(line)
        if match:
            current[match["key"]] = match["value"].strip()
        elif not line.strip() and current:
            if "Name" in current:
                packages[current["Name"]] = current
            current = {}
    if current.get("Name"):
        packages[current["Name"]] = current
    return packages


def catalogue(desktop_files: Iterable[str], run: Run = _run) -> dict[str, PackageInfo]:
    """PackageInfo for each desktop file path."""
    files = list(desktop_files)
    owners: dict[str, str] = {}
    native = [f for f in files if FLATPAK_EXPORT not in f]
    if native:
        for line in run([PACMAN, "-Qo", *native]).splitlines():
            match = _OWNER.match(line.strip())
            if match:
                owners[match["path"]] = match["pkg"]
    info = parse_info(run([PACMAN, "-Qi", *sorted(set(owners.values()))])) if owners else {}
    foreign = set(run([PACMAN, "-Qqm"]).split()) if owners else set()
    result = {}
    for path in files:
        if FLATPAK_EXPORT in path:
            app_id = path.rsplit("/", 1)[-1].removesuffix(".desktop")
            result[path] = PackageInfo(Source.FLATPAK, app_id, None, system=False)
            continue
        package = owners.get(path)
        if package is None:
            result[path] = PackageInfo(Source.UNKNOWN, None, None, system=False)
            continue
        fields = info.get(package, {})
        source = Source.FOREIGN if package in foreign else Source.REPOSITORY
        result[path] = PackageInfo(source, package, parse_size(fields.get("Installed Size", "")), package in PROTECTED)
    return result


HELPER = "/usr/lib/neodesk/neodesk-helper"
PKEXEC = "/usr/bin/pkexec"
FLATPAK = "/usr/bin/flatpak"
UNINSTALL_TIMEOUT_S = 600
PKEXEC_REASONS = {126: "the administrator password was not given", 127: "authorisation failed"}


class UninstallError(RuntimeError):
    """The app was not removed; the message says why (refused, cancelled, failed)."""


def uninstall(info: PackageInfo, run: Callable[[Sequence[str]], tuple[int, str]] | None = None) -> None:
    """Remove the app's package: pacman through the polkit helper (asks for the admin password), or flatpak."""
    if not info.removable or info.package is None:
        msg = "this app is part of the system or not installed by a package manager"
        raise UninstallError(msg)
    runner = run or _run_status
    if info.source == Source.FLATPAK:
        argv = [FLATPAK, "uninstall", "--noninteractive", "--", info.package]
    else:
        argv = [PKEXEC, HELPER, "remove-package", info.package]
    code, output = runner(argv)
    if code != 0:
        reason = PKEXEC_REASONS.get(code, output.strip())
        msg = f"{info.package} was not removed: {reason or f'exit {code}'}"
        raise UninstallError(msg)


def _run_status(argv: Sequence[str]) -> tuple[int, str]:
    proc = subprocess.run(  # noqa: S603 - fixed programs, validated package name passed as one argument
        list(argv), capture_output=True, text=True, timeout=UNINSTALL_TIMEOUT_S, check=False
    )
    return proc.returncode, proc.stderr or proc.stdout
