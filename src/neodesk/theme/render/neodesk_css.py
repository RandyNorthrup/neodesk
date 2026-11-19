"""CSS for NeoDesk's own GTK 4 surfaces, from theme tokens.

The glass panel opacities are not cosmetic: they are the lowest values at which every theme's body text and
accent text keep WCAG AA contrast (4.5:1) even over a pure white wallpaper (tests/unit/test_theme_contrast.py).
"""

from neodesk.theme.model import Rgb, Theme

# (token, opacity) stops of the glass panel gradient, top to bottom.
GLASS_STOPS = (("glass", 0.88), ("deep", 0.86), ("bg", 0.88))
GLASS_ANGLE_DEG = 170
RIM_ALPHA = 0.32
FIELD_ALPHA = 0.85
FOCUS_RING = Rgb(255, 255, 255)


def _rgba(colour: Rgb, alpha: float) -> str:
    return f"rgba({colour.triplet}, {alpha:g})"


def render(theme: Theme) -> str:
    """The stylesheet: theme colours as CSS custom properties plus the shared glass classes."""
    tokens = theme.tokens()
    stops = ", ".join(
        f"{_rgba(tokens[name], alpha)} {round(i * 100 / (len(GLASS_STOPS) - 1))}%"
        for i, (name, alpha) in enumerate(GLASS_STOPS)
    )
    variables = "\n".join(f"  --neodesk-{name.replace('_', '-')}: {colour.hex};" for name, colour in tokens.items())
    return f"""/* NeoDesk — {theme.name} */
window {{
{variables}
}}

.neodesk-glass {{
  background: linear-gradient({GLASS_ANGLE_DEG}deg, {stops});
  border: 1px solid {_rgba(theme.light, RIM_ALPHA)};
  color: {theme.light.hex};
}}

.neodesk-glass .heading {{ color: {theme.hi.hex}; font-weight: bold; }}
.neodesk-glass .accent-text {{ color: {theme.accent_text.hex}; }}
.neodesk-field {{ background: {_rgba(theme.base, FIELD_ALPHA)}; color: {theme.hi.hex}; }}
.neodesk-glass *:focus-visible {{ outline: 2px solid {FOCUS_RING.hex}; outline-offset: 2px; }}
"""
