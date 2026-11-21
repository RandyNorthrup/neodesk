"""Turn the theme's colour literals in a config file into references NeoDesk can re-render.

"Adopting" a file means finding every place it spells one of the current theme's colours and replacing it with a
reference to the token, so a later theme change rewrites only colours and keeps the user's layout. Three reference
styles exist, matching what each format can express:

* template placeholders ``{{accent}}`` (bare ``rrggbb``) and ``{{accent_rgb}}`` (``r, g, b``), re-rendered into a
  copy of the file — for formats without variables (mako, hyprlock, hyprtoolkit, SDDM's QML);
* GTK CSS colour names ``@neodesk_accent`` / ``alpha(@neodesk_accent, a)`` with an ``@import`` of generated
  ``@define-color`` lines — for Waybar;
* Lua expressions ``NEODESK.accent`` with a ``dofile`` of a generated table — for Hyprland's ``hyprland.lua``.

When two tokens share a value (Rose Gold's accent is also its second orb colour), the first name in
:data:`neodesk.theme.model.TOKEN_NAMES` order wins.
"""

import re

from neodesk.theme.model import BLACK, WHITE, Rgb, Theme, ThemeError

PLACEHOLDER = re.compile(r"\{\{([a-z0-9_]+?(?:~[a-z0-9_]+:[0-9.]+)?(?:_rgb)?)\}\}")
# A derived colour: ``{{base~bg:0.44}}`` is ``base`` moved 44% of the way towards ``bg`` (also ``black``/``white``).
DERIVED = re.compile(r"([a-z0-9_]+)~([a-z0-9_]+):([0-9.]+)")
RGB_SUFFIX = "_rgb"
CSS_PREFIX = "neodesk_"
LUA_TABLE = "NEODESK"
_EXTREMES = {"black": BLACK, "white": WHITE}

# Hex colours with six or eight digits (RGBA order for CSS and hyprlang, ARGB order for QML), optionally written with
# hyprlang's escaped double hash.
_HASH_HEX = re.compile(r"(?<![0-9A-Za-z])(#{1,2})([0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?![0-9a-fA-F])")
# hyprlang rgba(rrggbbaa) / rgb(rrggbb)
_HYPR_FUNC = re.compile(r"\b(rgba?)\(([0-9a-fA-F]{6})([0-9a-fA-F]{2})?\)")
# Decimal colour triplets such as the three numbers inside a CSS rgba() call. Digits are ASCII only: ``\d`` also
# matched other scripts' digits, which no colour syntax accepts, and rendered them back as ASCII.
_TRIPLET = re.compile(r"(?<![0-9.])([0-9]{1,3})\s*,\s*([0-9]{1,3})\s*,\s*([0-9]{1,3})(?![0-9.])")
_CSS_HEX = re.compile(r"(?<![0-9A-Za-z#])#([0-9a-fA-F]{6})(?![0-9a-fA-F])")
_CSS_RGBA = re.compile(r"\brgba?\(\s*([0-9]{1,3})\s*,\s*([0-9]{1,3})\s*,\s*([0-9]{1,3})\s*(?:,\s*([0-9.]+)\s*)?\)")
_LUA_STRING = re.compile(r"\"(rgba?)\(([0-9a-fA-F]{6})([0-9a-fA-F]{2})?\)\"")


def _by_hex(theme: Theme) -> dict[str, str]:
    mapping: dict[str, str] = {}
    for name, colour in theme.tokens().items():
        mapping.setdefault(colour.bare, name)
    return mapping


def _by_triplet(theme: Theme) -> dict[tuple[int, int, int], str]:
    mapping: dict[tuple[int, int, int], str] = {}
    for name, colour in theme.tokens().items():
        mapping.setdefault(colour.channels, name)
    return mapping


def adopt_template(text: str, theme: Theme) -> str:
    """``text`` with the theme's colour literals replaced by template placeholders."""
    hexes, triplets = _by_hex(theme), _by_triplet(theme)

    def hash_hex(match: re.Match[str]) -> str:
        hashes, digits = match.group(1), match.group(2).lower()
        if len(digits) == len("rrggbb"):
            name = hexes.get(digits)
            return f"{hashes}{{{{{name}}}}}" if name else match.group(0)
        rgba_name, argb_name = hexes.get(digits[:6]), hexes.get(digits[2:])
        if rgba_name:
            return f"{hashes}{{{{{rgba_name}}}}}{digits[6:]}"
        if argb_name:
            return f"{hashes}{digits[:2]}{{{{{argb_name}}}}}"
        return match.group(0)

    def hypr_func(match: re.Match[str]) -> str:
        name = hexes.get(match.group(2).lower())
        return f"{match.group(1)}({{{{{name}}}}}{match.group(3) or ''})" if name else match.group(0)

    def triplet(match: re.Match[str]) -> str:
        name = triplets.get((int(match.group(1)), int(match.group(2)), int(match.group(3))))
        return f"{{{{{name}{RGB_SUFFIX}}}}}" if name else match.group(0)

    return _TRIPLET.sub(triplet, _HYPR_FUNC.sub(hypr_func, _HASH_HEX.sub(hash_hex, text)))


def _mix_amount(text: str) -> float | None:
    """A mix amount from 0 to 1; None for anything else ("1.5", or "0.5.5", which the pattern lets through)."""
    try:
        amount = float(text)
    except ValueError:
        return None
    return amount if 0 <= amount <= 1 else None


def render_template(template: str, theme: Theme) -> str:
    """Fill a template's placeholders from ``theme``; unknown placeholders are an error."""
    tokens = theme.tokens()

    def colour_of(name: str) -> Rgb:
        if name in tokens:
            return tokens[name]
        if name in _EXTREMES:
            return _EXTREMES[name]
        msg = f"unknown colour {name!r} in a placeholder (known: {', '.join(tokens)}, black, white)"
        raise ThemeError(msg)

    def fill(match: re.Match[str]) -> str:
        key = match.group(1)
        spec = key.removesuffix(RGB_SUFFIX)
        derived = DERIVED.fullmatch(spec)
        if derived:
            amount = _mix_amount(derived.group(3))
            if amount is None:
                msg = f"mix amount must be 0-1 in {{{{{key}}}}}"
                raise ThemeError(msg)
            colour = colour_of(derived.group(1)).mix(colour_of(derived.group(2)), amount)
        elif spec in tokens:
            colour = tokens[spec]
        else:
            msg = f"unknown placeholder {{{{{key}}}}} (known: {', '.join(tokens)})"
            raise ThemeError(msg)
        return colour.triplet if key.endswith(RGB_SUFFIX) else colour.bare

    return PLACEHOLDER.sub(fill, template)


def placeholders(template: str) -> set[str]:
    """Every placeholder name used in ``template``."""
    return set(PLACEHOLDER.findall(template))


def adopt_css(text: str, theme: Theme) -> str:
    """GTK CSS with the theme's colours replaced by ``@neodesk_*`` names."""
    hexes, triplets = _by_hex(theme), _by_triplet(theme)

    def hex_colour(match: re.Match[str]) -> str:
        name = hexes.get(match.group(1).lower())
        return f"@{CSS_PREFIX}{name}" if name else match.group(0)

    def rgba(match: re.Match[str]) -> str:
        name = triplets.get((int(match.group(1)), int(match.group(2)), int(match.group(3))))
        if name is None:
            return match.group(0)
        alpha = match.group(4)
        return f"alpha(@{CSS_PREFIX}{name}, {alpha})" if alpha is not None else f"@{CSS_PREFIX}{name}"

    return _CSS_RGBA.sub(rgba, _CSS_HEX.sub(hex_colour, text))


def css_definitions(theme: Theme) -> str:
    """``@define-color`` lines for every token."""
    lines = [f"/* Generated by NeoDesk for the {theme.name} theme. Do not edit: run `neodesk theme apply`. */"]
    lines += [f"@define-color {CSS_PREFIX}{name} {colour.hex};" for name, colour in theme.tokens().items()]
    return "\n".join(lines) + "\n"


def adopt_lua(text: str, theme: Theme) -> str:
    """Lua with quoted hyprlang colours of the theme replaced by expressions over ``NEODESK``."""
    hexes = _by_hex(theme)

    def string(match: re.Match[str]) -> str:
        name = hexes.get(match.group(2).lower())
        if name is None:
            return match.group(0)
        return f'("{match.group(1)}(" .. {LUA_TABLE}.{name} .. "{match.group(3) or ""})")'

    return _LUA_STRING.sub(string, text)


def lua_table(theme: Theme) -> str:
    """A Lua chunk returning ``{token = "rrggbb", …}``."""
    lines = [f"-- Generated by NeoDesk for the {theme.name} theme. Do not edit: run `neodesk theme apply`.", "return {"]
    lines += [f'  {name} = "{colour.bare}",' for name, colour in theme.tokens().items()]
    return "\n".join([*lines, "}"]) + "\n"


def rgb_of(theme: Theme, name: str) -> Rgb:
    """The token ``name`` of ``theme``."""
    tokens = theme.tokens()
    if name not in tokens:
        msg = f"unknown token {name!r}"
        raise ThemeError(msg)
    return tokens[name]
