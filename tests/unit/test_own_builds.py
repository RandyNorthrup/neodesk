# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Arch packages that NeoDesk builds itself (issue #366): every part knows the same ones, and Arch's always win."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from types import ModuleType

import pytest

ROOT = Path(__file__).parents[2]


def _behind() -> ModuleType:
    spec = importlib.util.spec_from_file_location("own_builds_behind", ROOT / "packaging/repo/own_builds_behind.py")
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _names(path: str, pattern: str) -> set[str]:
    found = re.search(pattern, (ROOT / path).read_text(encoding="utf-8"))
    assert found is not None, f"{path} has no list of own builds"
    return set(re.findall(r"[\w-]+", found.group(1)))


def test_every_part_knows_the_same_own_builds() -> None:
    wanted = set(_behind().OWN_BUILDS)
    assert _names("crates/neodesk-helper/src/own_builds.rs", r"OWN_BUILDS: \[&str; \d+\] = \[(.*)\];") == wanted
    assert _names("packaging/iso/build-iso.sh", r"own_builds=\((.*)\)") == wanted
    assert _names("packaging/iso/stage-signed-repo.sh", r"own_builds = \{(.*)\}") == wanted
    for name in wanted:
        assert (ROOT / "packaging" / name / "PKGBUILD").is_file()


def test_archs_repositories_come_first() -> None:
    """In another order, pacman would hold a system at NeoDesk's build after Arch has a newer one."""
    config = (ROOT / "packaging/iso/pacman.conf").read_text(encoding="utf-8")
    repositories = re.findall(r"^\[(\w+)\]$", config, re.MULTILINE)
    assert repositories == ["options", "core", "extra", "multilib", "neodesk"]


def test_a_new_version_in_arch_is_noticed(monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]) -> None:
    behind = _behind()
    ours = behind.made_from((ROOT / "packaging/gtk4/PKGBUILD").read_text(encoding="utf-8"))
    epoch, version, release = re.split("[:-]", ours)
    answer = {"epoch": int(epoch), "pkgver": version, "pkgrel": release}

    monkeypatch.setattr(behind, "ask_arch", lambda _name: json.dumps(answer))
    behind.main()
    assert capsys.readouterr().out == ""

    monkeypatch.setattr(behind, "ask_arch", lambda _name: json.dumps(answer | {"pkgrel": f"{int(release) + 1}"}))
    behind.main()
    assert capsys.readouterr().out.startswith(f"gtk4: Arch has {epoch}:{version}-{int(release) + 1}, ")
