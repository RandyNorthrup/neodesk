"""Workspace thumbnails are drawn as the waybar-workspace-preview plugin drew them, and kept fresh the same way."""

import json
import os
import time
from collections.abc import Iterator
from pathlib import Path

import gi
import pytest

gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gdk, GdkPixbuf, GLib  # noqa: E402 - must follow gi.require_version

from neodesk import config  # noqa: E402
from neodesk.bar import sources, thumbnails  # noqa: E402
from tests.unit.test_bar_sources import FakeHyprland, spin  # noqa: E402

CAPTURE_RETURN_S = 0.1
RED, BLUE, GREEN = (255, 0, 0), (0, 0, 255), (0, 255, 0)
MONITORS = [{"name": "eDP-1", "x": 100, "y": 0, "width": 400, "height": 200, "scale": 2.0, "transform": 0}]
WORKSPACES = [
    {"id": 1, "name": "1", "monitor": "eDP-1"},
    {"id": 2, "name": "2", "monitor": "eDP-1"},
    {"id": -98, "name": "special:gba", "monitor": "eDP-1"},
]


def client(
    stable: str, workspace: str, at: tuple[int, int], size: tuple[int, int], **extra: object
) -> dict[str, object]:
    return {"stableId": stable, "workspace": {"name": workspace}, "at": list(at), "size": list(size)} | extra


CLIENTS = [
    client("a", "1", (100, 0), (100, 100), focusHistoryID=0),  # left half of the 200x100 logical monitor
    client("b", "1", (200, 0), (100, 100), focusHistoryID=1),  # right half
    client("c", "2", (100, 0), (200, 100), focusHistoryID=2),
]


def pixel(pixbuf: GdkPixbuf.Pixbuf, x: int, y: int) -> tuple[int, int, int]:
    data, stride, channels = pixbuf.get_pixels(), pixbuf.get_rowstride(), pixbuf.get_n_channels()
    offset = y * stride + x * channels
    return data[offset], data[offset + 1], data[offset + 2]


def texture_pixel(texture: Gdk.Texture, x: int, y: int) -> tuple[int, int, int]:
    downloader = Gdk.TextureDownloader.new(texture)
    downloader.set_format(Gdk.MemoryFormat.R8G8B8A8)
    data, stride = downloader.download_bytes()
    raw = data.get_data()
    assert raw is not None
    offset = y * stride + x * 4
    return raw[offset], raw[offset + 1], raw[offset + 2]


def solid(width: int, height: int, rgb: tuple[int, int, int]) -> GdkPixbuf.Pixbuf:
    pixbuf = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, True, 8, width, height)
    assert pixbuf is not None
    pixbuf.fill((rgb[0] << 24) | (rgb[1] << 16) | (rgb[2] << 8) | 0xFF)
    return pixbuf


def test_layout_is_relative_to_the_monitor_in_logical_pixels() -> None:
    layout = thumbnails.workspace_layout("1", WORKSPACES, MONITORS, CLIENTS)
    assert layout is not None
    assert layout.monitor == thumbnails.Monitor(200, 100, 2.0)
    assert [(w.stable_id, w.x, w.width) for w in layout.windows] == [("b", 100, 100), ("a", 0, 100)]


def test_drawing_order_is_tiled_floating_fullscreen_then_least_recent_first() -> None:
    clients = [
        client("full", "1", (0, 0), (1, 1), fullscreen=1, focusHistoryID=0),
        client("float", "1", (0, 0), (1, 1), floating=True, focusHistoryID=1),
        client("old", "1", (0, 0), (1, 1), focusHistoryID=5),
        client("new", "1", (0, 0), (1, 1), focusHistoryID=2),
    ]
    layout = thumbnails.workspace_layout("1", WORKSPACES, MONITORS, clients)
    assert layout is not None
    assert [w.stable_id for w in layout.windows] == ["old", "new", "float", "full"]


def test_rotated_monitors_swap_sides_and_unknown_workspaces_have_no_layout() -> None:
    rotated = [MONITORS[0] | {"transform": 1}]
    layout = thumbnails.workspace_layout("1", WORKSPACES, rotated, [])
    assert layout is not None
    assert (layout.monitor.width, layout.monitor.height) == (100, 200)
    assert thumbnails.workspace_layout("9", WORKSPACES, MONITORS, CLIENTS) is None
    assert thumbnails.workspace_layout("1", WORKSPACES, [], CLIENTS) is None


def test_thumbnail_keeps_the_monitor_proportions() -> None:
    assert thumbnails.thumbnail_size(thumbnails.Monitor(1280, 800, 2), 320) == (320, 200)
    assert thumbnails.thumbnail_size(thumbnails.Monitor(0, 0, 1), 320) == (320, 200)


def test_windows_are_drawn_where_they_sit_over_the_background() -> None:
    layout = thumbnails.Layout(
        thumbnails.Monitor(200, 100, 1), [thumbnails.Window("a", 100, 0, 100, 50, thumbnails.TILED, 0)]
    )
    look = thumbnails.Look(thumbnails.Options(background=(0, 255, 0, 255)), None)
    canvas = thumbnails.compose(layout, [solid(400, 200, RED)], thumbnails.backdrop((20, 10), look))
    assert (canvas.get_width(), canvas.get_height()) == (20, 10)
    assert pixel(canvas, 15, 2) == RED  # the window: top right quarter
    assert pixel(canvas, 5, 2) == GREEN  # the background elsewhere
    assert pixel(canvas, 15, 8) == GREEN


def test_a_window_that_could_not_be_captured_leaves_the_wallpaper() -> None:
    layout = thumbnails.Layout(
        thumbnails.Monitor(200, 100, 1), [thumbnails.Window("a", 0, 0, 200, 100, thumbnails.TILED, 0)]
    )
    look = thumbnails.Look(thumbnails.Options(fit=thumbnails.Fit.STRETCH), solid(10, 10, BLUE))
    canvas = thumbnails.compose(layout, [None], thumbnails.backdrop((20, 10), look))
    assert pixel(canvas, 10, 5) == BLUE


@pytest.mark.parametrize(
    ("fit", "left_edge"),
    [
        (thumbnails.Fit.FIT, (0, 0, 0)),  # a square wallpaper fitted into 20x10 leaves bars at the sides
        (thumbnails.Fit.FILL, BLUE),
        (thumbnails.Fit.STRETCH, BLUE),
        (thumbnails.Fit.CENTER, (0, 0, 0)),  # never enlarged: a 4x4 image stays small in the middle
    ],
)
def test_wallpaper_fit(fit: thumbnails.Fit, left_edge: tuple[int, int, int]) -> None:
    layout = thumbnails.Layout(thumbnails.Monitor(200, 100, 1), [])
    size = 4 if fit is thumbnails.Fit.CENTER else 10
    look = thumbnails.Look(thumbnails.Options(background=(0, 0, 0, 255), fit=fit), solid(size, size, BLUE))
    canvas = thumbnails.compose(layout, [], thumbnails.backdrop((20, 10), look))
    assert pixel(canvas, 10, 5) == BLUE
    assert pixel(canvas, 0, 5) == left_edge


def test_ppm_decoding() -> None:
    picture = thumbnails.decode_ppm(b"P6\n2 1\n255\n" + bytes([255, 0, 0, 0, 0, 255]))
    assert picture is not None
    assert pixel(picture, 0, 0) == RED
    assert pixel(picture, 1, 0) == BLUE
    assert thumbnails.decode_ppm(b"not a picture") is None


@pytest.mark.parametrize(
    "data",
    [
        b"P6\n2 1\n65535\n" + bytes(12),  # 16-bit samples: not what grim writes
        b"P6\n2 1\n255\n" + bytes(3),  # cut short
        b"P3\n2 1\n255\n255 0 0 0 0 255",  # text PPM
        b"P6\n",
    ],
)
def test_ppm_that_is_not_a_grim_capture_is_refused(data: bytes) -> None:
    assert thumbnails.decode_ppm(data) is None


def test_ppm_comments_are_skipped_and_pixels_shared() -> None:
    block = GLib.Bytes.new(b"P6\n# made by a test\n2 1\n255\n" + bytes([255, 0, 0, 0, 0, 255]))
    picture = thumbnails.decode_ppm(block)
    assert picture is not None
    assert pixel(picture, 0, 0) == RED
    assert (picture.get_width(), picture.get_height(), picture.get_has_alpha()) == (2, 1, False)


def test_the_backdrop_does_not_change_when_a_thumbnail_is_drawn_on_it() -> None:
    look = thumbnails.Look(thumbnails.Options(background=(0, 255, 0, 255)), None)
    under = thumbnails.backdrop((20, 10), look)
    layout = thumbnails.Layout(
        thumbnails.Monitor(200, 100, 1), [thumbnails.Window("a", 0, 0, 200, 100, thumbnails.TILED, 0)]
    )
    thumbnails.compose(layout, [solid(4, 2, RED)], under)
    assert pixel(under, 10, 5) == GREEN  # it is reused for every thumbnail of this size


def test_options_come_from_the_bar_settings(tmp_path: Path) -> None:
    settings = config.BarConfig(
        preview_width=400,
        preview_wallpaper="~/Pictures/w.png",
        preview_wallpaper_fit="fit",
        preview_background="#000000",
    )
    options = thumbnails.options_of(settings, tmp_path)
    assert options.width == 400
    assert options.background == (0, 0, 0, 255)
    assert options.wallpaper == tmp_path / "Pictures" / "w.png"
    assert options.fit is thumbnails.Fit.FIT
    default = thumbnails.options_of(config.BarConfig(preview_background="nonsense"), tmp_path)
    assert default.background == (0, 0, 0, 0)  # transparent, the plugin's default
    assert default.wallpaper is None
    relative = thumbnails.options_of(config.BarConfig(preview_wallpaper="Pictures/w.png"), tmp_path)
    assert relative.wallpaper is None  # not a path NeoDesk can place: no wallpaper, and a warning


@pytest.fixture
def fake_grim(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A grim that 'captures' a window as a solid 4x2 picture (red for a, blue for everything else)."""
    folder = tmp_path / "bin"
    folder.mkdir()
    log = tmp_path / "grim.log"
    grim = folder / "grim"
    grim.write_text(
        "#!/bin/sh\n"
        f'echo "$2" >> {log}\n'
        'if [ "$2" = a ]; then rgb="\\377\\000\\000"; else rgb="\\000\\000\\377"; fi\n'
        "printf 'P6\\n4 2\\n255\\n'\n"
        'for _ in 1 2 3 4 5 6 7 8; do printf "$rgb"; done\n',
        encoding="utf-8",
    )
    grim.chmod(0o755)
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}{os.environ['PATH']}")
    return log


@pytest.fixture
def hyprland(socket_dir: Path) -> Iterator[FakeHyprland]:
    answers = {
        "j/workspaces": json.dumps(WORKSPACES),
        "j/monitors": json.dumps(MONITORS),
        "j/clients": json.dumps(CLIENTS),
        "j/activeworkspace": json.dumps({"name": "1"}),
    }
    fake = FakeHyprland(socket_dir, answers)
    yield fake
    fake.close()


def store_for(hyprland: FakeHyprland) -> thumbnails.Store:
    options = thumbnails.Options(width=20, background=(0, 255, 0, 255))
    return thumbnails.Store(sources.Hyprland(hyprland.folder), options, scale=1)


def test_every_workspace_is_captured_at_the_start(hyprland: FakeHyprland, fake_grim: Path) -> None:
    store = store_for(hyprland)
    captured: list[str] = []
    store.listeners.append(captured.append)
    store.start()
    assert spin(lambda: sorted(captured) == ["1", "2"])  # not the special workspace
    one = store.pictures["1"].texture
    assert (one.get_width(), one.get_height()) == (20, 10)
    assert texture_pixel(one, 5, 5) == RED  # window a: the monitor's left half
    assert texture_pixel(one, 15, 5) == BLUE  # window b: the right half
    assert sorted(fake_grim.read_text().split()) == ["a", "b", "c"]


@pytest.mark.usefixtures("fake_grim")
def test_a_workspace_is_captured_again_after_it_is_left(
    hyprland: FakeHyprland, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(thumbnails, "LEAVE_DELAY_MS", 10)
    store = store_for(hyprland)
    captured: list[str] = []
    store.listeners.append(captured.append)
    store.start()
    assert spin(lambda: len(captured) == 2)
    assert spin(lambda: hyprland.listeners)
    hyprland.send("workspacev2>>2,2")
    assert spin(lambda: len(captured) == 3)
    assert captured[-1] == "1"
    assert store.active == "2"


@pytest.mark.usefixtures("fake_grim")
def test_capturing_never_holds_up_the_bar(
    hyprland: FakeHyprland, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """grim, reading its output and drawing happen off the main loop: capture() returns at once."""
    folder = tmp_path / "slow-bin"
    folder.mkdir()
    grim = folder / "grim"
    grim.write_text("#!/bin/sh\nsleep 0.5\nprintf 'P6\\n1 1\\n255\\n\\377\\000\\000'\n", encoding="utf-8")
    grim.chmod(0o755)
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}{os.environ['PATH']}")
    store = store_for(hyprland)
    captured: list[str] = []
    store.listeners.append(captured.append)
    started = time.monotonic()
    store.capture("1")
    assert time.monotonic() - started < CAPTURE_RETURN_S
    assert spin(lambda: captured == ["1"])


@pytest.mark.usefixtures("fake_grim")
def test_hover_refreshes_only_an_old_picture(hyprland: FakeHyprland, monkeypatch: pytest.MonkeyPatch) -> None:
    store = store_for(hyprland)
    captured: list[str] = []
    store.listeners.append(captured.append)
    store.start()
    assert spin(lambda: len(captured) == 2)
    store.refresh("2")
    spin(lambda: False, 0.1)
    assert len(captured) == 2  # fresh: the picture shown is current
    monkeypatch.setattr(thumbnails, "REFRESH_AGE_S", 0.0)
    store.refresh("2")
    assert spin(lambda: len(captured) == 3)
    store.capture("9")  # a workspace that went away: nothing to do
    assert "9" not in store.capturing


def test_missing_grim_still_gives_a_picture_of_the_wallpaper(
    hyprland: FakeHyprland, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("PATH", str(tmp_path / "empty"))
    store = store_for(hyprland)
    captured: list[str] = []
    store.listeners.append(captured.append)
    store.capture("2")
    assert spin(lambda: captured == ["2"])


@pytest.mark.usefixtures("fake_grim")
def test_new_settings_draw_every_thumbnail_again(hyprland: FakeHyprland) -> None:
    store = store_for(hyprland)
    captured: list[str] = []
    store.listeners.append(captured.append)
    store.start()
    assert spin(lambda: len(captured) == 2)
    store.use(store.options)  # unchanged: nothing to do
    spin(lambda: False, 0.1)
    assert len(captured) == 2
    store.use(thumbnails.Options(width=40, background=(0, 0, 255, 255)))
    assert spin(lambda: len(captured) == 4)
    two = store.pictures["2"].texture
    assert two.get_width() == 40
    assert set(store._backdrops) == {(40, 20)}  # the old width's backdrop is gone


def test_one_window_is_captured_as_grim_sends_it(fake_grim: Path) -> None:
    shot = thumbnails.capture_window("a")
    assert shot is not None
    picture = thumbnails.decode_ppm(shot)
    assert picture is not None
    assert (picture.get_width(), picture.get_height(), pixel(picture, 3, 1)) == (4, 2, (255, 0, 0))
    assert fake_grim.read_text().split() == ["a"]
    assert thumbnails.capture_window("") is None  # no id: grim is not even started
    assert fake_grim.read_text().split() == ["a"]


def test_a_window_grim_cannot_capture_gives_nothing(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("PATH", str(tmp_path / "empty"))
    assert thumbnails.capture_window("a") is None


def test_captures_without_alpha_become_textures_of_the_same_colours() -> None:
    rgb = thumbnails.decode_ppm(b"P6\n2 1\n255\n" + bytes([10, 20, 30, 200, 100, 50]))
    assert rgb is not None
    assert not rgb.get_has_alpha()
    texture = thumbnails.texture_of(rgb)
    assert (texture_pixel(texture, 0, 0), texture_pixel(texture, 1, 0)) == ((10, 20, 30), (200, 100, 50))
    assert texture_pixel(thumbnails.texture_of(solid(2, 2, (1, 2, 3))), 1, 1) == (1, 2, 3)  # RGBA still works
