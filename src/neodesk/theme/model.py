"""Theme tokens and the colour arithmetic every renderer shares.

A theme is a small TOML file (see ``builtin/``) with eight named colours and four orb colours. Renderers only ever
see a validated :class:`Theme`; nothing else in NeoDesk hard-codes a palette.
"""

import re
import tomllib
from dataclasses import dataclass
from importlib import resources
from typing import Self

from neodesk import config

HEX_COLOR = re.compile(r"#[0-9a-fA-F]{6}")
TOKEN_NAMES = ("accent", "accent_text", "light", "hi", "deep", "base", "bg", "glass")
ORB_COUNT = 4
CHANNEL_MAX = 255
# WCAG 2.x relative luminance constants.
_LINEAR_THRESHOLD = 0.04045
_LINEAR_SCALE = 12.92
_GAMMA_OFFSET = 0.055
_GAMMA_SCALE = 1.055
_GAMMA = 2.4
_LUMA = (0.2126, 0.7152, 0.0722)
_CONTRAST_OFFSET = 0.05


class ThemeError(ValueError):
    """A theme file is missing, malformed or has an invalid colour."""


@dataclass(frozen=True)
class Rgb:
    """An opaque sRGB colour with 0-255 channels."""

    r: int
    g: int
    b: int

    @classmethod
    def parse(cls, text: str) -> Self:
        """Parse ``#rrggbb``."""
        if not HEX_COLOR.fullmatch(text):
            msg = f"expected a colour like #b76e79, got {text!r}"
            raise ThemeError(msg)
        return cls(int(text[1:3], 16), int(text[3:5], 16), int(text[5:7], 16))

    @property
    def hex(self) -> str:
        """``#rrggbb`` (lower case)."""
        return f"#{self.r:02x}{self.g:02x}{self.b:02x}"

    @property
    def bare(self) -> str:
        """``rrggbb`` without the ``#`` (hyprlang ``rgba(rrggbbaa)``, QML ``#aarrggbb``)."""
        return self.hex[1:]

    @property
    def triplet(self) -> str:
        """``r, g, b`` as used inside CSS ``rgba()``."""
        return f"{self.r}, {self.g}, {self.b}"

    def mix(self, other: Rgb, amount: float) -> Rgb:
        """This colour moved ``amount`` (0-1) of the way towards ``other``."""
        return Rgb(*(round(a + (b - a) * amount) for a, b in zip(self.channels, other.channels, strict=True)))

    def over(self, backdrop: Rgb, alpha: float) -> Rgb:
        """This colour at ``alpha`` composited over an opaque ``backdrop``."""
        return backdrop.mix(self, alpha)

    @property
    def channels(self) -> tuple[int, int, int]:
        """(r, g, b)."""
        return (self.r, self.g, self.b)

    @property
    def luminance(self) -> float:
        """WCAG relative luminance."""

        def linear(channel: int) -> float:
            c = channel / CHANNEL_MAX
            return c / _LINEAR_SCALE if c <= _LINEAR_THRESHOLD else ((c + _GAMMA_OFFSET) / _GAMMA_SCALE) ** _GAMMA

        return sum(weight * linear(c) for weight, c in zip(_LUMA, self.channels, strict=True))


BLACK = Rgb(0, 0, 0)
WHITE = Rgb(CHANNEL_MAX, CHANNEL_MAX, CHANNEL_MAX)


def contrast(a: Rgb, b: Rgb) -> float:
    """WCAG contrast ratio between two opaque colours (1-21)."""
    light, dark = sorted((a.luminance, b.luminance), reverse=True)
    return (light + _CONTRAST_OFFSET) / (dark + _CONTRAST_OFFSET)


@dataclass(frozen=True)
class Theme:
    """A validated theme."""

    key: str
    name: str
    accent: Rgb
    accent_text: Rgb
    light: Rgb
    hi: Rgb
    deep: Rgb
    base: Rgb
    bg: Rgb
    glass: Rgb
    orb: tuple[Rgb, Rgb, Rgb, Rgb]

    def tokens(self) -> dict[str, Rgb]:
        """Every named colour (orb colours as ``orb1``-``orb4``), for literal adoption and templates."""
        named = {name: getattr(self, name) for name in TOKEN_NAMES}
        return named | {f"orb{i}": colour for i, colour in enumerate(self.orb, start=1)}


def parse(key: str, text: str) -> Theme:
    """Build a Theme from TOML ``text``."""
    try:
        raw = tomllib.loads(text)
    except tomllib.TOMLDecodeError as err:
        msg = f"theme {key!r}: not valid TOML: {err}"
        raise ThemeError(msg) from err
    colors = raw.get("colors")
    name = raw.get("name")
    if not isinstance(name, str) or not isinstance(colors, dict):
        msg = f"theme {key!r}: needs a name and a [colors] table"
        raise ThemeError(msg)
    missing = [token for token in (*TOKEN_NAMES, "orb") if token not in colors]
    unknown = sorted(set(colors) - {*TOKEN_NAMES, "orb"})
    if missing or unknown:
        msg = f"theme {key!r}: missing colours {missing}, unknown colours {unknown}"
        raise ThemeError(msg)
    orb = colors["orb"]
    if not isinstance(orb, list) or len(orb) != ORB_COUNT:
        msg = f"theme {key!r}: orb needs exactly {ORB_COUNT} colours"
        raise ThemeError(msg)
    try:
        values = {token: Rgb.parse(colors[token]) for token in TOKEN_NAMES}
        orb_colours = tuple(Rgb.parse(c) for c in orb)
    except (ThemeError, TypeError) as err:
        msg = f"theme {key!r}: {err}"
        raise ThemeError(msg) from err
    return Theme(key=key, name=name, orb=(orb_colours[0], orb_colours[1], orb_colours[2], orb_colours[3]), **values)


def builtin(key: str) -> Theme:
    """One of the built-in themes by key (``rose-gold``, ``slate``, …)."""
    if key not in config.THEME_NAMES:
        msg = f"unknown theme {key!r} (known: {', '.join(config.THEME_NAMES)})"
        raise ThemeError(msg)
    text = resources.files("neodesk.theme.builtin").joinpath(f"{key}.toml").read_text(encoding="utf-8")
    return parse(key, text)


def all_builtin() -> list[Theme]:
    """Every built-in theme in their documented order."""
    return [builtin(key) for key in config.THEME_NAMES]
