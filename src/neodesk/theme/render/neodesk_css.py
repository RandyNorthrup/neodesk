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
FOCUS_ALPHA = 0.6  # a focused field's outline
SELECTION_ALPHA = 0.45  # selected text in fields
HOVER_ALPHA = 0.06  # a list row under the pointer
SELECTED_ALPHA = 0.28  # the selected row, a pressed or toggled button (accent)
CONTROL_ALPHA = 0.08  # a button's fill (body-text colour)
CONTROL_HOVER_ALPHA = 0.14
CONTROL_RIM_ALPHA = 0.16  # a button's or field's edge
TRACK_ALPHA = 0.16  # an off switch, a slider's or meter's empty track
POPOVER_ALPHA = 0.97  # menus float over anything, so they are nearly opaque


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
/* The keyboard focus ring, on the controls one tabs between only. On every widget (`*`) it also outlined
   containers, flickering around the whole sheet as GTK redrew the text caret, and a text field shows its focus
   with the caret anyway. */
.neodesk-glass button:focus-visible, .neodesk-glass switch:focus-visible, .neodesk-glass check:focus-visible,
.neodesk-glass radio:focus-visible, .neodesk-glass scale:focus-visible {{
  outline: 2px solid {FOCUS_RING.hex}; outline-offset: 2px;
}}

/* GTK's built-in style paints its own greys and blue on every control; on NeoDesk's glass the controls are tints
   of the theme instead, so nothing reads as a grey block. */
.neodesk-glass list, .neodesk-glass listview, .neodesk-glass gridview, .neodesk-glass scrolledwindow,
.neodesk-glass viewport {{ background: transparent; color: inherit; }}
.neodesk-glass row {{ background: transparent; }}
.neodesk-glass row:hover {{ background: {_rgba(theme.light, HOVER_ALPHA)}; }}
.neodesk-glass row:selected {{ background: {_rgba(theme.accent, SELECTED_ALPHA)}; color: {theme.hi.hex}; }}
.neodesk-glass button {{
  background: {_rgba(theme.light, CONTROL_ALPHA)}; border: 1px solid {_rgba(theme.light, CONTROL_RIM_ALPHA)};
  color: {theme.light.hex}; box-shadow: none; text-shadow: none;
}}
.neodesk-glass button:hover {{ background: {_rgba(theme.light, CONTROL_HOVER_ALPHA)}; }}
.neodesk-glass button:active, .neodesk-glass button:checked {{ background: {_rgba(theme.accent, SELECTED_ALPHA)}; }}
.neodesk-glass button:disabled {{ opacity: 0.5; }}
.neodesk-glass entry, .neodesk-glass spinbutton {{
  background: {_rgba(theme.base, FIELD_ALPHA)}; border: 1px solid {_rgba(theme.light, CONTROL_RIM_ALPHA)};
  color: {theme.hi.hex}; box-shadow: none;
}}
.neodesk-glass entry image {{ color: {theme.light.hex}; }}
.neodesk-glass popover > contents, .neodesk-glass popover > arrow {{
  background: {_rgba(theme.deep, POPOVER_ALPHA)}; border: 1px solid {_rgba(theme.light, RIM_ALPHA)};
  color: {theme.light.hex}; box-shadow: none;
}}
.neodesk-glass popover modelbutton:hover, .neodesk-glass popover row:hover {{
  background: {_rgba(theme.light, CONTROL_HOVER_ALPHA)};
}}
.neodesk-glass switch {{ background: {_rgba(theme.light, TRACK_ALPHA)}; border-color: transparent; }}
.neodesk-glass switch slider {{ background: {theme.hi.hex}; border-color: transparent; box-shadow: none; }}
.neodesk-glass scale trough, .neodesk-glass progressbar trough, .neodesk-glass levelbar trough {{
  background: {_rgba(theme.light, TRACK_ALPHA)}; border-color: transparent;
}}
.neodesk-glass levelbar block.empty {{ background: transparent; }}
.neodesk-glass scale slider {{  /* GTK sizes the track from the knob: keep its border, only hide it */
  background: {theme.hi.hex}; border-color: transparent; box-shadow: none;
}}
.neodesk-glass separator {{ background: {_rgba(theme.light, CONTROL_RIM_ALPHA)}; }}

/* GTK's built-in style hard-codes its blue for active controls; on NeoDesk's glass they take the theme accent. */
.neodesk-glass switch:checked {{ background-color: {theme.accent.hex}; border-color: {theme.accent.hex}; }}
.neodesk-glass scale highlight, .neodesk-glass progressbar progress, .neodesk-glass levelbar block.filled {{
  background-color: {theme.accent.hex}; border-color: {theme.accent.hex};
}}
.neodesk-glass check:checked, .neodesk-glass radio:checked {{
  background-color: {theme.accent.hex}; border-color: {theme.accent.hex}; color: {theme.bg.hex};
  background-image: none;  /* GTK paints its checked boxes with a gradient image over the colour */
}}
.neodesk-glass entry:focus-within {{ outline-color: {_rgba(theme.accent, FOCUS_ALPHA)}; }}
.neodesk-glass selection {{ background-color: {_rgba(theme.accent, SELECTION_ALPHA)}; color: {theme.hi.hex}; }}
"""
