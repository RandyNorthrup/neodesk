# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's words are Files' words (crates/neodesk-explorer/src/strings.rs against Resources.resw).

Every string File Explorer shows names the resource of Files' English string table it comes from (``// resw: Key``);
this test reads that table at the pinned commit and requires each value to be exactly Files' value. A string File
Explorer adds (``// explorer:``) must say why, and none may carry Files' name (the branding rule).
"""

import re
import xml.etree.ElementTree as ET
from pathlib import Path

import pytest

from tests import reference
from tests.explorer_branding import branding_violations

ROOT = Path(__file__).resolve().parents[2]
STRINGS = ROOT / "crates" / "neodesk-explorer" / "src" / "strings.rs"
RESW = "src/Files.App/Strings/en-US/Resources.resw"
LINE = re.compile(r'^pub const (\w+): &str = "((?:[^"\\]|\\.)*)"; // (resw|explorer): ?(.*)$')


def _declared() -> list[tuple[str, str, str, str]]:
    # rustfmt puts a long string on the line after its name: join each declaration onto one line first
    text = re.sub(r"&str =\n\s+", "&str = ", STRINGS.read_text(encoding="utf-8"))
    found = []
    for line in text.splitlines():
        if line.startswith("pub const"):
            match = LINE.match(line)
            assert match, f"a string without its source: {line}"
            name, value, kind, source = match.groups()
            found.append((name, value.replace('\\"', '"'), kind, source.strip()))
    return found


def _resw() -> dict[str, str]:
    tree = ET.parse(reference.ensure(reference.FILES) / RESW)  # noqa: S314 - the pinned upstream file
    return {
        data.attrib["name"]: (data.findtext("value") or "")
        for data in tree.getroot().iter("data")
        if "name" in data.attrib
    }


def test_every_string_is_files_own_or_says_why_not() -> None:
    try:
        table = _resw()
    except reference.UpstreamUnavailableError as err:  # pragma: no cover - offline
        pytest.fail(f"Files' string table could not be fetched: {err}")
    declared = _declared()
    assert len(declared) > 100, "the table was not read"
    mismatched = [
        (name, value, table.get(source))
        for name, value, kind, source in declared
        if kind == "resw" and table.get(source) != value
    ]
    assert mismatched == []
    unexplained = [name for name, _, kind, why in declared if kind == "explorer" and len(why) < 10]
    assert unexplained == []
    assert [v for _, v, _, _ in declared if branding_violations(v)] == []
