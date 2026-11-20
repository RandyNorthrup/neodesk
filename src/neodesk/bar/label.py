"""The bar's text, drawn glyph for glyph as Waybar (GTK 3) drew it.

GTK 3 hinted glyph metrics and put every glyph on a whole pixel. GTK 4 places glyphs at fractional positions, and
a ``Gtk.Label`` takes its text settings from its display, for the whole process (the flyouts in this process must
keep GTK 4's rendering). So the bar's text is this small widget: it lays its text out in a Pango context of its
own, set up exactly as GTK 4 sets one up when asked for manual font rendering (``gtk_widget_update_pango_context``:
the desktop's hinting style and antialiasing from the GTK settings, hinted metrics, glyphs rounded to pixels), and
hands the layout to GTK's renderer. Font and colour still come from the bar's CSS: the widget's CSS name is
``label``.
"""

from typing import override

import cairo
import gi

gi.require_version("Graphene", "1.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Pango", "1.0")
gi.require_version("PangoCairo", "1.0")
from gi.repository import Graphene, Gtk, Pango, PangoCairo  # noqa: E402 - must follow gi.require_version

HINT_STYLES = {
    "hintnone": cairo.HINT_STYLE_NONE,
    "hintslight": cairo.HINT_STYLE_SLIGHT,
    "hintmedium": cairo.HINT_STYLE_MEDIUM,
    "hintfull": cairo.HINT_STYLE_FULL,
}
HINTING_ON = 1  # gtk-xft-hinting: 0 off, 1 on, -1 default


def gtk3_font_options(settings: Gtk.Settings) -> cairo.FontOptions:
    """The font options GTK 4 derives from its settings (``settings_update_font_options``), metrics hinted."""
    props = settings.props
    options = cairo.FontOptions()
    options.set_hint_metrics(cairo.HINT_METRICS_ON)
    hinting = props.gtk_xft_hinting
    if hinting == 0:
        options.set_hint_style(cairo.HINT_STYLE_NONE)
    elif hinting == HINTING_ON:
        options.set_hint_style(HINT_STYLES.get(props.gtk_xft_hintstyle or "", cairo.HINT_STYLE_DEFAULT))
    options.set_antialias(cairo.ANTIALIAS_NONE if props.gtk_xft_antialias == 0 else cairo.ANTIALIAS_GRAY)
    return options


class BarLabel(Gtk.Widget):
    """A line of text drawn like Waybar's; ``label`` is its text."""

    __gtype_name__ = "NeodeskBarLabel"

    def __init__(self, text: str = "", css_classes: list[str] | None = None) -> None:
        """A label showing ``text``."""
        super().__init__(css_classes=css_classes or [], accessible_role=Gtk.AccessibleRole.LABEL)
        self._text = ""
        self._layout: Pango.Layout | None = None
        self._serial = -1  # of the widget's own Pango context: GTK bumps it when the font or the settings change
        self.set_label(text)

    def get_label(self) -> str:
        """The text shown."""
        return self._text

    def set_label(self, text: str) -> None:
        """Show ``text`` (nothing is redone when it is the same)."""
        if text == self._text and self._layout is not None:
            return
        self._text = text
        self._layout = None
        self.update_property([Gtk.AccessibleProperty.LABEL], [text])
        self.queue_resize()

    def layout(self) -> Pango.Layout:
        """The text laid out as GTK 3 laid it out (rebuilt only when the text, font or settings changed)."""
        own = self.get_pango_context()
        if self._layout is not None and own.get_serial() == self._serial:
            return self._layout
        font_map = own.get_font_map() or PangoCairo.FontMap.get_default()
        context = font_map.create_context()
        font = own.get_font_description()
        if font is not None:
            context.set_font_description(font)
        context.set_base_dir(own.get_base_dir())
        context.set_language(own.get_language())
        PangoCairo.context_set_resolution(context, PangoCairo.context_get_resolution(own))
        PangoCairo.context_set_font_options(context, gtk3_font_options(self.get_settings()))
        context.set_round_glyph_positions(True)
        layout = Pango.Layout.new(context)
        layout.set_text(self._text, -1)
        self._layout, self._serial = layout, own.get_serial()
        return layout

    @override
    def do_measure(self, orientation: Gtk.Orientation | str, _for_size: int) -> tuple[int, int, int, int]:
        """The text's logical size; vertically, also its baseline."""
        layout = self.layout()
        width, height = layout.get_pixel_size()
        if orientation == Gtk.Orientation.HORIZONTAL:
            return width, width, -1, -1
        baseline = layout.get_baseline() // Pango.SCALE
        return height, height, baseline, baseline

    @override
    def do_snapshot(self, snapshot: Gtk.Snapshot) -> None:
        """The text in the widget's CSS colour, centred in the widget as a label centres it."""
        layout = self.layout()
        width, height = layout.get_pixel_size()
        left = (self.get_width() - width) // 2  # centred, as a label centres its text (xalign and yalign 0.5)
        top = (self.get_height() - height) // 2
        snapshot.save()
        snapshot.translate(_point(left, top))
        snapshot.append_layout(layout, self.get_color())
        snapshot.restore()


def _point(x: float, y: float) -> Graphene.Point:
    return Graphene.Point().init(x, y)


BarLabel.set_css_name("label")
