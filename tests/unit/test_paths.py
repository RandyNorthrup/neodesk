# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-CONFIG-3: every path derives from XDG variables; no literal home paths in the package."""

import os
import re
import stat
from pathlib import Path

import pytest

from tests.neodesk import paths

CRATES = Path(__file__).resolve().parents[2] / "crates"


def test_defaults_follow_the_xdg_spec() -> None:
    dirs = paths.resolve({"HOME": "/h", "XDG_RUNTIME_DIR": "/run/user/7"})
    assert dirs.config_file == Path("/h/.config/neodesk/config.toml")
    assert dirs.cache_dir == Path("/h/.cache/neodesk")
    assert dirs.state_dir == Path("/h/.local/state/neodesk")
    assert dirs.applications_dir == Path("/h/.local/share/applications")
    assert dirs.socket("warm") == Path("/run/user/7/neodesk-warm.sock")


def test_absolute_overrides_are_used_and_relative_ones_ignored() -> None:
    dirs = paths.resolve({"HOME": "/h", "XDG_CONFIG_HOME": "/cfg", "XDG_CACHE_HOME": "relative/cache"})
    assert dirs.config_file == Path("/cfg/neodesk/config.toml")
    assert dirs.cache_dir == Path("/h/.cache/neodesk")


def test_missing_runtime_dir_is_an_error_not_a_shared_fallback() -> None:
    dirs = paths.resolve({"HOME": "/h"})
    with pytest.raises(paths.RuntimeDirMissingError):
        dirs.socket("warm")


def test_home_must_be_absolute() -> None:
    with pytest.raises(RuntimeError, match="HOME"):
        paths.resolve({"HOME": "relative"})


def test_package_contains_no_literal_home_paths() -> None:
    sources = sorted(p for p in CRATES.glob("*/src/**/*.rs"))
    assert sources, "the scan must look at real Rust source files"
    # Hard-coded user home folders in production code (inline `#[cfg(test)]` modules may use synthetic `/home/u`
    # fixtures, and `/home/linuxbrew` is Homebrew's fixed upstream Linux bottle prefix, not a user home directory).
    pattern = re.compile(r"""["']/home/(?!linuxbrew(?:/|["']))\w""")
    offenders = [str(p) for p in sources if pattern.search(p.read_text(encoding="utf-8").split("#[cfg(test)]", 1)[0])]
    assert offenders == []


def test_atomic_writes_keep_the_mode_and_write_through_symlinks(tmp_path: Path) -> None:
    real = tmp_path / "dotfiles" / "kitty.conf"
    real.parent.mkdir()
    real.write_text("old", encoding="utf-8")
    real.chmod(0o640)
    link = tmp_path / "config" / "kitty.conf"
    link.parent.mkdir()
    link.symlink_to(real)
    paths.write_atomic(link, "new")
    assert link.is_symlink(), "the link stays (a dotfile manager's link is not replaced)"
    assert real.read_text(encoding="utf-8") == "new"
    assert stat.S_IMODE(real.stat().st_mode) == 0o640, "the file keeps its mode"
    created = tmp_path / "fresh" / "a.toml"
    paths.write_atomic(created, "x")
    assert stat.S_IMODE(created.stat().st_mode) == 0o644 & ~_umask()
    assert [p.name for p in created.parent.iterdir()] == ["a.toml"], "no temporary file is left"


def _umask() -> int:
    current = os.umask(0)
    os.umask(current)
    return current
