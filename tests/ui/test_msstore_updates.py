# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Live UI tests for Microsoft Store Library update checks and resilient Update all (#504)."""

from __future__ import annotations

import json
import os
import stat
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800


@pytest.fixture(scope="session")
def msstore_app_built() -> None:
    """Build ``neodesk-store`` and ``test_input`` so the UI test runs the latest binary."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-store",
            "--bin",
            "neodesk-store",
            "-p",
            "neodesk-shell",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("msstore_app_built")]
__all__ = ["msstore_app_built"]


def _seed_installed_apps(data_home: Path) -> None:
    """Create two realistic installed Microsoft Store prefixes and their package ledger entries."""
    compat = data_home / "neodesk" / "compat"
    apps = [
        ("msstore-9alpha000001", "AlphaApp", "1.0.0", "AlphaApp.exe", "msix"),
        ("msstore-xpdm1zw6815mqm", "VLC", "3.0.18", "vlc.exe", "exe"),
    ]
    blocks: list[str] = []
    for app_id, name, version, exe_name, inst_type in apps:
        pfx = compat / "windows" / app_id
        pfx.mkdir(parents=True, exist_ok=True)
        (pfx / "manifest.toml").write_text(
            f'app_id = "{app_id}"\n'
            f'name = "{name}"\n'
            f'executable = "C:\\\\Program Files\\\\{app_id}\\\\{exe_name}"\n'
            'subsystem = "gui"\n',
            encoding="utf-8",
        )
        blocks.append(
            "[[packages]]\n"
            'source = "winget"\n'
            f'id = "{app_id}"\n'
            f'name = "{name}"\n'
            f'version = "{version}"\n'
            f'app_id = "{app_id}"\n'
            f'executable = "{pfx / "pfx/drive_c/Program Files" / app_id / exe_name}"\n'
            'subsystem = "gui"\n'
            f'installer_type = "{inst_type}"\n'
            "commands = []\n"
            "installed_epoch = 1798891000\n"
            "checksum_verified = true\n"
            'source_url = "https://example.invalid/installer"\n'
        )
    (compat / "packages.toml").write_text("\n".join(blocks), encoding="utf-8")


def _install_fake_compat(bin_dir: Path, calls_log: Path) -> None:
    """Install a fake ``neodesk-compat`` earlier in PATH that records CLI arguments and simulates updates."""
    bin_dir.mkdir(parents=True, exist_ok=True)
    script = bin_dir / "neodesk-compat"
    payload = json.dumps(
        {
            "checked_at_utc": "2027-01-02T12:00:00Z",
            "checked_count": 2,
            "updates": [
                {
                    "product_id": "9ALPHA000001",
                    "app_id": "msstore-9alpha000001",
                    "name": "AlphaApp",
                    "installed_version": "1.0.0",
                    "available_version": "2.0.0",
                    "kind": "msix",
                },
                {
                    "product_id": "XPDM1ZW6815MQM",
                    "app_id": "msstore-xpdm1zw6815mqm",
                    "name": "VLC",
                    "installed_version": "3.0.18",
                    "available_version": "3.0.23",
                    "kind": "win32",
                },
            ],
            "errors": [],
        }
    )
    script.write_text(
        "#!/usr/bin/env python3\n"
        "import json, pathlib, sys\n"
        f"log = pathlib.Path({str(calls_log)!r})\n"
        "args = sys.argv[1:]\n"
        "with log.open('a', encoding='utf-8') as fh:\n"
        "    fh.write(json.dumps(args) + '\\n')\n"
        "if args[:1] == ['--check-msstore-updates']:\n"
        f"    print({payload!r})\n"
        "    raise SystemExit(0)\n"
        "if args[:2] == ['--install-msstore', '9ALPHA000001']:\n"
        "    sys.stderr.write('Close AlphaApp to update it\\n')\n"
        "    raise SystemExit(1)\n"
        "if args[:2] == ['--install-msstore', 'XPDM1ZW6815MQM']:\n"
        "    print('NEODESK_PROGRESS:100:::Installed')\n"
        "    raise SystemExit(0)\n"
        "raise SystemExit(2)\n",
        encoding="utf-8",
    )
    script.chmod(script.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def _read_calls(calls_log: Path) -> list[list[str]]:
    if not calls_log.is_file():
        return []
    return [json.loads(line) for line in calls_log.read_text(encoding="utf-8").splitlines() if line.strip()]


def test_library_get_updates_invokes_compat_and_shows_available_version(tmp_path: Path) -> None:
    """Get updates invokes --check-msstore-updates, renders update rows, and Update all continues past failures."""
    fake_bin = tmp_path / "fake-bin"
    calls_log = tmp_path / "compat-calls.jsonl"
    data_home = tmp_path / "xdg-data"
    config_home = tmp_path / "xdg-config"
    cache_home = tmp_path / "xdg-cache"
    _seed_installed_apps(data_home)
    _install_fake_compat(fake_bin, calls_log)

    binary = cargo_target.debug() / "neodesk-store"
    path_env = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '/usr/bin')}"
    with shell_driver.running(
        tmp_path,
        command=[str(binary), "--msstore-app"],
        ready_line="\0never\0",
        wait=False,
        sway_config="output HEADLESS-1 resolution 1280x800 scale 1\n",
        extra_env={
            "PATH": path_env,
            "XDG_DATA_HOME": str(data_home),
            "XDG_CONFIG_HOME": str(config_home),
            "XDG_CACHE_HOME": str(cache_home),
            "XDG_DATA_DIRS": "/usr/share",
        },
    ) as shell:
        assert wait_for(lambda: bool(shell.showing("Library", "button")), timeout=15.0), (
            f"Microsoft Store Library button never appeared: {shell.output()[-1500:]}"
        )
        assert shell.act("Library", "button")
        assert wait_for(lambda: bool(shell.showing("Get updates", "button")), timeout=10.0), (
            f"Get updates button never appeared: {shell.tree()}"
        )
        assert shell.act("Get updates", "button")

        assert wait_for(lambda: ["--check-msstore-updates", "--json"] in _read_calls(calls_log), timeout=10.0), (
            f"Clicking Get updates did not invoke --check-msstore-updates --json: {_read_calls(calls_log)}"
        )
        assert wait_for(lambda: bool(shell.showing("Updates available")), timeout=10.0), (
            f"Updates available section never rendered: {shell.tree()}"
        )
        assert wait_for(lambda: bool(shell.showing("3.0.18 → 3.0.23")), timeout=10.0), (
            f"Updated version row '3.0.18 → 3.0.23' never rendered: {shell.tree()}"
        )
        assert shell.showing("Update all", "button"), "Update all button missing after update check"

        # Clicking Update all must continue to VLC even after AlphaApp fails, and report AlphaApp's failure.
        assert shell.act("Update all", "button")
        assert wait_for(
            lambda: (
                ["--install-msstore", "9ALPHA000001"] in _read_calls(calls_log)
                and ["--install-msstore", "XPDM1ZW6815MQM"] in _read_calls(calls_log)
            ),
            timeout=15.0,
        ), f"Update all stopped after the first failure: {_read_calls(calls_log)}"
        assert wait_for(
            lambda: any(
                "AlphaApp" in str(n.get("name", "")) and "Could not update" in str(n.get("name", ""))
                for n in shell.tree()
                if n.get("showing")
            ),
            timeout=10.0,
        ), f"Update all did not report failed app at end: {shell.tree()}"
