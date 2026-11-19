"""Recolour the default (blue) folder icons of Papirus into the theme's accent.

Papirus draws its default folders with three blues; the explicit colour variants (``folder-red-…``) and every
non-folder icon are left alone. The 16 px set uses CSS colour classes instead of fixed fills.
"""

import re

from neodesk.theme.model import BLACK, Theme

PAPIRUS_FACE = "#5294e2"
PAPIRUS_SHADE = "#4877b1"
PAPIRUS_DEEP = "#1d344f"
SHADE_TOWARDS_BLACK = 0.22
DEEP_TOWARDS_BLACK = 0.68
COLOUR_VARIANTS = frozenset(
    {
        "adwaita",
        "black",
        "blue",
        "bluegrey",
        "breeze",
        "brown",
        "carmine",
        "cyan",
        "darkcyan",
        "deeporange",
        "green",
        "grey",
        "indigo",
        "magenta",
        "nordic",
        "orange",
        "palebrown",
        "paleorange",
        "pink",
        "red",
        "teal",
        "violet",
        "white",
        "yaru",
        "yellow",
    }
)
SMALL_SIZES = frozenset({"16x16", "16x16@2x", "18x18", "18x18@2x"})
_CLASS_COLOUR = re.compile(r"(\.ColorScheme-(Text|Highlight)\s*\{\s*color:\s*)#[0-9a-fA-F]{6}")


def is_colour_variant(stem: str) -> bool:
    """Whether an icon name is one of Papirus's explicit colour variants (kept as they are)."""
    return any(part in COLOUR_VARIANTS for part in stem.split("-")[1:])


def recolour(svg: str, size_dir: str, theme: Theme) -> str | None:
    """The recoloured SVG, or None when the icon has nothing to recolour."""
    if size_dir in SMALL_SIZES:

        def by_class(match: re.Match[str]) -> str:
            colour = theme.light if match.group(2) == "Text" else theme.accent
            return match.group(1) + colour.hex

        result = _CLASS_COLOUR.sub(by_class, svg)
    else:
        lowered = svg.replace(PAPIRUS_FACE.upper(), PAPIRUS_FACE).replace(PAPIRUS_SHADE.upper(), PAPIRUS_SHADE)
        if PAPIRUS_FACE not in lowered:
            return None
        result = (
            lowered.replace(PAPIRUS_FACE, theme.accent.hex)
            .replace(PAPIRUS_SHADE, theme.accent.mix(BLACK, SHADE_TOWARDS_BLACK).hex)
            .replace(PAPIRUS_DEEP, theme.accent.mix(BLACK, DEEP_TOWARDS_BLACK).hex)
        )
    return result if result != svg else None
