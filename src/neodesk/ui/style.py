"""Install NeoDesk's theme stylesheet on the display and swap it when the theme changes."""

from typing import TYPE_CHECKING

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config  # noqa: E402
from neodesk.theme.render import neodesk_css  # noqa: E402

if TYPE_CHECKING:
    from neodesk.theme import model

# Shared widget styling that does not depend on the theme's colours. Rules for buttons on the glass start with
# .neodesk-glass so they outrank the theme stylesheet's general `.neodesk-glass button` (same provider).
BASE_CSS = """
window.neodesk-surface { background: transparent; }
.neodesk-scrim { background: rgba(0, 0, 0, 0.35); }
.neodesk-sheet { padding: 24px 28px; }
.neodesk-glass .neodesk-tile {
  border-radius: 16px; padding: 8px; min-width: 96px; background: transparent; border: none;
}
.neodesk-glass .neodesk-tile:hover, .neodesk-glass .neodesk-tile:focus-visible {
  background: rgba(255, 255, 255, 0.08);
}
.neodesk-tile label { font-size: 12px; }
.neodesk-glass .neodesk-chip { border-radius: 999px; padding: 4px 12px; font-size: 12px; background: transparent; }
.neodesk-glass .neodesk-chip:checked { font-weight: bold; }
.neodesk-menu { border-radius: 14px; padding: 6px; }
.neodesk-glass.neodesk-menu button { border-radius: 9px; padding: 8px 10px; background: transparent; border: none; }
.neodesk-glass.neodesk-menu button:hover { background: rgba(255, 255, 255, 0.08); }
.reduced-motion, .reduced-motion * { transition: none; animation: none; }
"""


class Stylesheet:
    """The display-wide provider; ``use`` swaps in another theme's colours."""

    def __init__(self, theme: model.Theme, look: config.AppearanceConfig | None = None) -> None:
        """Install the stylesheet for ``theme`` (and the glass ``look``) on the default display."""
        display = Gdk.Display.get_default()
        if display is None:
            msg = "no display: NeoDesk surfaces need the graphical session"
            raise RuntimeError(msg)
        # Every NeoDesk theme is light text on dark glass, so GTK's own widget styling (buttons, entries, menus)
        # must be its dark variant whatever the desktop's colour scheme is; with the light variant, button and
        # label text is dark on the dark glass and entries are white.
        settings = Gtk.Settings.get_for_display(display)
        settings.props.gtk_interface_color_scheme = Gtk.InterfaceColorScheme.DARK
        # GTK fades the text caret in and out on every display frame, so a window with a focused field (every
        # NeoDesk panel opens with its search focused) redraws ~55 times a second while nothing changes. On glass
        # each of those frames makes the compositor re-blur everything behind the panel, which starved scrolling
        # and opening (frames of 25-50 ms). The caret stays, steady.
        settings.props.gtk_cursor_blink = False
        self.provider = Gtk.CssProvider()
        self.theme = theme
        self.look = look or config.AppearanceConfig()
        self._load()
        Gtk.StyleContext.add_provider_for_display(display, self.provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

    def use(self, theme: model.Theme, look: config.AppearanceConfig | None = None) -> None:
        """Restyle every NeoDesk surface with ``theme`` (and a new glass ``look``, if given)."""
        self.theme = theme
        self.look = look or self.look
        self._load()

    def _load(self) -> None:
        css = neodesk_css.render(self.theme, self.look.glass_opacity, self.look.glass_blur, self.look.corner_radius)
        self.provider.load_from_string(BASE_CSS + css)
