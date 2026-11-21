"""Which pictures the viewer steps through: the images in the folder of the one opened, in natural name order."""

import re
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio  # noqa: E402 - must follow gi.require_version

IMAGE_TYPES_PREFIX = "image/"
HIDDEN_PREFIX = "."
_DIGITS = re.compile(r"(\d+)")


def natural_key(name: str) -> list[int | str]:
    """Sort key that orders "img2" before "img10" and ignores case ("B" after "a")."""
    return [int(part) if part.isdigit() else part.lower() for part in _DIGITS.split(name)]


def is_image_name(name: str) -> bool:
    """Whether ``name`` is a visible file whose type, guessed from the name, is an image."""
    if name.startswith(HIDDEN_PREFIX):
        return False
    content_type, _uncertain = Gio.content_type_guess(name, None)
    mime = Gio.content_type_get_mime_type(content_type)
    return mime is not None and mime.startswith(IMAGE_TYPES_PREFIX)


def folder_images(path: str) -> list[str]:
    """The images beside ``path`` (absolute), ``path`` itself always among them, in natural name order.

    A folder that cannot be listed gives just ``path``: the picture asked for is still shown.
    """
    try:
        entries = list(Path(path).parent.iterdir())
    except OSError:
        return [path]
    images = [str(entry) for entry in entries if is_image_name(entry.name)]
    if path not in images:
        images.append(path)
    return sorted(images, key=lambda p: natural_key(Path(p).name))


def stepped(index: int, delta: int, count: int) -> int:
    """The position ``delta`` images on from ``index``, held at the first and the last (no wrapping)."""
    return max(0, min(count - 1, index + delta))
