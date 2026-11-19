"""Choosing the wallpaper: validation, per-monitor images and the slideshow (pure; the surface draws it)."""

import re
import time
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

from neodesk import config
from neodesk.settings.controls import SettingError

IMAGE_SUFFIXES = frozenset({".png", ".jpg", ".jpeg", ".webp"})
COLOUR = re.compile(r"#[0-9a-fA-F]{6}")
SECONDS_PER_MINUTE = 60


@dataclass(frozen=True)
class Background:
    """What one monitor shows."""

    image: Path | None  # None: the plain colour
    colour: str
    fit: str


def check_image(value: str, home: Path) -> Path:
    """An existing image file, or SettingError."""
    try:
        path = config.expand_home(value, home)
    except config.ConfigError as err:
        raise SettingError(str(err)) from err
    if not path.is_file() or path.suffix.lower() not in IMAGE_SUFFIXES:
        msg = f"{value} is not a PNG, JPEG or WebP image"
        raise SettingError(msg)
    return path


def check_colour(value: str) -> str:
    """A #rrggbb colour, or SettingError."""
    if not COLOUR.fullmatch(value.strip()):
        msg = f"{value} is not a colour like #0d0809"
        raise SettingError(msg)
    return value.strip().lower()


def per_monitor(entries: Sequence[str], home: Path) -> dict[str, Path]:
    """OUTPUT=path entries (unreadable ones are skipped: a removed file must not blank the screen)."""
    found = {}
    for entry in entries:
        output, _, value = entry.partition("=")
        if output and value:
            try:
                found[output.strip()] = check_image(value.strip(), home)
            except SettingError:
                continue
    return found


def slideshow(folder: str, home: Path) -> list[Path]:
    """Images in the slideshow folder, in name order."""
    if not folder:
        return []
    try:
        root = config.expand_home(folder, home)
        return sorted(p for p in root.iterdir() if p.is_file() and p.suffix.lower() in IMAGE_SUFFIXES)
    except OSError, config.ConfigError:
        return []


def background(settings: config.WallpaperConfig, output: str, home: Path, now: float | None = None) -> Background:
    """What ``output`` shows at ``now``."""
    if settings.mode == "colour":
        return Background(None, settings.colour, settings.fit)
    specific = per_monitor(settings.per_monitor, home).get(output)
    if specific is not None:
        return Background(specific, settings.colour, settings.fit)
    images = slideshow(settings.slideshow_folder, home)
    if images:
        moment = time.time() if now is None else now
        index = int(moment // (settings.slideshow_minutes * SECONDS_PER_MINUTE)) % len(images)
        return Background(images[index], settings.colour, settings.fit)
    if settings.image:
        try:
            return Background(check_image(settings.image, home), settings.colour, settings.fit)
        except SettingError:
            return Background(None, settings.colour, settings.fit)
    return Background(None, settings.colour, settings.fit)


HYPRLOCK_BLOCK = re.compile(r"(?ms)^(?P<head>\s*background\s*\{)(?P<body>.*?)(?P<tail>^\s*\})")
PATH_LINE = re.compile(r"(?m)^(?P<indent>\s*)path\s*=.*$")


def with_lock_image(conf: str, image: Path) -> str:
    """The hyprlock config text with its (first) background block showing ``image``."""
    match = HYPRLOCK_BLOCK.search(conf)
    if match is None:
        return conf.rstrip("\n") + f"\n\nbackground {{\n    path = {image}\n}}\n"
    body = match["body"]
    if PATH_LINE.search(body):
        body = PATH_LINE.sub(lambda m: f"{m['indent']}path = {image}", body, count=1)
    else:
        body = f"\n    path = {image}" + body
    return conf[: match.start("body")] + body + conf[match.end("body") :]


def lock_image(conf: str) -> str:
    """The image path in the background block ('' for none)."""
    match = HYPRLOCK_BLOCK.search(conf)
    found = PATH_LINE.search(match["body"]) if match else None
    return found.group(0).split("=", 1)[1].strip() if found else ""
