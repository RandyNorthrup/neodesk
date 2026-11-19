"""Package lookups for apps: owner, size, system flag; uninstall through the helper or flatpak."""

from collections.abc import Sequence

import pytest

from neodesk.helper import client
from neodesk.settings.backends import packages

QO = """/usr/share/applications/gimp.desktop is owned by gimp 3.2.6-1
/usr/share/applications/ipscan.desktop is owned by ipscan 3.9.1-1
/usr/share/applications/sddm.desktop is owned by sddm 0.21.0-7
error: No package owns /usr/share/applications/handmade.desktop"""
QI = """Name            : gimp
Version         : 3.2.6-1
Installed Size  : 151.20 MiB

Name            : ipscan
Installed Size  : 2.15 MiB

Name            : sddm
Installed Size  : 1.00 GiB
"""


class FakePacman:
    def __init__(self) -> None:
        self.calls: list[list[str]] = []

    def __call__(self, argv: Sequence[str]) -> str:
        self.calls.append(list(argv))
        return {"-Qo": QO, "-Qi": QI, "-Qqm": "ipscan\n"}[argv[1]]


def test_catalogue_classifies_every_kind_of_app() -> None:
    files = [
        "/usr/share/applications/gimp.desktop",
        "/usr/share/applications/ipscan.desktop",
        "/usr/share/applications/sddm.desktop",
        "/usr/share/applications/handmade.desktop",
        "/var/lib/flatpak/exports/share/applications/org.gnome.Maps.desktop",
    ]
    pacman = FakePacman()
    found = packages.catalogue(files, pacman)
    assert found[files[0]] == packages.PackageInfo(
        packages.Source.REPOSITORY, "gimp", int(151.2 * 1024**2), system=False
    )
    assert found[files[1]].source == packages.Source.FOREIGN
    assert found[files[2]].system
    assert not found[files[2]].removable
    assert found[files[3]] == packages.PackageInfo(packages.Source.UNKNOWN, None, None, system=False)
    assert not found[files[3]].removable
    assert found[files[4]] == packages.PackageInfo(packages.Source.FLATPAK, "org.gnome.Maps", None, system=False)
    assert len(pacman.calls) == 3, "one query each for owners, sizes and foreign packages"
    assert files[4] not in pacman.calls[0]


@pytest.mark.parametrize(
    ("text", "size"), [("1.00 GiB", 1024**3), ("12.00 KiB", 12 * 1024), ("x", None), ("3 PB", None)]
)
def test_parse_size(text: str, size: int | None) -> None:
    assert packages.parse_size(text) == size


class Recorder:
    def __init__(self, code: int = 0) -> None:
        self.code = code
        self.calls: list[list[str]] = []

    def __call__(self, argv: Sequence[str]) -> tuple[int, str]:
        self.calls.append(list(argv))
        return self.code, "" if self.code == 0 else "boom"


def test_uninstall_uses_the_helper_or_flatpak() -> None:
    run = Recorder()
    packages.uninstall(packages.PackageInfo(packages.Source.REPOSITORY, "gimp", 1, system=False), run)
    packages.uninstall(packages.PackageInfo(packages.Source.FLATPAK, "org.gnome.Maps", None, system=False), run)
    assert run.calls == [
        [client.PKEXEC, str(client.HELPER), "remove-package", "gimp"],
        [packages.FLATPAK, "uninstall", "--noninteractive", "--", "org.gnome.Maps"],
    ]


@pytest.mark.parametrize(("code", "reason"), [(126, "administrator password was not given"), (2, "boom")])
def test_uninstall_failures_say_why(code: int, reason: str) -> None:
    with pytest.raises(packages.UninstallError, match=reason):
        packages.uninstall(packages.PackageInfo(packages.Source.REPOSITORY, "gimp", 1, system=False), Recorder(code))


def test_system_and_unowned_apps_are_never_uninstalled() -> None:
    run = Recorder()
    for info in (
        packages.PackageInfo(packages.Source.REPOSITORY, "sddm", 1, system=True),
        packages.PackageInfo(packages.Source.UNKNOWN, None, None, system=False),
    ):
        with pytest.raises(packages.UninstallError, match="part of the system"):
            packages.uninstall(info, run)
    assert run.calls == []
