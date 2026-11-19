"""Accessible names for widgets whose visible content is not text (icons, tiles, the orb)."""

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402 - must follow gi.require_version


def name(widget: Gtk.Widget, label: str, description: str | None = None) -> None:
    """Give ``widget`` the accessible name ``label`` (and an optional description)."""
    widget.update_property([Gtk.AccessibleProperty.LABEL], [label])
    if description:
        widget.update_property([Gtk.AccessibleProperty.DESCRIPTION], [description])


def reduced_motion(widget: Gtk.Widget, enabled: bool) -> None:  # noqa: FBT001 - a plain on/off switch
    """Turn animations of ``widget`` and its children off (CSS class read by ui.style)."""
    if enabled:
        widget.add_css_class("reduced-motion")
    else:
        widget.remove_css_class("reduced-motion")


def system_prefers_reduced_motion() -> bool:
    """Whether GTK's own animation setting is off (the desktop-wide reduced-motion switch)."""
    settings = Gtk.Settings.get_default()
    return settings is not None and not settings.get_property("gtk-enable-animations")
