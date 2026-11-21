"""The bar and its flyouts in the configured theme.

Their CSS is written in Rose Gold, the theme they were recreated in, so Rose Gold shows exactly what the owner's
Waybar and desktop-menus showed. For another theme every colour moves with the Rose Gold token nearest to it: a token
colour becomes the other theme's token, and a colour near one (a lighter or darker shade of it) keeps its offset from
it. White, black and the warning red mean the same in every theme and stay as they are.

All the bar's CSS goes through :func:`install`, which keeps each provider, so a theme change while the bar runs
(``[appearance] theme`` in the config) recolours everything at once. The warm host's recreations (the key OSD, the
window switcher, the power menu) and the image viewer go through it the same way.
"""

import re
from dataclasses import dataclass, field

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.theme import model  # noqa: E402

SOURCE_THEME = "rose-gold"
TOKENS = ("accent", "accent_text", "light", "hi", "deep", "base", "bg", "glass")  # the orb colours are not CSS
FIXED = frozenset({(255, 255, 255), (0, 0, 0), (232, 115, 124)})  # white, black, the warning red
CHANNEL_MAX = 255
_HEX = re.compile(r"#([0-9a-fA-F]{6})(?![0-9a-fA-F])")
_RGB = re.compile(r"\b(rgba?)\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})")

type Rgb = tuple[int, int, int]


def _palette(theme: model.Theme) -> dict[str, Rgb]:
    tokens = theme.tokens()
    return {name: tokens[name].channels for name in TOKENS}


def _move(colour: Rgb, source: dict[str, Rgb], target: dict[str, Rgb]) -> Rgb:
    if colour in FIXED:
        return colour
    nearest = min(source, key=lambda name: sum((a - b) ** 2 for a, b in zip(colour, source[name], strict=True)))
    moved = (t + c - s for t, c, s in zip(target[nearest], colour, source[nearest], strict=True))
    r, g, b = (max(0, min(CHANNEL_MAX, channel)) for channel in moved)
    return r, g, b


def colour(rgb: Rgb, theme: model.Theme) -> Rgb:
    """One colour (written in Rose Gold) in ``theme``'s colours."""
    if theme.key == SOURCE_THEME:
        return rgb
    return _move(rgb, _palette(model.builtin(SOURCE_THEME)), _palette(theme))


def recolour(css: str, theme: model.Theme) -> str:
    """``css`` (written in Rose Gold) in ``theme``'s colours; Rose Gold itself is returned unchanged."""
    if theme.key == SOURCE_THEME:
        return css
    source, target = _palette(model.builtin(SOURCE_THEME)), _palette(theme)

    def hex_colour(match: re.Match[str]) -> str:
        digits = match.group(1)
        r, g, b = _move((int(digits[0:2], 16), int(digits[2:4], 16), int(digits[4:6], 16)), source, target)
        return f"#{r:02x}{g:02x}{b:02x}"

    def rgb_colour(match: re.Match[str]) -> str:
        r, g, b = _move((int(match.group(2)), int(match.group(3)), int(match.group(4))), source, target)
        return f"{match.group(1)}({r}, {g}, {b}"

    return _RGB.sub(rgb_colour, _HEX.sub(hex_colour, css))


@dataclass
class _Installed:
    theme: model.Theme
    providers: list[tuple[Gtk.CssProvider, str]] = field(default_factory=list)
    keys: set[tuple[Gdk.Display, str]] = field(default_factory=set)


_state = _Installed(model.builtin(SOURCE_THEME))


def install(display: Gdk.Display, key: str, css: str, priority: int = Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION) -> None:
    """Add ``css`` for ``display`` in the current theme, once per ``key`` (each part of the bar has its own)."""
    if (display, key) in _state.keys:
        return
    provider = Gtk.CssProvider()
    provider.load_from_string(recolour(css, _state.theme))
    Gtk.StyleContext.add_provider_for_display(display, provider, priority)
    _state.providers.append((provider, css))
    _state.keys.add((display, key))


def use(theme: model.Theme) -> None:
    """Show the bar in ``theme`` from now on, recolouring everything already installed."""
    if theme.key == _state.theme.key:
        return
    _state.theme = theme
    for provider, css in _state.providers:
        provider.load_from_string(recolour(css, theme))


def current() -> model.Theme:
    """The theme the bar shows."""
    return _state.theme
