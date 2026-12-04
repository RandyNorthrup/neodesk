"""The image viewer's folder order, file-type filter and zoom arithmetic; its command and desktop entry."""

import os
from collections.abc import Sequence
from pathlib import Path

import pytest
from gi.repository import GLib

from neodesk import cli
from neodesk.viewer import app, folder, zoom

ROOT = Path(__file__).parents[2]
DESKTOP_ENTRY = ROOT / "data" / "applications" / "org.neodesk.ImageViewer.desktop"
PKGBUILD = ROOT / "packaging" / "arch" / "PKGBUILD"


def touch(directory: Path, *names: str) -> None:
    for name in names:
        (directory / name).write_bytes(b"")


# Folder order and filtering ─────────────────────────────────────────────────────────────────────────────────────


def test_natural_order_counts_numbers_and_ignores_case() -> None:
    names = ["img10.png", "IMG2.png", "img1.png", "b.png", "A.png", "img2b.png"]
    assert sorted(names, key=folder.natural_key) == ["A.png", "b.png", "img1.png", "IMG2.png", "img2b.png", "img10.png"]


@pytest.mark.parametrize(
    "name", ["photo.png", "photo.JPG", "photo.jpeg", "anim.gif", "pic.webp", "logo.svg", "scan.tiff", "pic.avif"]
)
def test_images_are_recognised_by_name(name: str) -> None:
    assert folder.is_image_name(name)


@pytest.mark.parametrize("name", ["notes.txt", "paper.pdf", "clip.mp4", "song.mp3", "README", ".hidden.png", "."])
def test_other_types_and_hidden_files_are_not_images(name: str) -> None:
    assert not folder.is_image_name(name)


def test_folder_images_are_the_visible_images_in_natural_order(tmp_path: Path) -> None:
    touch(tmp_path, "shot 10.png", "shot 2.jpg", "Shot 1.webp", ".secret.png", "notes.txt", "song.mp3", "a.svg")
    opened = str(tmp_path / "shot 2.jpg")
    assert folder.folder_images(opened) == [
        str(tmp_path / "a.svg"),
        str(tmp_path / "Shot 1.webp"),
        str(tmp_path / "shot 2.jpg"),
        str(tmp_path / "shot 10.png"),
    ]


def test_a_file_that_is_not_named_as_an_image_is_still_shown(tmp_path: Path) -> None:
    touch(tmp_path, "b.png", "picture-without-extension", "c.png")
    opened = str(tmp_path / "picture-without-extension")
    assert folder.folder_images(opened) == [str(tmp_path / "b.png"), str(tmp_path / "c.png"), opened]


def test_a_hidden_image_opened_directly_is_shown_among_the_others(tmp_path: Path) -> None:
    touch(tmp_path, "b.png", ".a.png")
    opened = str(tmp_path / ".a.png")
    assert folder.folder_images(opened) == [opened, str(tmp_path / "b.png")]


def test_an_unreadable_folder_gives_just_the_file(tmp_path: Path) -> None:
    locked = tmp_path / "locked"
    locked.mkdir()
    touch(locked, "a.png", "b.png")
    locked.chmod(0o300)  # files can be opened by name, the folder cannot be listed
    try:
        if os.access(locked, os.R_OK):
            pytest.fail("running as a user who can read any folder: the test cannot lock it")
        assert folder.folder_images(str(locked / "b.png")) == [str(locked / "b.png")]
    finally:
        locked.chmod(0o700)


def test_a_missing_folder_gives_just_the_file(tmp_path: Path) -> None:
    gone = str(tmp_path / "gone" / "a.png")
    assert folder.folder_images(gone) == [gone]


@pytest.mark.parametrize(
    ("index", "delta", "count", "expected"),
    [
        (0, 1, 3, 1),
        (2, 1, 3, 2),
        (0, -1, 3, 0),
        (1, -1, 3, 0),
        (0, 2, 3, 2),
        (2, -2, 3, 0),
        (0, 1, 1, 0),
        (1, 99, 5, 4),
    ],
)
def test_stepping_stops_at_the_first_and_last_image(index: int, delta: int, count: int, expected: int) -> None:
    assert folder.stepped(index, delta, count) == expected


# Zoom and fit ───────────────────────────────────────────────────────────────────────────────────────────────────


@pytest.mark.parametrize(
    ("wanted", "expected"), [(0.01, 0.05), (0.05, 0.05), (1.0, 1.0), (32.0, 32.0), (100.0, 32.0), (-1.0, 0.05)]
)
def test_zoom_is_held_between_5_and_3200_percent(wanted: float, expected: float) -> None:
    assert zoom.clamped(wanted) == expected


@pytest.mark.parametrize(
    ("space", "image", "expected"),
    [
        ((1000, 500), (2000, 500), 0.5),  # limited by width
        ((1000, 500), (1000, 2000), 0.25),  # limited by height
        ((1000, 800), (500, 400), 1.0),  # smaller than the space: reported at actual size
        ((1000, 800), (1000, 800), 1.0),
        ((0, 800), (2000, 1000), 1.0),  # not given its space yet
        ((1000, 0), (2000, 1000), 1.0),
        ((1000, 800), (0, 0), 1.0),  # an image without size
        ((1000, 800), (2000, 0), 1.0),
    ],
)
def test_fitted_scale(space: tuple[int, int], image: tuple[int, int], expected: float) -> None:
    assert zoom.fitted(space, image) == pytest.approx(expected)


@pytest.mark.parametrize(
    ("size", "scale", "expected"),
    [
        (800, None, (0, 800)),
        (800, 1.0, (800, 800)),
        (800, 1.25, (1000, 1000)),
        (800, 0.05, (40, 40)),
        (10, 0.05, (1, 1)),
    ],
)
def test_measured_size(size: int, scale: float | None, expected: tuple[int, int]) -> None:
    assert zoom.measured(size, scale) == expected


@pytest.mark.parametrize(
    ("offset", "anchor", "old", "new"), [(0.0, 400.0, 0.5, 1.0), (300.0, 120.0, 1.0, 1.25), (900.0, 0.0, 2.0, 0.4)]
)
def test_zooming_keeps_the_anchored_point_in_place(offset: float, anchor: float, old: float, new: float) -> None:
    before = (offset + anchor) / old  # the picture pixel under the anchor
    after = (zoom.anchored_offset(offset, anchor, old, new) + anchor) / new
    assert after == pytest.approx(before)


def test_zooming_from_nothing_does_not_divide_by_zero() -> None:
    assert zoom.anchored_offset(0.0, 100.0, 0.0, 1.0) == pytest.approx(100.0 / zoom.TINY_ZOOM - 100.0)


@pytest.mark.parametrize(
    ("scale", "text"), [(1.0, "100%"), (0.725, "72%"), (1.25, "125%"), (0.05, "5%"), (32.0, "3200%")]
)
def test_zoom_label(scale: float, text: str) -> None:
    assert zoom.label(scale) == text


@pytest.mark.parametrize(
    ("scale", "current", "expected"),
    [
        (None, 0.5, True),
        (None, 0.9989, True),
        (None, 0.999, False),
        (None, 1.0, False),
        (0.5, 0.5, False),
        (2.0, 2.0, False),
    ],
)
def test_f_goes_to_actual_size_only_from_a_reduced_fitted_picture(
    scale: float | None, current: float, *, expected: bool
) -> None:
    assert zoom.toggles_to_actual(scale, current) is expected


def test_ctrl_scroll_zoom_factors() -> None:
    assert zoom.scroll_factor(1.0, wheel=True) == pytest.approx(0.8)  # one click down: one step out
    assert zoom.scroll_factor(-1.0, wheel=True) == pytest.approx(1.25)
    assert zoom.scroll_factor(-120.0, wheel=False) == pytest.approx(1.25)  # a touchpad: one step per 120 px
    assert zoom.scroll_factor(60.0, wheel=False) == pytest.approx(1.25**-0.5)


def test_touchpad_travel_moves_one_image_per_120_px() -> None:
    travel = zoom.Travel()
    assert [travel.scrolled(50.0), travel.scrolled(50.0), travel.scrolled(30.0)] == [0, 0, 1]
    assert [travel.scrolled(-119.0), travel.scrolled(-1.0)] == [0, -1]
    travel.scrolled(100.0)
    travel.reset()  # a new gesture starts from nothing
    assert travel.scrolled(100.0) == 0


@pytest.mark.parametrize(("dy", "step"), [(1.0, 1), (3.0, 1), (-1.0, -1)])
def test_a_wheel_click_moves_one_image(dy: float, step: int) -> None:
    assert zoom.wheel_step(dy) == step


# Command and desktop entry ──────────────────────────────────────────────────────────────────────────────────────


def test_view_command_opens_the_files(monkeypatch: pytest.MonkeyPatch) -> None:
    opened: list[list[str]] = []

    def run(files: Sequence[str]) -> int:
        opened.append(list(files))
        return cli.EXIT_FAILED

    monkeypatch.setattr(app, "run", run)
    assert cli.main(["view", "a.png", "--", "-b.png"]) == cli.EXIT_FAILED  # the viewer's own exit status
    assert cli.main(["view"]) == cli.EXIT_FAILED
    assert opened == [["a.png", "-b.png"], []]


def test_desktop_entry_opens_files_with_the_viewer() -> None:
    entry = GLib.KeyFile()
    entry.load_from_file(str(DESKTOP_ENTRY), GLib.KeyFileFlags.NONE)
    group = "Desktop Entry"
    assert entry.get_string(group, "Exec") == "neodesk view %F"
    assert entry.get_string(group, "Type") == "Application"
    # The window's app id, so docks and window rules find the entry.
    assert entry.get_string(group, "StartupWMClass") == app.APP_ID == DESKTOP_ENTRY.name.removesuffix(".desktop")
    types = entry.get_string_list(group, "MimeType")
    assert {"image/png", "image/jpeg", "image/gif", "image/webp", "image/svg+xml", "image/heic", "image/avif"} <= set(
        types
    )
    assert all(t.startswith("image/") for t in types)
    assert len(types) == len(set(types))


def test_the_package_installs_the_desktop_entry() -> None:
    text = PKGBUILD.read_text(encoding="utf-8")
    assert 'install -Dm755 target/release/neodesk-view "$pkgdir/usr/bin/neodesk-view"' in text
    assert "data/applications/org.neodesk.ImageViewer.desktop" in text
    assert '"$pkgdir/usr/share/applications/org.neodesk.ImageViewer.desktop"' in text
