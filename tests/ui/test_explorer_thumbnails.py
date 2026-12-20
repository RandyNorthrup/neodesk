# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer makes the thumbnails the shared cache does not have, sandboxed, as GNOME makes them (VIEW-12).

Files shows a thumbnail wherever its icons are 48 pixels or more (``ShellViewModel.LoadThumbnailAsync``): every Grid
size, never Details. A thumbnail missing from the freedesktop cache is made by the thumbnailer for the file's type,
run inside bubblewrap; it is written to ``$XDG_CACHE_HOME/thumbnails/<size>/<md5 of URI>.png`` with the standard's
``Thumb::URI`` and ``Thumb::MTime`` and shown in the tile. Without bubblewrap nothing is made.

Each scenario runs in the headless test compositor with a private home and cache (tests/ui/explorer_driver.py).
"""

import hashlib
import os
import re
import struct
import zlib
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests import images
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.shell_driver import Screen as ShotScreen
from tests.ui.test_explorer import wait_title
from tests.ui.test_explorer_look import Box, Screen, origin

if TYPE_CHECKING:
    from collections.abc import Callable

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

PICTURE = "Pictures/magenta.png"
PICTURE_SIZE = (640, 400)
MAGENTA = (200, 30, 160)
COLOUR_TOLERANCE = 12  # per channel: scaling a solid colour keeps it, give or take rounding
EDGE_TOLERANCE = 2  # logical pixels at each extent: the scaled picture's edges are blended
BUCKETS = {"normal": 128, "large": 256, "x-large": 512, "xx-large": 1024}
GRID_ICON = 128  # the Grid's picture at Files' default size (Large)
PROBE = "Documents/probe.txt"
PROBE_TEXT = "probe text"
PROBE_SAID = re.compile(
    r"probe (pid=\S+ home=\S+ homes=\S+ net=\S+ input=\S+ seccomp=\S+ unshare=\S+ content=.*)$", re.MULTILINE
)
PROBE_FIELDS = 8
SECCOMP_FILTERING = "2"  # /proc/self/status "Seccomp:": a filter is on
SANDBOX_VARIABLE = "NEODESK_THUMBNAILER_SANDBOX"  # a missing path: bubblewrap counts as missing
BWRAP_MISSING = "/usr/bin/bwrap is missing"
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def grid_config(theme: str = "light") -> str:
    return f'[explorer]\ntheme = "{theme}"\ndefault_layout = "grid"\n'


def lay_out(theme: str = "light", *, probe: bool = False) -> Callable[[Path], None]:
    """A ``prepare``: the config, a solid magenta picture, and with ``probe`` the probe thumbnailer.

    The probe is a thumbnailer for plain text in the test's own data folder that says what it can see and fails (so
    its words are logged).
    """

    def prepare(home: Path) -> None:
        config = home / ".config" / "neodesk" / "config.toml"
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text(grid_config(theme), encoding="utf-8")
        width, height = PICTURE_SIZE
        images.save_png(width, height, bytes(MAGENTA) * width * height, home / PICTURE)
        if probe:
            folder = home.parent / "data" / "thumbnailers"
            folder.mkdir(parents=True, exist_ok=True)
            (folder / "probe.thumbnailer").write_text(probe_thumbnailer(home), encoding="utf-8")

    return prepare


def probe_thumbnailer(home: Path) -> str:
    """A thumbnailer file whose script says what it can see, then fails.

    Its command is split as a shell would split it, with no shell. The script reports its process number (in its own
    namespace: 1 or 2), whether the private home and /home exist, its network devices, whether the file to thumbnail
    can be written to, its seccomp mode and whether util-linux's ``unshare`` can make a user namespace (gnome-desktop's
    filter refuses ``unshare``), and the file's first line.
    """
    script = (
        f'if [ -e "{home}" ]; then h=visible; else h=hidden; fi; '
        "if [ -e /home ]; then hs=visible; else hs=none; fi; "
        'n=$(tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d " " | paste -sd,); '
        'if (echo x >> "$1") 2>/dev/null; then w=writable; else w=read-only; fi; '
        's=$(sed -n "s/^Seccomp:[[:space:]]*//p" /proc/self/status); '
        "if /usr/bin/unshare --user /usr/bin/true 2>/dev/null; then u=made; else u=refused; fi; "
        'read -r line < "$1"; '
        'echo "probe pid=$$ home=$h homes=$hs net=$n input=$w seccomp=$s unshare=$u content=$line" >&2; '
        "exit 3"
    )
    return f"[Thumbnailer Entry]\nExec=/usr/bin/sh -c '{script}' probe %i %o\nMimeType=text/plain;\n"


def cache(explorer: Explorer) -> Path:
    """The private home's thumbnail cache (``XDG_CACHE_HOME`` is not set: ``~/.cache``)."""
    return explorer.home / ".cache" / "thumbnails"


def md5_name(uri: str) -> str:
    return hashlib.md5(uri.encode(), usedforsecurity=False).hexdigest() + ".png"


def chunks(png: bytes) -> list[tuple[bytes, bytes]]:
    """A PNG's chunks (type, data), its CRCs checked."""
    assert png.startswith(PNG_SIGNATURE), "a PNG"
    found, at = [], len(PNG_SIGNATURE)
    while at < len(png):
        (length,) = struct.unpack(">I", png[at : at + 4])
        kind, data = png[at + 4 : at + 8], png[at + 8 : at + 8 + length]
        (crc,) = struct.unpack(">I", png[at + 8 + length : at + 12 + length])
        assert zlib.crc32(kind + data) == crc, f"{kind!r}'s CRC"
        found.append((kind, data))
        at += 12 + length
    return found


def texts(png: bytes) -> dict[str, str]:
    """A PNG's ``tEXt`` chunks."""
    pairs = (data.split(b"\0", 1) for kind, data in chunks(png) if kind == b"tEXt")
    return {key.decode("latin-1"): value.decode("latin-1") for key, value in pairs}


def tile_picture(explorer: Explorer, name: str) -> Box | None:
    """The picture of the tile showing ``name``."""
    screen = Screen(explorer)
    for tile in screen.many("explorer-grid-tile"):
        below = screen.below(tile)
        if any(b.data["text"] == name for b in below):
            return next((b for b in below if "explorer-grid-picture" in b.data["classes"]), None)
    return None


def shown_file(explorer: Explorer, name: str) -> str:
    """The file the tile of ``name`` draws (a thumbnail, or the theme's drawing of its icon), or ""."""
    picture = tile_picture(explorer, name)
    return str(picture.data.get("image_file") or picture.data.get("icon_file") or "") if picture else ""


def is_magenta(colour: tuple[int, int, int]) -> bool:
    return all(abs(a - b) <= COLOUR_TOLERANCE for a, b in zip(colour, MAGENTA, strict=True))


def magenta_extent(screen: ShotScreen, middle: tuple[int, int], step: tuple[int, int]) -> int:
    """How far the magenta drawn around ``middle`` reaches along ``step`` both ways, in pixels."""
    reach = []
    for sign in (1, -1):
        x, y = middle
        while 0 <= x < screen.width and 0 <= y < screen.height and is_magenta(screen.at(x, y)):
            x, y = x + sign * step[0], y + sign * step[1]
        reach.append(abs(x - middle[0]) + abs(y - middle[1]))
    return sum(reach) - 1  # the middle counted once


def in_folder(explorer: Explorer, folder: str, item: str) -> None:
    explorer.go(explorer.home / folder)
    wait_title(explorer, folder)
    assert explorer.wait(lambda: tile_picture(explorer, item) is not None), f"{item} is not shown in the Grid"


def made(explorer: Explorer) -> list[Path]:
    """Every file in the cache."""
    return sorted(p for p in cache(explorer).rglob("*") if p.is_file()) if cache(explorer).exists() else []


@pytest.mark.parametrize(("theme", "scale", "bucket"), [("light", 1, "normal"), ("dark", 2, "large")])
def test_a_picture_without_a_thumbnail_gets_one_made_and_shown(
    tmp_path: Path, theme: str, scale: int, bucket: str
) -> None:
    """The Grid's 128-pixel picture: the normal size (128) at scale 1, the large (256) at scale 2."""
    sway = f"output HEADLESS-1 resolution {1280 * scale}x{800 * scale} scale {scale}\n"
    files = {"Pictures/notes.txt": "notes\n"}
    with running(tmp_path, files=files, prepare=lay_out(theme), sway_config=sway) as explorer:
        picture = explorer.home / PICTURE
        assert not made(explorer), "no thumbnail before"
        in_folder(explorer, "Pictures", "magenta.png")
        uri = picture.as_uri()
        expected = cache(explorer) / bucket / md5_name(uri)
        assert explorer.wait(lambda: shown_file(explorer, "magenta.png") == str(expected)), (
            f"the tile shows {shown_file(explorer, 'magenta.png')!r}, not {expected}; made: {made(explorer)}; "
            f"{explorer.shell.output()[-2000:]}"
        )
        assert made(explorer) == [expected], "one thumbnail, of the picture, at the size that fits; none of the text"
        png = expected.read_bytes()
        said = texts(png)
        assert said["Thumb::URI"] == uri
        assert said["Thumb::MTime"] == str(int(picture.stat().st_mtime))
        width, height = struct.unpack(">II", chunks(png)[0][1][:8])
        assert max(width, height) == BUCKETS[bucket], (width, height)
        assert (width, height) == (BUCKETS[bucket], BUCKETS[bucket] * PICTURE_SIZE[1] // PICTURE_SIZE[0])
        assert oct(expected.stat().st_mode & 0o777) == oct(0o600), "only the owner reads a thumbnail"
        pixels = images.load_png(expected)
        at = (height // 2) * pixels.get_rowstride() + (width // 2) * pixels.get_n_channels()
        red, green, blue = pixels.get_pixels()[at : at + 3]
        assert is_magenta((red, green, blue)), "the thumbnail is of the picture"
        # on screen: the middle of the tile's picture is the picture's colour
        shown = tile_picture(explorer, "magenta.png")
        assert shown is not None
        left, top = origin(explorer, str(shown.data["window"]))
        middle = round((left + shown.x + shown.w / 2) * scale), round((top + shown.y + shown.h / 2) * scale)
        screen = explorer.shell.screen()
        assert is_magenta(screen.at(*middle)), screen.at(*middle)
        # drawn whole, keeping its shape: the Grid's picture size wide, as high as the picture's proportion makes it
        drawn = magenta_extent(screen, middle, (1, 0)), magenta_extent(screen, middle, (0, 1))
        wanted = GRID_ICON * scale, GRID_ICON * PICTURE_SIZE[1] // PICTURE_SIZE[0] * scale
        assert all(abs(d - w) <= EDGE_TOLERANCE * scale for d, w in zip(drawn, wanted, strict=True)), (drawn, wanted)
        if shots := os.environ.get("NEODESK_SHOTS"):
            explorer.shell.save_screen(Path(shots) / f"thumbs-grid-{theme}-scale{scale}.png")


def test_a_thumbnailer_runs_inside_bubblewrap(tmp_path: Path) -> None:
    """The thumbnailer sees no home, no network, its own processes only, and the file read-only.

    It runs under gnome-desktop's seccomp filter, which refuses it a new namespace. It failed, so the failure is
    recorded under this program's name.
    """
    files = {PROBE: PROBE_TEXT + "\n"}
    with running(tmp_path, files=files, prepare=lay_out(probe=True)) as explorer:
        in_folder(explorer, "Documents", "probe.txt")
        assert explorer.wait(lambda: PROBE_SAID.search(explorer.shell.output())), explorer.shell.output()[-3000:]
        found = PROBE_SAID.search(explorer.shell.output())
        assert found is not None
        report = dict(part.split("=", 1) for part in found.group(1).split(" ", PROBE_FIELDS - 1))
        assert report["pid"] in {"1", "2"}, f"its own process namespace: {report}"
        assert report["home"] == "hidden", f"the private home is not there: {report}"
        assert report["homes"] == "none", f"no /home at all: {report}"
        assert report["net"] == "lo", f"no network but its own loopback: {report}"
        assert report["input"] == "read-only", report
        assert report["seccomp"] == SECCOMP_FILTERING, f"a seccomp filter is on: {report}"
        assert report["unshare"] == "refused", f"no namespace of its own: {report}"
        assert report["content"] == PROBE_TEXT, f"the file itself is there: {report}"
        assert (explorer.home / PROBE).read_text(encoding="utf-8") == PROBE_TEXT + "\n", "the file is untouched"
        uri = (explorer.home / PROBE).as_uri()
        records = list((cache(explorer) / "fail").glob(f"neodesk-explorer-*/{md5_name(uri)}"))
        assert len(records) == 1, made(explorer)
        said = texts(records[0].read_bytes())
        assert said["Thumb::URI"] == uri
        assert said["Thumb::MTime"] == str(int((explorer.home / PROBE).stat().st_mtime))
        assert f"no thumbnail of {uri}" in explorer.shell.output()


def test_without_bubblewrap_no_thumbnail_is_made(tmp_path: Path) -> None:
    """With bubblewrap missing, no thumbnailer runs: it is said once, and nothing is written to the cache.

    The test variable names a path that does not exist, which makes bubblewrap count as missing.
    """
    missing = tmp_path / "nowhere" / "bwrap"
    files = {PROBE: PROBE_TEXT + "\n"}
    env = {SANDBOX_VARIABLE: str(missing)}
    with running(tmp_path, files=files, prepare=lay_out(probe=True), extra_env=env) as explorer:
        in_folder(explorer, "Pictures", "magenta.png")
        assert explorer.wait(lambda: BWRAP_MISSING in explorer.shell.output()), explorer.shell.output()[-3000:]
        in_folder(explorer, "Documents", "probe.txt")
        in_folder(explorer, "Pictures", "magenta.png")
        assert explorer.shell.output().count(BWRAP_MISSING) == 1, "said once"
        assert made(explorer) == [], "nothing made, no failure recorded"
        assert not shown_file(explorer, "magenta.png").startswith(str(cache(explorer))), "the icon stays"
        assert "probe pid=" not in explorer.shell.output(), "no thumbnailer ran"
        assert not missing.exists()
