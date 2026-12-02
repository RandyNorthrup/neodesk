"""``neodesk explorer`` and ``neodesk migrate --explorer``, run as the real commands on a temporary home.

The native command sends File Explorer's resident process its ``open`` request, or runs ``neodesk-explorer`` in its
place when none is listening. The migration runs end to end through the native command (which hands it to the
Python command) with a recording ``systemctl`` bound over ``/usr/bin/systemctl`` in a private user and mount
namespace, so the command's own absolute path reaches the fake and no real user manager is ever asked.
"""

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

from neodesk import paths
from tests.integration.indexer_scenario import CARGO, ROOT, native_dir
from tests.integration.test_native_cli import environment, serve

pytestmark = pytest.mark.skipif(CARGO is None, reason="the Rust toolchain builds the native command")
EXPLORER_SOCKET = "explorer"  # neodesk_core::ipc::EXPLORER_SOCKET
COMMAND_TIMEOUT_S = 60
SERVER_TIMEOUT_S = 5
UNSHARE = shutil.which("unshare") or "/usr/bin/unshare"
SYSTEMCTL = "/usr/bin/systemctl"
ENTRY = ROOT / "data" / "applications" / "org.neodesk.FileExplorer.desktop"
# Answers as a user manager with File Explorer's unit installed but neither enabled nor running; records each call.
FAKE_SYSTEMCTL = """#!/bin/sh
printf '%s\\n' "$*" >> "$NEODESK_TEST_SYSTEMCTL_RECORD"
case "$2" in
    cat) [ "$3" = neodesk-explorer.service ] ;;
    is-enabled|is-active) exit 1 ;;
    *) exit 0 ;;
esac
"""
HYPRLAND = 'hl.bind("SUPER + F", hl.dsp.exec_cmd("thunar"))  -- Files\n'
MIMEAPPS = (
    "[Default Applications]\ninode/directory=thunar.desktop\n\n[Added Associations]\ninode/directory=thunar.desktop;\n"
)


@pytest.fixture(scope="module")
def native() -> Path:
    return native_dir() / "neodesk"


def run(command: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(  # noqa: S603 - this repository's commands and the system's unshare
        command, env=env, capture_output=True, text=True, timeout=COMMAND_TIMEOUT_S, check=False
    )


def test_explorer_sends_open_with_absolute_paths_and_the_key_time(
    native: Path, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    thread, seen = serve(xdg_env.socket(EXPLORER_SOCKET), 1)
    work = tmp_path / "work"
    work.mkdir()
    env = os.environ | environment(xdg_env)
    done = subprocess.run(  # noqa: S603 - the repository's own binary
        [str(native), "explorer", "Documents", "/etc", "trash:///"],
        env=env,
        cwd=work,
        capture_output=True,
        text=True,
        timeout=COMMAND_TIMEOUT_S,
        check=False,
    )
    thread.join(SERVER_TIMEOUT_S)
    assert done.returncode == 0, done.stderr
    assert xdg_env.socket(EXPLORER_SOCKET).name == "neodesk-explorer.sock"
    assert len(seen) == 1
    request = seen[0]
    assert request.cmd == "open"
    assert isinstance(request.args.pop("started"), float)
    assert request.args == {"paths": [str(work / "Documents"), "/etc", "trash:///"]}


def test_without_file_explorer_running_it_starts_in_the_commands_place(
    native: Path, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    beside = tmp_path / "bin"
    beside.mkdir()
    shutil.copy2(native, beside / "neodesk")
    record = tmp_path / "explorer.args"
    started = beside / "neodesk-explorer"
    started.write_text(f'#!/bin/sh\nprintf "%s\\n" "$@" > {record}\n', encoding="utf-8")
    started.chmod(0o755)
    done = run([str(beside / "neodesk"), "explorer", "/srv/a b"], os.environ | environment(xdg_env))
    assert done.returncode == 0, done.stderr
    assert record.read_text(encoding="utf-8").splitlines() == ["--open", "/srv/a b"]
    done = run([str(beside / "neodesk"), "explorer"], os.environ | environment(xdg_env))
    assert done.returncode == 0, done.stderr
    assert record.read_text(encoding="utf-8").splitlines() == ["--open"], "no paths: File Explorer opens Home"


def snapshot(root: Path) -> dict[str, bytes]:
    return {str(p.relative_to(root)): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}


def test_migrate_explorer_takes_over_and_rolls_back_byte_for_byte(
    native: Path, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    hypr = xdg_env.config_home / "hypr"
    hypr.mkdir(parents=True)
    (hypr / "hyprland.lua").write_text(HYPRLAND, encoding="utf-8")
    (xdg_env.config_home / "mimeapps.list").write_text(MIMEAPPS, encoding="utf-8")
    applications = xdg_env.data_home / "applications"
    applications.mkdir(parents=True)
    shutil.copy2(ENTRY, applications / ENTRY.name)  # "installed", for GIO's desktop-entry lookup
    home = xdg_env.home
    before = snapshot(home)
    fake = tmp_path / "systemctl"
    fake.write_text(FAKE_SYSTEMCTL, encoding="utf-8")
    fake.chmod(0o755)
    calls = tmp_path / "systemctl.calls"
    env = (
        os.environ
        | environment(xdg_env)
        | {
            "XDG_DATA_DIRS": str(xdg_env.data_home),
            "PYTHONPATH": str(ROOT / "src"),
            # GIO takes a desktop entry as installed only when its Exec program is on PATH: this build's `neodesk`
            # (else the test passed only where NeoDesk's package is installed)
            "PATH": f"{native.parent}{os.pathsep}{os.environ['PATH']}",
            "NEODESK_TEST_SYSTEMCTL_RECORD": str(calls),
        }
    )

    def migrate(*words: str) -> subprocess.CompletedProcess[str]:
        inside = f'mount --bind "$1" {SYSTEMCTL} && shift && exec "$@"'
        command = [UNSHARE, "--user", "--map-root-user", "--mount", "sh", "-c", inside, "sh", str(fake), str(native)]
        return run([*command, "migrate", "--explorer", *words], env)

    done = migrate()
    assert done.returncode == 0, done.stderr
    assert done.stdout.splitlines()[-1] == (
        "File Explorer opens folders now (Super+E, Super+F, the folder default, show in folder)."
    )
    assert (hypr / "hyprland.lua").read_text(encoding="utf-8") == (
        'hl.bind("SUPER + F", hl.dsp.exec_cmd("neodesk explorer"))  -- Files\n'
        'hl.bind("SUPER + E", hl.dsp.exec_cmd("neodesk explorer"))  -- File Explorer\n'
    )
    assert (xdg_env.config_home / "mimeapps.list").read_text(encoding="utf-8") == MIMEAPPS.replace(
        "thunar.desktop", "org.neodesk.FileExplorer.desktop"
    )
    service = xdg_env.data_home / "dbus-1" / "services" / "org.freedesktop.FileManager1.service"
    assert "SystemdService=neodesk-explorer.service\n" in service.read_text(encoding="utf-8")
    record = json.loads((xdg_env.state_dir / "explorer-migration.json").read_text(encoding="utf-8"))
    assert record["enabled"] is False
    assert record["active"] is False
    assert calls.read_text(encoding="utf-8").splitlines() == [
        "--user cat neodesk-explorer.service",
        "--user is-enabled --quiet neodesk-explorer.service",
        "--user is-active --quiet neodesk-explorer.service",
        "--user daemon-reload",
        "--user enable --now neodesk-explorer.service",
    ]
    done = migrate("--rollback")
    assert done.returncode == 0, done.stderr
    assert done.stdout.splitlines()[-1] == "Thunar opens folders again (it was never removed)."
    assert snapshot(home) == before
    assert calls.read_text(encoding="utf-8").splitlines()[5:] == [
        "--user stop neodesk-explorer.service",
        "--user disable neodesk-explorer.service",
        "--user daemon-reload",
    ]
