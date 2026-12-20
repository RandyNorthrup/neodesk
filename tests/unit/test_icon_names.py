# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Every icon NeoDesk names exists in the icon themes every GTK install has (Adwaita, hicolor).

User themes inherit from these, so a name missing here shows as a broken image for many users.
"""

import re
from pathlib import Path

ROOTS = (
    Path(__file__).parents[2] / "src" / "neodesk",
    Path(__file__).parents[2] / "crates" / "neodesk-shell" / "src",
    Path(__file__).parents[2] / "crates" / "neodesk-bar" / "src",
)
ICON_ROOTS = (Path("/usr/share/icons/Adwaita"), Path("/usr/share/icons/hicolor"))
NAME = re.compile(r'"([a-z][a-z0-9-]*-symbolic)"|ThemedIcon\.new\("([a-z][a-z0-9-]*)"\)|icon_name="([a-z][a-z0-9-]*)"')


def used_names() -> set[str]:
    found = set()
    for root in ROOTS:
        for path in root.rglob("*"):
            if path.suffix in {".py", ".rs"}:
                for match in NAME.finditer(path.read_text(encoding="utf-8")):
                    found.add(next(g for g in match.groups() if g))
    return found


def installed_names() -> set[str]:
    return {p.stem for root in ICON_ROOTS for p in root.rglob("*") if p.suffix in {".svg", ".png"}}


def test_every_named_icon_is_installed_everywhere() -> None:
    names = used_names()
    assert len(names) > 20, "the scan must find the icons NeoDesk uses"
    assert sorted(names - installed_names()) == []
