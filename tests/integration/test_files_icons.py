# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's icons are Files' ThemedIcons and Fluent's caption glyphs as converted, the same way every time.

tests/conformance/make_files_icons.py run at the pinned commits writes exactly the committed icons and index, and a
second run is byte-identical; every icon is a well-formed SVG that librsvg draws at its size, whose path points stay
inside its box, that carries its licence notice, and that GTK's icon theme finds by name once the icon folder is on
its search path (as File Explorer adds it). The sources are fetched into the test cache when missing
(tests/reference.py), so the first run needs the network.
"""

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from tests import reference
from tests.conformance import make_files_icons as icons

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
MAKER = "tests.conformance.make_files_icons"
TIMEOUT_S = 600  # the first run fetches Files' tarball
BOX_SLACK = 0.5  # control points of a curve may sit a little outside the drawn shape
VIEWBOX = re.compile(r'viewBox="0 0 (\S+) (\S+)"')
PATH_DATA = re.compile(r' d="([^"]*)"')


def snapshot() -> dict[str, bytes]:
    found = {p.name: p.read_bytes() for p in sorted(icons.ACTIONS.glob("*"))}
    found |= {str(p.relative_to(icons.ICONS)): p.read_bytes() for p in sorted(icons.ICONS.rglob("*.png"))}
    found["index.json"] = icons.INDEX.read_bytes()
    found["palette.css"] = icons.PALETTE.read_bytes()
    return found


def run_maker() -> dict[str, bytes]:
    subprocess.run(  # noqa: S603 - this interpreter running the repository's own maker
        [sys.executable, "-m", MAKER], cwd=ROOT, check=True, capture_output=True, timeout=TIMEOUT_S
    )
    return snapshot()


@pytest.fixture(scope="module")
def runs(tmp_path_factory: pytest.TempPathFactory) -> tuple[dict[str, bytes], dict[str, bytes], dict[str, bytes]]:
    """The committed icons, then two fresh runs; the committed icons are put back afterwards."""
    committed = snapshot()
    keep = tmp_path_factory.mktemp("icons") / "kept"
    shutil.copytree(icons.ICONS, keep)
    try:
        first = run_maker()
        second = run_maker()
    finally:
        shutil.rmtree(icons.ICONS)
        shutil.copytree(keep, icons.ICONS)
    return committed, first, second


def test_the_committed_icons_are_what_the_sources_say(
    runs: tuple[dict[str, bytes], dict[str, bytes], dict[str, bytes]],
) -> None:
    committed, first, _ = runs
    assert sorted(first) == sorted(committed), f"run python -m {MAKER} and commit"
    changed = [name for name in committed if first[name] != committed[name]]
    assert not changed, f"run python -m {MAKER} and commit: {changed[:5]}"


def test_a_second_run_is_byte_identical(runs: tuple[dict[str, bytes], dict[str, bytes], dict[str, bytes]]) -> None:
    _, first, second = runs
    assert second == first


def test_the_index_lists_every_icon_file() -> None:
    index = json.loads(icons.INDEX.read_text(encoding="utf-8"))
    # Files' empty-sidebar pictures are SVGs kept as they are, beside the icons: pictures, not icons
    empty_sidebar = {
        icons.EMPTY_SIDEBAR_FILE.format(size=size, theme=theme.lower())
        for size in icons.EMPTY_SIDEBAR_SIZES
        for theme in icons.EMPTY_SIDEBAR_THEMES
    }
    svgs = {str(p.relative_to(icons.ICONS)): p.name for p in icons.ACTIONS.glob("*.svg")}
    assert sorted(index["icons"]) == sorted(name for path, name in svgs.items() if path not in empty_sidebar)
    pngs = {str(p.relative_to(icons.ICONS)) for p in icons.ICONS.rglob("*.png")}
    assert sorted(index["pictures"]) == sorted(pngs | empty_sidebar)
    roles = {entry.get("role") for entry in index["icons"].values()}
    assert {"minimise", "maximise", "restore", "close"} <= roles
    assert "explorer-navback-symbolic.svg" in index["icons"]
    assert not any("git" in name.split("-")[1:2] for name in index["icons"])  # git is dropped


def test_every_icon_draws_inside_its_box_and_carries_its_notice() -> None:
    gi = pytest.importorskip("gi")
    gi.require_version("Rsvg", "2.0")
    from gi.repository import Rsvg  # noqa: PLC0415 - only this test draws SVG

    pictures = json.loads(icons.INDEX.read_text(encoding="utf-8"))["pictures"]
    for path in sorted(icons.ACTIONS.glob("*.svg")):
        if str(path.relative_to(icons.ICONS)) in pictures:
            continue  # a picture of Files' kept as it is (its source and licence are in the index)
        text = path.read_text(encoding="utf-8")
        fluent = any(kind in path.name for kind in ("-caption-", "-glyph-", "-section-"))
        notice = icons.FLUENT_NOTICE if fluent else icons.FILES_NOTICE
        assert f"<!-- {notice} -->" in text, path.name
        box = VIEWBOX.search(text)
        assert box is not None, path.name
        size = float(box[1])
        handle = Rsvg.Handle.new_from_file(str(path))
        ok, width, height = handle.get_intrinsic_size_in_pixels()
        assert ok, path.name
        assert (width, height) == (size, size), path.name
        for data in PATH_DATA.findall(text):
            points = icons.path_points(data)
            assert points, path.name
            assert all(-BOX_SLACK <= c <= size + BOX_SLACK for point in points for c in point), path.name


def test_gtk_finds_every_icon_on_the_folder_file_explorer_adds() -> None:
    gi = pytest.importorskip("gi")
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk  # noqa: PLC0415 - only this test needs GTK

    theme = Gtk.IconTheme.new()
    theme.add_search_path(str(icons.ICONS))
    missing = [p.stem for p in sorted(icons.ACTIONS.glob("*.svg")) if not theme.has_icon(p.stem)]
    assert not missing, missing[:5]
    found = theme.lookup_icon(
        "explorer-caption-close-symbolic", None, 16, 1, Gtk.TextDirection.LTR, Gtk.IconLookupFlags.NONE
    )
    file = found.get_file()
    assert file is not None
    assert file.get_path() == str(icons.ACTIONS / "explorer-caption-close-symbolic.svg")


@pytest.mark.parametrize("name", ["home", "pinned", "drives"])
@pytest.mark.parametrize(("scale", "size"), [(1, 16), (2, 32), (4, 64)])
def test_a_section_has_files_own_picture_sharp_at_each_scale(name: str, scale: int, size: int) -> None:
    gi = pytest.importorskip("gi")
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk  # noqa: PLC0415 - only these tests need GTK

    theme = Gtk.IconTheme.new()
    theme.add_search_path(str(icons.ICONS))
    flags = Gtk.IconLookupFlags.NONE
    found = theme.lookup_icon(f"explorer-section-{name}", None, 16, scale, Gtk.TextDirection.LTR, flags).get_file()
    assert found is not None
    path = Path(str(found.get_path()))
    assert path == icons.ICONS / icons.PICTURE_FILE.format(size=size, name=name)
    percent = next(p for p, s in icons.PICTURE_SCALES.items() if s == size)
    source = reference.ensure(reference.FILES) / icons.PICTURES.format(name=name.capitalize(), scale=percent)
    assert path.read_bytes() == source.read_bytes(), "Files' own picture, byte for byte"
