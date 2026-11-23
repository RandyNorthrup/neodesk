"""PNG files read in the test process, without starting a process per image.

GdkPixbuf 2.44 decodes through glycin, which starts a sandboxed loader process (bwrap and glycin-image-rs) for every
image and keeps it running long after the pixbuf is gone: every PNG a test compared left three processes behind (the
session guard in ``tests/conftest.py`` found them). GTK decodes PNG itself, in process, with libpng; the pixels are
downloaded in the file's own channel layout, so the bytes are exactly what the file holds (as GdkPixbuf gave them).
"""

from pathlib import Path

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gdk, GdkPixbuf  # noqa: E402 - must follow gi.require_version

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
