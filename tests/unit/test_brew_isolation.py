# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Two-account privilege isolation invariants for the shared Homebrew prefix (#186, PR #193)."""

from __future__ import annotations

import re
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def test_polkit_limits_brew_init_strictly_to_wheel_administrators() -> None:
    rules = (ROOT / "data/polkit/50-neodesk-trusted.rules").read_text(encoding="utf-8")
    assert "brew-init" in rules
    wheel_idx = rules.index('if (subject.isInGroup("wheel"))')
    # `brew-init` must never be authorized outside the `subject.isInGroup("wheel")` block.
    assert "brew-init" not in rules[:wheel_idx]
    assert "brew-init" in rules[wheel_idx:]
    # `brew-reconcile` is root-only (triggered by systemd) and must not be exposed to Polkit.
    assert "brew-reconcile" not in rules


def test_package_install_and_reconcile_unit_reclaim_homebrew_to_root_wheel() -> None:
    install_script = (ROOT / "packaging/arch/neodesk.install").read_text(encoding="utf-8")
    assert "chown -R root:wheel -- /home/linuxbrew/.linuxbrew" in install_script
    assert "setfacl -R -b -- /home/linuxbrew/.linuxbrew" in install_script
    assert "setfacl -R -m g:wheel:rwX,o::r-X -- /home/linuxbrew/.linuxbrew" in install_script
    assert "neodesk-brew-reconcile.path" in install_script

    tmpfiles = (ROOT / "data/os/tmpfiles/neodesk-brew.conf").read_text(encoding="utf-8")
    assert "d /home/linuxbrew/.linuxbrew 2775 root wheel -" in tmpfiles
    assert "d:g:wheel:rwx,g:wheel:rwx,d:o::r-x,o::r-x" in tmpfiles
    assert "linuxbrew:" not in tmpfiles

    path_unit = (ROOT / "data/systemd/neodesk-brew-reconcile.path").read_text(encoding="utf-8")
    assert "PathModified=/etc/group" in path_unit
    assert "Unit=neodesk-brew-reconcile.service" in path_unit

    svc_unit = (ROOT / "data/systemd/neodesk-brew-reconcile.service").read_text(encoding="utf-8")
    assert "ConditionPathIsDirectory=/home/linuxbrew/.linuxbrew" in svc_unit
    assert "ExecStart=/usr/lib/neodesk/neodesk-helper brew-reconcile" in svc_unit


def test_brew_bootstrapper_rejects_non_wheel_before_pkexec() -> None:
    shim = (ROOT / "data/os/bin/brew").read_text(encoding="utf-8")
    assert "grep -qx 'wheel'" in shim
    assert shim.index("grep -qx 'wheel'") < shim.index("pkexec /usr/lib/neodesk/neodesk-helper brew-init")


def test_profile_completion_sourcing_rejects_world_writable_and_non_admin_files() -> None:
    profile = (ROOT / "data/os/profile.d/neodesk-brew.sh").read_text(encoding="utf-8")
    # Valid POSIX sh / Bash syntax.
    bash = shutil.which("bash") or "/usr/bin/bash"
    subprocess.run([bash, "-n", str(ROOT / "data/os/profile.d/neodesk-brew.sh")], check=True)  # noqa: S603
    # Must guard directory & file modes against world-writable bits (`*[2367]`) and verify owner/wheel.
    assert re.search(r"\*\[2367\]", profile)
    assert "grep -qx 'wheel'" in profile
    assert '[ ! -L "/home/linuxbrew/.linuxbrew/etc/bash_completion.d" ]' in profile
