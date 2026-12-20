# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Each translated file's sources really are what its header says: there, at the pinned commit, under that licence.

``tests/explorer_provenance.py`` checks the headers against the licences' rules; this checks the headers against
the upstreams themselves (fetched read-only by ``tests/reference.py``), so a file cannot pass by naming the wrong
licence for its source.
"""

import re
from pathlib import Path

import pytest

from tests import explorer_provenance as provenance
from tests import reference

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
MPL_MARK = "SPDX-License-Identifier: MPL-2.0"
HEADER_LINES = 12  # a source's licence is stated in its first lines
COLLATION = "src/native/libs/System.Globalization.Native/pal_collation.c"
TABLES = ("g_HiraganaWithoutVoicedSoundMarkChars", "g_HalfFullLowerChars", "g_HalfFullHigherChars")
RUST_TABLES = ("HIRAGANA_WITHOUT_VOICED_SOUND_MARK", "HALF_FULL_LOWER", "HALF_FULL_HIGHER")
HEX = re.compile(r"0x[0-9a-fA-F]+")


def licence_of(source: Path) -> str:
    """The licence a source file states at its top: MPL-2.0 if it says so, else MIT (Files treats none as MIT)."""
    head = "\n".join(source.read_text(encoding="utf-8-sig", errors="replace").splitlines()[:HEADER_LINES])
    return provenance.MPL if MPL_MARK in head else provenance.MIT


def test_the_pinned_revisions_are_the_fetched_ones() -> None:
    for repository, (revision, _) in provenance.UPSTREAMS.items():
        assert reference.UPSTREAMS[repository].short == revision, repository


def test_every_source_exists_upstream_with_the_licence_its_line_names() -> None:
    headers = [provenance.read_header(ROOT, path) for path in provenance.rust_files(ROOT)]
    sources = [(header.path, source) for header in headers for source in header.sources]
    assert len(sources) > 10, "there are translations"
    wrong = []
    for path, source in sources:
        upstream = reference.UPSTREAMS[source.upstream]
        folder = reference.ensure(upstream)
        target = folder / source.path
        if not target.is_file():
            wrong.append(f"{path}: {source.path} is not in {source.upstream} at {upstream.short}")
        elif (found := licence_of(target)) != source.licence:
            wrong.append(f"{path}: {source.path} is {found}, not {source.licence}")
    assert wrong == []


def c_table(text: str, name: str) -> list[int]:
    body = text.split(f"{name}[] = {{", 1)[1].split("};", 1)[0]
    return [int(value, 16) for value in HEX.findall(re.sub(r"//[^\n]*", "", body))]


def test_the_collation_tables_are_dotnets() -> None:
    """``dotnet_collation.rs`` holds .NET's three tables value for value, in .NET's order."""
    c = (reference.ensure(reference.DOTNET_RUNTIME) / COLLATION).read_text(encoding="utf-8")
    rust = (ROOT / "crates/neodesk-explorer-core/src/dotnet_collation.rs").read_text(encoding="utf-8")
    for c_name, rust_name in zip(TABLES, RUST_TABLES, strict=True):
        expected = c_table(c, c_name)
        body = rust.split(f"const {rust_name}: [u16; ", 1)[1].split("];", 1)[0]
        got = [int(value, 16) for value in HEX.findall(re.sub(r"//[^\n]*", "", body.split("= [", 1)[1]))]
        assert got == expected, rust_name
        assert len(expected) > 50, c_name
