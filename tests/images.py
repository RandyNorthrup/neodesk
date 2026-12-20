# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""PNG files read and written in the test process, without starting a process per image.

GdkPixbuf 2.44 decodes and encodes through glycin, which starts a sandboxed loader process (bwrap, glycin-image-rs) per
image and keeps it running long after the pixbuf is gone: every PNG a test compared left three processes behind (the
session guard in ``tests/conftest.py`` found them). GTK decodes PNG itself, in process, with libpng; the pixels are
downloaded in the file's own channel layout, so the bytes are exactly what the file holds (as GdkPixbuf gave them),
and GTK writes PNG itself too.
"""

from pathlib import Path

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gdk, GdkPixbuf, GLib  # noqa: E402 - must follow gi.require_version

BITS = 8
FORMATS = {False: Gdk.MemoryFormat.R8G8B8, True: Gdk.MemoryFormat.R8G8B8A8}


def _has_alpha(texture: Gdk.Texture) -> bool:
    nick = texture.get_format().value_nick.replace("premultiplied", "")
    return "a" in nick


def load_png(path: Path) -> GdkPixbuf.Pixbuf:
    """The PNG at ``path`` as a pixbuf: RGB, or RGBA (not premultiplied) when the file has an alpha channel."""
    texture = Gdk.Texture.new_from_filename(str(path))
    alpha = _has_alpha(texture)
    downloader = Gdk.TextureDownloader.new(texture)
    downloader.set_format(FORMATS[alpha])
    pixels, stride = downloader.download_bytes()
    return GdkPixbuf.Pixbuf.new_from_bytes(
        pixels, GdkPixbuf.Colorspace.RGB, alpha, BITS, texture.get_width(), texture.get_height(), stride
    )


def save_png(width: int, height: int, rgb: bytes, path: Path) -> None:
    """Plain RGB pixels (rows of ``width`` * 3 bytes) as a PNG file, written by GTK in process."""
    pixels = GLib.Bytes.new(rgb)
    texture = Gdk.MemoryTexture.new(width, height, Gdk.MemoryFormat.R8G8B8, pixels, width * 3)
    path.parent.mkdir(parents=True, exist_ok=True)
    if not texture.save_to_png(str(path)):
        msg = f"could not write {path}"
        raise OSError(msg)
