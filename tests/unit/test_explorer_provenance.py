"""File Explorer's translated files keep their licences: the header rules, the table, the installed texts."""

import shutil
import subprocess
from pathlib import Path

import pytest

from tests import explorer_provenance as provenance

ROOT = Path(__file__).parents[2]
MIT_HEADER = "// SPDX-License-Identifier: MIT\n// Copyright (c) Files Community\n// Copyright (c) 2026 Randy Northrup\n"
MPL_NOTICE = (
    "//\n// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL"
    " was\n// not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.\n"
)
MPL_SOURCE = "// Translated from files-community/Files 802ee68: src/Files.App/Data/Enums/SortOption.cs (MPL-2.0)\n"
MIT_SOURCE = "// Translated from files-community/Files 802ee68: src/Files.App/Helpers/PathNormalization.cs (MIT)\n"
OWN = "// SPDX-License-Identifier: MIT\n// Copyright (c) 2026 Randy Northrup\n\n//! Own code.\n"
LICENCE_TEXTS = ("LICENSE", "LICENSE-MIT", "LICENSE-MPL", "NOTICE.md")


def make_tree(root: Path, files: dict[str, str], *, core_licence: str = "MIT") -> Path:
    """A repository holding the two crates with ``files`` (relative to crates/neodesk-explorer-core/src)."""
    for crate, licence in (("neodesk-explorer", "MIT"), ("neodesk-explorer-core", core_licence)):
        (root / "crates" / crate / "src").mkdir(parents=True)
        (root / "crates" / crate / "Cargo.toml").write_text(
            f'[package]\nname = "{crate}"\nlicense = "{licence}"\n', encoding="utf-8"
        )
    (root / "crates/neodesk-explorer/src/lib.rs").write_text(OWN, encoding="utf-8")
    for name, text in files.items():
        (root / "crates/neodesk-explorer-core/src" / name).write_text(text + "\n//! Docs.\n", encoding="utf-8")
    return root


def problems(root: Path, *, write: bool = True) -> list[str]:
    if write:
        _, table = provenance.check(root)
        (root / provenance.TABLE).write_text(table, encoding="utf-8")
    found, _ = provenance.check(root)
    return found


def test_the_repository_keeps_the_rules_and_its_table_is_current() -> None:
    found, table = provenance.check(ROOT)
    assert found == []
    assert '[[file.source]]\nupstream = "files-community/Files"' in table
    assert 'licence = "MPL-2.0"' in table, "the MPL-2.0 translations are listed"


def test_correct_headers_pass(tmp_path: Path) -> None:
    tree = make_tree(
        tmp_path,
        {
            "options.rs": MIT_HEADER.replace("MIT", "MPL-2.0", 1) + MPL_NOTICE + "//\n" + MPL_SOURCE,
            "grouping.rs": MIT_HEADER + "//\n" + MIT_SOURCE,
            "lib.rs": OWN,
        },
        core_licence="MIT AND MPL-2.0",
    )
    assert problems(tree) == []


def test_an_mpl_translation_marked_mit_fails_naming_the_file(tmp_path: Path) -> None:
    tree = make_tree(tmp_path, {"options.rs": MIT_HEADER + MPL_NOTICE + "//\n" + MPL_SOURCE, "lib.rs": OWN})
    found = problems(tree)
    assert (
        "crates/neodesk-explorer-core/src/options.rs: translates the MPL-2.0 file"
        " src/Files.App/Data/Enums/SortOption.cs but is marked MIT"
    ) in found


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("//! No header at all.\n", "no SPDX-License-Identifier line at the top"),
        ("// SPDX-License-Identifier: GPL-3.0\n" + MIT_SOURCE, "licence GPL-3.0 is neither MIT nor MPL-2.0"),
        (MIT_HEADER.replace("MIT", "MPL-2.0", 1) + "//\n" + MPL_SOURCE, "MPL-2.0 without the MPL notice (Exhibit A)"),
        (MIT_HEADER.replace("MIT", "MPL-2.0", 1) + MPL_NOTICE + MIT_SOURCE, "marked MPL-2.0 but translates no MPL-2.0"),
        ("// SPDX-License-Identifier: MIT\n// Copyright (c) 2026 Randy Northrup\n" + MIT_SOURCE, "without the line"),
        (MIT_HEADER + MIT_SOURCE.replace("802ee68", "1234567"), "at 1234567, not the pinned 802ee68"),
        (MIT_HEADER + MIT_SOURCE.replace("files-community/Files", "someone/Fork"), "not a known upstream"),
        (MIT_HEADER + MIT_SOURCE.replace("(MIT)", "(BSD-3-Clause)"), "neither MIT nor MPL-2.0"),
        ("// SPDX-License-Identifier: MIT\n//! Own code without its copyright.\n", "NeoDesk's own file without"),
        (
            MIT_HEADER
            + "// Translated from files-community/Files 802ee68: src/Files.App/Helpers/NaturalStringComparer.cs"
            " (MIT)\n",
            "without its third-party line 'Copyright (c) 2018 Mohammad Babayi'",
        ),
    ],
)
def test_each_broken_rule_is_named(tmp_path: Path, text: str, expected: str) -> None:
    tree = make_tree(tmp_path, {"broken.rs": text, "lib.rs": OWN})
    found = problems(tree)
    assert any(p.startswith("crates/neodesk-explorer-core/src/broken.rs: ") and expected in p for p in found), found


def test_a_crate_licence_must_follow_its_files(tmp_path: Path) -> None:
    mpl = MIT_HEADER.replace("MIT", "MPL-2.0", 1) + MPL_NOTICE + "//\n" + MPL_SOURCE
    tree = make_tree(tmp_path, {"options.rs": mpl, "lib.rs": OWN}, core_licence="MIT")
    assert "crates/neodesk-explorer-core/Cargo.toml: license is 'MIT', its files make it 'MIT AND MPL-2.0'" in problems(
        tree
    )


def test_a_stale_table_fails_until_rewritten(tmp_path: Path) -> None:
    tree = make_tree(tmp_path, {"lib.rs": OWN})
    assert problems(tree) == []
    (tree / "crates/neodesk-explorer-core/src/grouping.rs").write_text(MIT_HEADER + MIT_SOURCE, encoding="utf-8")
    assert problems(tree, write=False) == [
        f"{provenance.TABLE} does not match the headers: run python tests/explorer_provenance.py --write"
    ]
    assert provenance.main(["--root", str(tree), "--write"]) == 0
    assert provenance.main(["--root", str(tree)]) == 0


def test_the_package_installs_the_licence_texts(tmp_path: Path) -> None:
    """The PKGBUILD's own install step, run on this tree, puts every text the licences require in place."""
    bash = shutil.which("bash") or "/bin/bash"
    script = 'source packaging/arch/PKGBUILD && _install_licences "$1"'
    subprocess.run([bash, "-c", script, "pkgbuild", str(tmp_path)], cwd=ROOT, check=True)  # noqa: S603
    installed = tmp_path / "usr/share/licenses/neodesk"
    assert sorted(p.name for p in installed.iterdir()) == sorted(LICENCE_TEXTS)
    sources = dict.fromkeys(LICENCE_TEXTS, ROOT / "crates/neodesk-explorer") | {"LICENSE": ROOT}
    for name, folder in sources.items():
        assert (installed / name).read_bytes() == (folder / name).read_bytes(), name
    assert "Mozilla Public License Version 2.0" in (installed / "LICENSE-MPL").read_text(encoding="utf-8")
    assert "Copyright (c) 2018 - present Files Community" in (installed / "LICENSE-MIT").read_text(encoding="utf-8")


def test_a_shipped_face_needs_its_licence_and_notice(tmp_path: Path) -> None:
    """Selawik (OFL-1.1) is listed as a font, and is a problem without its licence beside it or in NOTICE.md."""
    tree = make_tree(tmp_path, {"lib.rs": OWN})
    fonts = tree / provenance.FONTS
    fonts.mkdir(parents=True)
    (fonts / "selawk.ttf").write_bytes(b"\0")
    licence = "Copyright 2015, Microsoft Corporation\n\nSIL OPEN FONT LICENSE Version 1.1 - 26 February 2007\n"
    (tree / provenance.NOTICE).write_text("# Third-party notices\n", encoding="utf-8")
    found = problems(tree)
    assert f"{provenance.FONTS}: the faces are shipped without the SIL Open Font License in OFL.txt" in found
    (fonts / provenance.FONT_LICENCE_FILE).write_text(licence, encoding="utf-8")
    assert problems(tree) == [f"{provenance.NOTICE}: no '## Selawik' section with the faces' licence"]
    (tree / provenance.NOTICE).write_text(f"# Notices\n\n## Selawik\n\n```\n{licence}```\n", encoding="utf-8")
    assert problems(tree) == []
    _, table = provenance.check(tree)
    assert '[[font]]\npath = "crates/neodesk-explorer/fonts/selawk.ttf"\nlicence = "OFL-1.1"' in table


def test_the_repository_ships_selawik_with_its_licence() -> None:
    _, table = provenance.check(ROOT)
    faces = sorted(path.name for path in (ROOT / provenance.FONTS).glob("*.ttf"))
    assert faces == ["selawk.ttf", "selawkb.ttf", "selawkl.ttf", "selawksb.ttf"]
    assert table.count("[[font]]") == len(faces)
    assert "Reserved Font Name Selawik" in (ROOT / provenance.NOTICE).read_text(encoding="utf-8")
