# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The icon theme has a picture for every icon name NeoDesk's programs use, and the picture fits the name (#162).

The names are read from the programs' sources and looked up in the installed theme (packaging/win11-icons). The
theme's own pictures for a few of them show something else, such as another company's logo; the package replaces
these, and the test compares them with what they are replaced with.
"""

import re
from pathlib import Path

import pytest

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
THEMES = Path("/usr/share/icons")
NAME = re.compile(r'"([a-z0-9]+(?:-[a-z0-9]+)*-symbolic)"')
OWN = "explorer-"  # File Explorer brings these itself (test_files_icons.py)
REPLACED = {
    "emblem-system-symbolic": "apps/symbolic/application-x-executable-symbolic.svg",
    "dialog-password-symbolic": "actions/symbolic/system-lock-screen-symbolic.svg",
    "applications-utilities-symbolic": "actions/16/tools.svg",
    "preferences-desktop-keyboard-shortcuts-symbolic": "devices/symbolic/input-keyboard-symbolic.svg",
}


def test_the_theme_has_every_icon_the_programs_name() -> None:
    gi = pytest.importorskip("gi")
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk  # noqa: PLC0415 - only this test needs GTK

    if not (THEMES / "Win11-dark").is_dir():
        pytest.skip("the icon theme is not installed")
    names: dict[str, str] = {}
    for source in sorted(ROOT.glob("crates/*/src/**/*.rs")):
        for name in NAME.findall(source.read_text(encoding="utf-8")):
            names.setdefault(name, str(source.relative_to(ROOT)))
    assert "window-close-symbolic" in names, "the search finds the names"
    theme = Gtk.IconTheme.new()
    theme.set_theme_name("Win11-dark")
    missing = {n: where for n, where in names.items() if not n.startswith(OWN) and not theme.has_icon(n)}
    assert not missing, missing


@pytest.mark.parametrize("theme", ["Win11", "Win11-dark"])
@pytest.mark.parametrize("name", [*REPLACED, "document-open-recent-symbolic"])
def test_a_misleading_picture_is_replaced_in_every_size(theme: str, name: str) -> None:
    folder = THEMES / theme
    if not folder.is_dir():
        pytest.skip("the icon theme is not installed")
    # Win11-dark links some of its folders to Win11, whose copies are in Win11's color
    own = [path for path in folder.glob(f"*/*/{name}.svg") if path.resolve().is_relative_to(folder)]
    pictures = {path.read_bytes() for path in own}
    assert len(pictures) == 1, f"{len(pictures)} different pictures"
    if name in REPLACED:
        assert pictures == {(folder / REPLACED[name]).read_bytes()}
    else:
        assert b"M2 2h1v3h3v1H2z" in pictures.pop(), "the arrow of the history clock"
