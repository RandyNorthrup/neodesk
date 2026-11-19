"""Small glass widgets shared by the dock, All applications and Settings."""

from dataclasses import dataclass
from typing import TYPE_CHECKING

import gi

gi.require_version("Gio", "2.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gio, Gtk, Pango  # noqa: E402 - must follow gi.require_version

from neodesk.ui import a11y  # noqa: E402

if TYPE_CHECKING:
    from collections.abc import Callable

TILE_ICON_PX = 56
SHEET_SPACING = 14


def sheet(title: str) -> tuple[Gtk.Box, Gtk.Box]:
    """A glass sheet with a heading; returns (sheet, body) where callers add content to ``body``."""
    outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=SHEET_SPACING)
    outer.add_css_class("neodesk-glass")
    outer.add_css_class("neodesk-sheet")
    heading = Gtk.Label(label=title, xalign=0)
    heading.add_css_class("heading")
    outer.append(heading)
    body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=SHEET_SPACING, vexpand=True)
    outer.append(body)
    a11y.name(outer, title)
    return outer, body


def tile(label: str, icon: Gio.Icon | None, on_activate: Callable[[], None]) -> Gtk.Button:
    """An app tile: a large icon over its name; activates on click or Enter."""
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
    image = (
        Gtk.Image.new_from_gicon(icon) if icon is not None else Gtk.Image.new_from_icon_name("application-x-executable")
    )
    image.set_pixel_size(TILE_ICON_PX)
    box.append(image)
    text = Gtk.Label(label=label, ellipsize=Pango.EllipsizeMode.END, max_width_chars=14)
    box.append(text)
    button = Gtk.Button(child=box)
    button.add_css_class("neodesk-tile")
    button.connect("clicked", lambda *_: on_activate())
    a11y.name(button, label)
    return button


def chip(label: str, *, active: bool, on_toggled: Callable[[], None]) -> Gtk.ToggleButton:
    """A filter chip; selecting it calls ``on_toggled``."""
    button = Gtk.ToggleButton(label=label, active=active)
    button.add_css_class("neodesk-chip")
    button.connect("toggled", lambda *_: on_toggled())
    return button


@dataclass(frozen=True)
class MenuItem:
    """One entry of a context menu."""

    label: str
    icon_name: str
    activate: Callable[[], None]
    enabled: bool = True


def context_menu(parent: Gtk.Widget, title: str, items: list[MenuItem]) -> Gtk.Popover:
    """A glass popover menu titled ``title`` under ``parent``; each item closes the menu when chosen."""
    popover = Gtk.Popover(has_arrow=False)
    popover.set_parent(parent)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
    box.add_css_class("neodesk-glass")
    box.add_css_class("neodesk-menu")
    heading = Gtk.Label(label=title, xalign=0)
    heading.add_css_class("accent-text")
    box.append(heading)
    for item in items:
        row = Gtk.Box(spacing=10)
        row.append(Gtk.Image.new_from_icon_name(item.icon_name))
        row.append(Gtk.Label(label=item.label, xalign=0))
        button = Gtk.Button(child=row, sensitive=item.enabled)
        a11y.name(button, item.label)

        def chosen(_button: Gtk.Button, action: Callable[[], None] = item.activate) -> None:
            popover.popdown()
            action()

        button.connect("clicked", chosen)
        box.append(button)
    popover.set_child(box)
    a11y.name(popover, title)
    return popover
