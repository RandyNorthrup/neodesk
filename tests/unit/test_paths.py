"""AC-CONFIG-3: every path derives from XDG variables; no literal home paths in the package."""

import re
from pathlib import Path

import pytest

from neodesk import paths

SRC = Path(__file__).resolve().parents[2] / "src" / "neodesk"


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
    sources = sorted(SRC.rglob("*.py"))
    assert sources, "the scan must look at real files"
    # Hard-coded home folders and ad-hoc ~ expansion; "~/..." placeholder hints shown to the user are fine.
    pattern = re.compile(r"""["']/home/\w|expanduser\(""")
    offenders = [str(p) for p in sources if pattern.search(p.read_text(encoding="utf-8"))]
    assert offenders == []
