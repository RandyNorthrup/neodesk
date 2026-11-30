"""File Explorer's provenance: which upstream file each Rust file translates, and under which licence.

File Explorer (``crates/neodesk-explorer`` and ``crates/neodesk-explorer-core``) translates files-community/Files,
whose files are MIT or MPL-2.0 each (docs/native/files-port.md, "Licensing and attribution"). Every Rust file in
the two crates starts with a header::

    // SPDX-License-Identifier: MPL-2.0
    // Copyright (c) Files Community
    // Copyright (c) 2026 Randy Northrup
    //
    // This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was
    // not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.
    //
    // Translated from files-community/Files 802ee68: src/Files.App/Data/Enums/SortOption.cs (MPL-2.0)

and the rules are those of the licences: a file translating any MPL-2.0 source is MPL-2.0 as a whole and carries
the MPL notice (Exhibit A); every translated file keeps its upstream's copyright line; NeoDesk's own files (no
"Translated from" line) are MIT, so MPL-derived code is never mixed into them; a crate holding an MPL-2.0 file is
licensed "MIT AND MPL-2.0". ``PROVENANCE.toml`` (in ``crates/neodesk-explorer``) is the table of all of it,
generated from the headers. Whether each source really has the licence its line names is checked against the
upstream at its pinned commit by ``tests/integration/test_explorer_provenance.py``.

Run ``python tests/explorer_provenance.py`` to check (exit 1 naming each wrong file), ``--write`` to regenerate
the table.
"""

import argparse
import json
import re
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATES = ("crates/neodesk-explorer", "crates/neodesk-explorer-core")
TABLE = "crates/neodesk-explorer/PROVENANCE.toml"
MIT, MPL = "MIT", "MPL-2.0"
LICENCES = (MIT, MPL)
BOTH = f"{MIT} AND {MPL}"
OWN_COPYRIGHT = "Copyright (c) 2026 Randy Northrup"
# Each upstream a file may be translated from: its pinned revision (as headers abbreviate it) and the copyright
# line its licence requires the translation to keep.
UPSTREAMS = {
    "files-community/Files": ("802ee68", "Copyright (c) Files Community"),
    "omar/ByteSize": ("28f1bd5", "Copyright (c) 2013-2022 Omar Khudeira"),
    "dotnet/runtime": ("6aa72da", "Copyright (c) .NET Foundation and Contributors"),
    "CommunityToolkit/Windows": ("a784bad", "Copyright (c) .NET Foundation and Contributors"),
}
# Upstream files that are themselves derived from third-party code (Files' .github/NOTICE.md): a translation of
# one keeps that copyright line too.
THIRD_PARTY = {
    ("files-community/Files", "src/Files.App/Helpers/NaturalStringComparer.cs"): "Copyright (c) 2018 Mohammad Babayi",
}
EXHIBIT_A = (
    "This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was"
    " not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/."
)
SPDX = re.compile(r"// SPDX-License-Identifier: (?P<licence>\S+)")
COPYRIGHT = re.compile(r"// (?P<line>Copyright \(c\) .+)")
TRANSLATED = re.compile(
    r"// Translated from (?P<upstream>[\w.-]+/[\w.-]+) (?P<revision>[0-9a-f]{7}): (?P<path>\S+) \((?P<licence>[^)]+)\)"
)
HEADER_PREFIX = "//"
DOC_PREFIXES = ("//!", "///")
ICONS = "crates/neodesk-explorer/icons"
# The text face File Explorer ships (decision Q5), as its release has it: unchanged, under the SIL Open Font Licence,
# whose text goes with the faces and into NOTICE.md (a Reserved Font Name: the faces keep their name).
FONTS = "crates/neodesk-explorer/fonts"
FONT_LICENCE, FONT_LICENCE_FILE = "OFL-1.1", "OFL.txt"
FONT_UPSTREAM, FONT_REVISION, FONT_RELEASE = "microsoft/Selawik", "b65ff9c", "Selawik_Release.zip"
NOTICE = "crates/neodesk-explorer/NOTICE.md"
FONT_NOTICE = "## Selawik"
TOML_HEADER = (
    "# File Explorer's provenance: each Rust file, its licence and the upstream files it translates; each picture\n"
    "# and font.\n"
    "# Generated from the files' headers by tests/explorer_provenance.py (run it with --write); do not edit.\n"
)


@dataclass(frozen=True)
class Source:
    """One upstream file a Rust file translates."""

    upstream: str
    revision: str
    path: str
    licence: str


@dataclass
class Header:
    """What a Rust file's header says about it."""

    path: str  # relative to the repository
    licence: str | None = None
    copyrights: list[str] = field(default_factory=list)
    sources: list[Source] = field(default_factory=list)
    text: str = ""  # the header's comment text, joined into one paragraph per blank comment line


def read_header(root: Path, path: Path) -> Header:
    """The header of ``path``: the plain ``//`` comment lines it starts with."""
    header = Header(str(path.relative_to(root)))
    lines = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.startswith(HEADER_PREFIX) or line.startswith(DOC_PREFIXES):
            break
        lines.append(line)
        if (spdx := SPDX.fullmatch(line)) is not None and header.licence is None:
            header.licence = spdx["licence"]
        elif (copyright_ := COPYRIGHT.fullmatch(line)) is not None:
            header.copyrights.append(copyright_["line"])
        elif (source := TRANSLATED.fullmatch(line)) is not None:
            header.sources.append(Source(source["upstream"], source["revision"], source["path"], source["licence"]))
    header.text = " ".join(line.removeprefix(HEADER_PREFIX).strip() for line in lines)
    return header


def rust_files(root: Path) -> list[Path]:
    """Every Rust file of the two crates, in a fixed order."""
    return sorted(path for crate in CRATES for path in (root / crate).rglob("*.rs") if "target" not in path.parts)


def problems_of(header: Header) -> list[str]:
    """Why ``header`` breaks the licence rules (empty when it keeps them)."""
    name = header.path
    if header.licence is None:
        return [f"{name}: no SPDX-License-Identifier line at the top"]
    if header.licence not in LICENCES:
        return [f"{name}: licence {header.licence} is neither {MIT} nor {MPL}"]
    found = []
    mpl_sources = [source.path for source in header.sources if source.licence == MPL]
    if mpl_sources and header.licence != MPL:
        found.append(f"{name}: translates the MPL-2.0 file {mpl_sources[0]} but is marked {header.licence}")
    if header.licence == MPL and not mpl_sources:
        found.append(f"{name}: marked {MPL} but translates no MPL-2.0 file (NeoDesk's own code is {MIT})")
    if header.licence == MPL and EXHIBIT_A not in header.text:
        found.append(f"{name}: MPL-2.0 without the MPL notice (Exhibit A)")
    if not header.sources and OWN_COPYRIGHT not in header.copyrights:
        found.append(f"{name}: NeoDesk's own file without the line {OWN_COPYRIGHT!r}")
    for source in header.sources:
        found += _source_problems(name, source, header.copyrights)
    return found


def _source_problems(name: str, source: Source, copyrights: list[str]) -> list[str]:
    """Why one "Translated from" line of file ``name`` breaks the rules."""
    found = []
    if source.licence not in LICENCES:
        found.append(f"{name}: source {source.path} has licence {source.licence}, neither {MIT} nor {MPL}")
    if source.upstream not in UPSTREAMS:
        return [*found, f"{name}: source {source.path} comes from {source.upstream}, which is not a known upstream"]
    revision, required = UPSTREAMS[source.upstream]
    if source.revision != revision:
        found.append(f"{name}: source {source.path} at {source.revision}, not the pinned {revision}")
    if required not in copyrights:
        found.append(f"{name}: translates {source.upstream} without the line {required!r}")
    third_party = THIRD_PARTY.get((source.upstream, source.path))
    if third_party is not None and third_party not in copyrights:
        found.append(f"{name}: translates {source.path} without its third-party line {third_party!r}")
    return found


def crate_problems(root: Path, headers: list[Header]) -> list[str]:
    """A crate holding an MPL-2.0 file is licensed "MIT AND MPL-2.0"; one without is "MIT"."""
    found = []
    for crate in CRATES:
        manifest = tomllib.loads((root / crate / "Cargo.toml").read_text(encoding="utf-8"))
        declared = manifest["package"].get("license")
        mpl = any(header.path.startswith(crate + "/") and header.licence == MPL for header in headers)
        expected = BOTH if mpl else MIT
        if declared != expected:
            found.append(f"{crate}/Cargo.toml: license is {declared!r}, its files make it {expected!r}")
    return found


def _quote(text: str) -> str:
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def render(headers: list[Header]) -> str:
    """The provenance table for ``headers``."""
    out = [TOML_HEADER]
    for header in headers:
        out.append(f"\n[[file]]\npath = {_quote(header.path)}\nlicence = {_quote(header.licence or '')}\n")
        out.extend(
            f"[[file.source]]\nupstream = {_quote(source.upstream)}\nrevision = {_quote(source.revision)}\n"
            f"path = {_quote(source.path)}\nlicence = {_quote(source.licence)}\n"
            for source in header.sources
        )
    return "".join(out)


def render_pictures(root: Path) -> str:
    """The pictures copied from Files (``icons/index.json``): no notice is given for each, its repository's is MIT."""
    index = root / ICONS / "index.json"
    if not index.is_file():
        return ""
    upstream = "files-community/Files"
    return "".join(
        f"\n[[picture]]\npath = {_quote(f'{ICONS}/{path}')}\nlicence = {_quote(entry['licence'])}\n"
        f"upstream = {_quote(upstream)}\nrevision = {_quote(UPSTREAMS[upstream][0])}\n"
        f"source = {_quote(entry['source'])}\n"
        'notice = "LICENSE-MIT of the repository; none is given for the picture itself"\n'
        for path, entry in json.loads(index.read_text(encoding="utf-8")).get("pictures", {}).items()
    )


def fonts(root: Path) -> list[Path]:
    """The font files File Explorer ships."""
    folder = root / FONTS
    return sorted(folder.glob("*.ttf")) if folder.is_dir() else []


def font_problems(root: Path) -> list[str]:
    """A shipped face needs its licence beside it and its notice in NOTICE.md (the OFL's condition 2)."""
    if not fonts(root):
        return []
    found = []
    licence = root / FONTS / FONT_LICENCE_FILE
    if not licence.is_file() or "SIL OPEN FONT LICENSE Version 1.1" not in licence.read_text(encoding="utf-8"):
        found.append(f"{FONTS}: the faces are shipped without the SIL Open Font License in {FONT_LICENCE_FILE}")
    notice = (root / NOTICE).read_text(encoding="utf-8")
    licence_text = licence.read_text(encoding="utf-8").strip() if licence.is_file() else "\0"
    if FONT_NOTICE not in notice or licence_text not in notice:
        found.append(f"{NOTICE}: no {FONT_NOTICE!r} section with the faces' licence")
    return found


def render_fonts(root: Path) -> str:
    """The faces File Explorer ships, each with its upstream release and licence."""
    return "".join(
        f"\n[[font]]\npath = {_quote(font.relative_to(root).as_posix())}\nlicence = {_quote(FONT_LICENCE)}\n"
        f"upstream = {_quote(FONT_UPSTREAM)}\nrevision = {_quote(FONT_REVISION)}\n"
        f"source = {_quote(f'{FONT_RELEASE}: {font.name}')}\n"
        f"notice = {_quote(f'{FONTS}/{FONT_LICENCE_FILE} and NOTICE.md')}\n"
        for font in fonts(root)
    )


def check(root: Path) -> tuple[list[str], str]:
    """Every problem in ``root``'s two crates, and the table their headers make."""
    headers = [read_header(root, path) for path in rust_files(root)]
    found = [problem for header in headers for problem in problems_of(header)]
    found += crate_problems(root, headers)
    found += font_problems(root)
    table = render(headers) + render_pictures(root) + render_fonts(root)
    current = root / TABLE
    if not current.is_file() or current.read_text(encoding="utf-8") != table:
        found.append(f"{TABLE} does not match the headers: run python tests/explorer_provenance.py --write")
    return found, table


def main(argv: list[str]) -> int:
    """Check the provenance (or regenerate the table with --write); exit 1 naming each problem."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--write", action="store_true", help="regenerate PROVENANCE.toml from the headers")
    parser.add_argument("--root", type=Path, default=ROOT, help="the repository (default: this one)")
    args = parser.parse_args(argv)
    found, table = check(args.root)
    if args.write:
        (args.root / TABLE).write_text(table, encoding="utf-8")
        found = [problem for problem in found if not problem.startswith(TABLE)]
    for problem in found:
        print(problem, file=sys.stderr)  # noqa: T201 - the check's report
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
