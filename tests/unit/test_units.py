"""The packaged systemd user units: valid for systemd, tied to the graphical session, running real commands."""

import configparser
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest

from neodesk import cli

UNITS = Path(__file__).parents[2] / "data" / "systemd"
INSTALLED_EXEC = "/usr/bin/neodesk"
# File Explorer's resident process is a program of its own, run without arguments (`neodesk explorer` opens windows).
EXPLORER_EXEC = "/usr/bin/neodesk-explorer"
SOCKET_ROOT = "/tmp"  # noqa: S108 - a private 0700 folder from mkdtemp


def unit(name: str) -> configparser.ConfigParser:
    parsed = configparser.ConfigParser(interpolation=None, strict=False)
    parsed.optionxform = str  # type: ignore[assignment,method-assign]  # systemd keys are case-sensitive
    parsed.read(UNITS / name, encoding="utf-8")
    return parsed


# Why each unit is as it is: the host and the bar live and die with the graphical session; the index does not need
# one. The host always comes back; the bar only after a failure (it exits cleanly while [bar] enabled is false,
# and must then stay down).
EXPECTED = {
    "neodesk-warm.service": ("warm", "graphical-session.target", "always"),
    "neodesk-bar.service": ("bar", "graphical-session.target", "on-failure"),
    "neodesk-indexer.service": ("indexer", "default.target", "on-failure"),
}


def test_every_packaged_unit_is_described() -> None:
    assert sorted([*EXPECTED, "neodesk-explorer.service"]) == sorted(p.name for p in UNITS.glob("*.service"))


def test_file_explorer_stays_resident_for_the_session() -> None:
    """Resident like explorer.exe: started with the session, stopped with it, back after a crash (not a clean end)."""
    service = unit("neodesk-explorer.service")
    assert shlex.split(service["Service"]["ExecStart"]) == [EXPLORER_EXEC]
    assert service["Service"]["Restart"] == "on-failure"
    assert service["Install"]["WantedBy"] == "graphical-session.target"
    assert service["Unit"]["PartOf"] == "graphical-session.target"
    assert service["Unit"]["After"] == "graphical-session.target"


@pytest.mark.parametrize(("name", "expected"), EXPECTED.items())
def test_each_unit_runs_its_command_with_its_lifetime(
    name: str, expected: tuple[str, str, str], capsys: pytest.CaptureFixture[str]
) -> None:
    command, target, restart = expected
    service = unit(name)
    run = shlex.split(service["Service"]["ExecStart"])
    assert run[:2] == [INSTALLED_EXEC, command]
    with pytest.raises(SystemExit) as done:
        cli.build_parser().parse_args([*run[1:], "--help"])  # a command (and arguments) neodesk has
    assert done.value.code == 0
    assert service["Install"]["WantedBy"] == target
    assert service["Service"]["Restart"] == restart
    assert capsys.readouterr().out.startswith("usage: neodesk")
    if target == "graphical-session.target":
        assert service["Unit"]["PartOf"] == target, "stops with the session"
        assert service["Unit"]["After"] == target


@pytest.mark.parametrize("name", sorted(p.name for p in UNITS.glob("*.service")))
def test_systemd_accepts_each_unit(name: str, tmp_path: Path) -> None:
    analyze = shutil.which("systemd-analyze")
    if analyze is None:
        pytest.skip("systemd-analyze is not installed")
    # Checked with this checkout's command in place of the installed one (systemd checks the program exists).
    text = (UNITS / name).read_text(encoding="utf-8").replace(EXPLORER_EXEC, shutil.which("true") or "/usr/bin/true")
    (tmp_path / name).write_text(text.replace(INSTALLED_EXEC, f"{sys.executable} -m neodesk"), encoding="utf-8")
    # Short, in /tmp: systemd's own user sockets live in it and socket paths are limited to 108 bytes.
    runtime = tempfile.mkdtemp(prefix="nd-sd-", dir=SOCKET_ROOT)
    checked = subprocess.run(  # noqa: S603 - systemd's own checker on a copy of our unit
        [analyze, "--user", "verify", str(tmp_path / name)],
        env=os.environ | {"XDG_RUNTIME_DIR": runtime},  # a user manager's runtime folder (CI has no session)
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    shutil.rmtree(runtime, ignore_errors=True)
    assert checked.returncode == 0, checked.stderr
    assert checked.stderr == "", checked.stderr


def test_the_index_runs_at_low_priority() -> None:
    """Indexing never competes with what the user is doing (the native indexer is exec'd in place: it inherits it)."""
    service = unit("neodesk-indexer.service")["Service"]
    assert service["Nice"] == "10"
    assert service["IOSchedulingClass"] == "idle"
