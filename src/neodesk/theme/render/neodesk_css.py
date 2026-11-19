"""CSS for NeoDesk's own GTK 4 surfaces, from theme tokens.

The glass panel opacities are not cosmetic: they are the lowest values at which every theme's body text and
accent text keep WCAG AA contrast (4.5:1) even over a pure white wallpaper (tests/unit/test_theme_contrast.py).
"""

from neodesk.theme.model import Rgb, Theme

# (token, opacity) stops of the glass panel gradient, top to bottom, at the lowest allowed glass opacity.
GLASS_STOPS = (("glass", 0.88), ("deep", 0.86), ("bg", 0.88))
DEFAULT_BLUR_PX = 22
DEFAULT_RADIUS_PX = 24
GLASS_ANGLE_DEG = 170
RIM_ALPHA = 0.32
FIELD_ALPHA = 0.85
FOCUS_RING = Rgb(255, 255, 255)


def _rgba(colour: Rgb, alpha: float) -> str:
    return f"rgba({colour.triplet}, {alpha:g})"


def stops_for(opacity: float) -> tuple[tuple[str, float], ...]:
    """The gradient stops at glass ``opacity``: every stop is raised by the same amount above the AA minimum."""
    lift = max(0.0, opacity - GLASS_STOPS[0][1])
    return tuple((name, min(1.0, round(alpha + lift, 3))) for name, alpha in GLASS_STOPS)


def render(
    theme: Theme, opacity: float = GLASS_STOPS[0][1], blur_px: int = DEFAULT_BLUR_PX, radius_px: int = DEFAULT_RADIUS_PX
) -> str:
    """The stylesheet: theme colours as CSS custom properties plus the shared glass classes."""
    tokens = theme.tokens()
    glass = stops_for(opacity)
    stops = ", ".join(
        f"{_rgba(tokens[name], alpha)} {round(i * 100 / (len(glass) - 1))}%" for i, (name, alpha) in enumerate(glass)
    )
    blur = f"\n  backdrop-filter: blur({blur_px}px);" if blur_px else ""
    variables = "\n".join(f"  --neodesk-{name.replace('_', '-')}: {colour.hex};" for name, colour in tokens.items())
    return f"""/* NeoDesk — {theme.name} */
window {{
{variables}
}}

.neodesk-glass {{
  background: linear-gradient({GLASS_ANGLE_DEG}deg, {stops});{blur}
  border: 1px solid {_rgba(theme.light, RIM_ALPHA)};
  color: {theme.light.hex};
}}

.neodesk-glass .heading {{ color: {theme.hi.hex}; font-weight: bold; }}
.neodesk-glass .accent-text {{ color: {theme.accent_text.hex}; }}
.neodesk-sheet {{ border-radius: {radius_px}px; }}
.neodesk-field {{ background: {_rgba(theme.base, FIELD_ALPHA)}; color: {theme.hi.hex}; }}
.neodesk-glass *:focus-visible {{ outline: 2px solid {FOCUS_RING.hex}; outline-offset: 2px; }}
"""
