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


def test_package_install_only_enrolls_wheel_admins_and_revokes_non_admins() -> None:
    install_script = (ROOT / "packaging/arch/neodesk.install").read_text(encoding="utf-8")
    assert "getent group wheel" in install_script
    assert 'gpasswd -d "$_m" linuxbrew' in install_script
    assert 'setfacl -R -x "u:${_m},d:u:${_m}" /home/linuxbrew/.linuxbrew' in install_script
    # Every `usermod -aG linuxbrew` must occur after checking `wheel` membership.
    assert install_script.index("getent group wheel") < install_script.index("usermod -aG linuxbrew")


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
