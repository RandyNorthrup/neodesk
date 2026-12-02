"""Accessible names for widgets whose visible content is not text (icons, tiles, the orb)."""

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402 - must follow gi.require_version


def name(widget: Gtk.Widget, label: str, description: str | None = None) -> None:
    """Give ``widget`` the accessible name ``label`` (and an optional description)."""
    widget.update_property([Gtk.AccessibleProperty.LABEL], [label])
    if description:
        widget.update_property([Gtk.AccessibleProperty.DESCRIPTION], [description])
