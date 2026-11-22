"""The tray's menus, drawn as Waybar's were: GTK 3 menus (libdbusmenu-gtk3) in the owner's RoseGold GTK 3 theme.

Reference: Waybar 0.16 with the owner's style.css, its tray menu opened in headless Sway and grim'd, and GTK 3's own
numbers for that menu (allocations and CSS read from the live widgets). GTK 4 has no menu that looks like that (its
popover menus hide an item's icon when it has a label, and lay items out differently), so this is GTK 3's GtkMenu
rebuilt from GTK 4 widgets with the same CSS nodes (menu, menuitem, check, radio, arrow, accelerator, separator).

Look (RoseGold's gtk.css over GTK 3's Adwaita dark, Waybar's ``* { font-family: "DejaVu Sans"; font-size: 12px;
border: none; }``): #1a1013 with #e0bfb8 text, 5 px corners and GTK 3's popup frame (a 1 px rgba(0, 0, 0, 0.65)
ring over a soft shadow); the item under the pointer rgba(183, 110, 121, 0.45) with white text; disabled items at
40 % and accelerators at 50 %; 1 px separators of rgba(183, 110, 121, 0.25) across the whole menu.

Layout (GtkMenu's): items are 26 px tall (16 px content, 5 px above and below) with 12 px at the sides; every item
is indented by the toggle space (a 14 px check or radio mark and 7 px), and the menu reserves that space again on
the right; an icon is 16 px with 5 px before its label; a submenu arrow is 16 px, 10 px after the label, at the right
end; accelerators are right-aligned, 3 px from it. A menu is as wide as its widest item (at least 40 px of content),
plus both toggle spaces, plus the widest accelerator; menus have 4 px above and below their items.

Placement (``gtk_menu_popup_at_pointer``): the menu's top-left corner is just right of and below the pointer,
flipped to its top-right corner when the menu would leave the screen. A submenu opens beside its item, its first
item level with it, on the left when there is no room on the right.

Behaviour (GtkMenuShell's): the item under the pointer is selected (a disabled item or a separator selects nothing),
and its submenu opens after GTK 3's 225 ms; the arrow keys move the selection (wrapping) and open (Right) or close
(Left) submenus; Enter or Space or a click chooses an item and closes every level; Esc or a click outside closes the
menu.
"""

import math
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from enum import Enum, auto
from typing import override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("Graphene", "1.0")
gi.require_version("Gsk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Graphene, Gsk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.bar import theming  # noqa: E402
from neodesk.bar.label import BarLabel  # noqa: E402

CSS_CLASS = "neodesk-tray-menu"
MENU_PADDING_PX = 4  # above and below the items; a submenu is raised by it so its first item is level with its item
MIN_CONTENT_PX = 40  # GTK 3 Adwaita: menu menuitem { min-width: 40px }
ICON_PX = 16  # GTK_ICON_SIZE_MENU
SUBMENU_DELAY_MS = 225  # GTK 3's gtk-menu-popup-delay
SUBMENU_OFFSET_PX = -2  # GtkMenu's horizontal-offset: a submenu overlaps its menu by 2 px
ARROW_ICON = "pan-end-symbolic"  # GTK 3 Adwaita: menu menuitem arrow:dir(ltr)
MARK_PX = 14.0  # the size GTK 3 Adwaita's check, bullet and dash assets are drawn in
# GTK 3 Adwaita's assets/check-symbolic.svg, assets/bullet-symbolic.svg and assets/dash-symbolic.svg, moved to (0, 0)
CHECK_MARK = (
    "M 12.00189 2.50586 l -5.80273 5.01562 -2.59375 -2.56054 -2.10742 2.13476 4.5664 4.50977 7.89844 -6.83008 z"
)
RADIO_MARK = (
    "M 7 2.99995 c -2.20743 0 -4.00005 1.79261 -4.00005 4.00005 0 2.20743 1.79262 4.00005 4.00005 4.00005"
    " 2.20743 0 4.00005 -1.79262 4.00005 -4.00005 0 -2.20744 -1.79262 -4.00005 -4.00005 -4.00005 z"
)
MIXED_MARK = (
    "M 4.00006 5 l 5.99999 0 c 1.108 0 2 0.892 2 2 0 1.108 -0.892 2 -2 2 l -5.99999 0"
    " c -1.108 0 -2 -0.892 -2 -2 0 -1.108 0.892 -2 2 -2 z"
)
CSS = f"""
popover.{CSS_CLASS} {{ background: none; border: none; box-shadow: none; padding: 0; margin: 0;
  font-family: "DejaVu Sans"; font-size: 12px; color: #e0bfb8; }}
popover.{CSS_CLASS} > contents {{ background-color: #1a1013; color: #e0bfb8; border: none; border-radius: 5px;
  padding: {MENU_PADDING_PX}px 0; margin: 0; min-width: 0; min-height: 0;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.2), 0 0 0 1px rgba(0, 0, 0, 0.65); }}
popover.{CSS_CLASS} menuitem {{ min-height: 16px; padding: 5px 12px; color: #e0bfb8; }}
popover.{CSS_CLASS} menuitem:selected {{ background-color: rgba(183, 110, 121, 0.45); color: #ffffff; }}
popover.{CSS_CLASS} menuitem:disabled {{ color: rgba(224, 191, 184, 0.40); }}
popover.{CSS_CLASS} menuitem label {{ color: inherit; }}
popover.{CSS_CLASS} menuitem check, popover.{CSS_CLASS} menuitem radio {{ min-width: 14px; min-height: 14px;
  margin: 0 7px 0 0; padding: 0; border: none; border-radius: 0; background: none; box-shadow: none; outline: none;
  color: inherit; }}
popover.{CSS_CLASS} menuitem image {{ margin-right: 5px; }}
popover.{CSS_CLASS} menuitem arrow {{ min-width: 16px; min-height: 16px; margin-left: 10px; }}
popover.{CSS_CLASS} menuitem accelerator {{ color: rgba(224, 191, 184, 0.5); margin: 0 3px 0 0; }}
popover.{CSS_CLASS} separator {{ min-height: 1px; margin: 0; background-color: rgba(183, 110, 121, 0.25); }}
"""


class Toggle(Enum):
    """What an item shows in front of its label."""

    NONE = auto()
    CHECK = auto()
    RADIO = auto()


class Mark(Enum):
    """The state of a check or radio item."""

    OFF = auto()
    ON = auto()
    MIXED = auto()


@dataclass(frozen=True)
class Entry:
    """One line of a menu: an item, or a separator. ``children`` is None unless the item opens a submenu."""

    id: int
    label: str = ""
    separator: bool = False
    enabled: bool = True
    toggle: Toggle = Toggle.NONE
    mark: Mark = Mark.OFF
    icon: Gio.Icon | None = None
    accelerator: str = ""
    children: tuple[Entry, ...] | None = None


@dataclass(frozen=True)
class Hooks:
    """What the menu tells its owner: an item was chosen; a submenu opened or closed (its item's id)."""

    chosen: Callable[[int], None]
    opened: Callable[[int], None]
    closed: Callable[[int], None]


def _path(svg: str) -> Gsk.Path:
    path = Gsk.Path.parse(svg)
    if path is None:
        msg = f"not an SVG path: {svg}"
        raise ValueError(msg)
    return path


CHECK_SHAPES = {Mark.ON: _path(CHECK_MARK), Mark.MIXED: _path(MIXED_MARK)}
RADIO_SHAPES = {Mark.ON: _path(RADIO_MARK), Mark.MIXED: _path(MIXED_MARK)}


class _Mark(Gtk.Widget):
    """A check or radio mark, drawn in the item's colour as GTK 3 drew its assets."""

    __gtype_name__ = "NeodeskTrayMenuMark"

    def __init__(self, mark: Mark, shapes: dict[Mark, Gsk.Path]) -> None:
        super().__init__(accessible_role=Gtk.AccessibleRole.PRESENTATION)
        self.shape = shapes.get(mark)

    @override
    def do_snapshot(self, snapshot: Gtk.Snapshot) -> None:
        if self.shape is None:
            return
        snapshot.save()
        snapshot.translate(Graphene.Point().init((self.get_width() - MARK_PX) / 2, (self.get_height() - MARK_PX) / 2))
        snapshot.append_fill(self.shape, Gsk.FillRule.WINDING, self.get_color())
        snapshot.restore()


class Check(_Mark):
    """The space in front of an item's label, with a check mark when the item is a ticked (or mixed) check."""

    __gtype_name__ = "NeodeskTrayMenuCheck"

    def __init__(self, mark: Mark) -> None:
        """A check showing ``mark`` (nothing when off)."""
        super().__init__(mark, CHECK_SHAPES)


class Radio(_Mark):
    """A radio item's mark: a dot when selected."""

    __gtype_name__ = "NeodeskTrayMenuRadio"

    def __init__(self, mark: Mark) -> None:
        """A radio mark showing ``mark`` (nothing when off)."""
        super().__init__(mark, RADIO_SHAPES)


class Arrow(Gtk.Image):
    """The arrow of an item that opens a submenu."""

    __gtype_name__ = "NeodeskTrayMenuArrow"

    def __init__(self) -> None:
        """GTK 3's submenu arrow."""
        super().__init__(icon_name=ARROW_ICON, pixel_size=ICON_PX, accessible_role=Gtk.AccessibleRole.PRESENTATION)


class Accelerator(BarLabel):
    """An item's keyboard shortcut, as text."""

    __gtype_name__ = "NeodeskTrayMenuAccelerator"


Check.set_css_name("check")
Radio.set_css_name("radio")
Arrow.set_css_name("arrow")
Accelerator.set_css_name("accelerator")

_ROLES = {
    Toggle.NONE: Gtk.AccessibleRole.MENU_ITEM,
    Toggle.CHECK: Gtk.AccessibleRole.MENU_ITEM_CHECKBOX,
    Toggle.RADIO: Gtk.AccessibleRole.MENU_ITEM_RADIO,
}
_CHECKED = {Mark.OFF: Gtk.AccessibleTristate.FALSE, Mark.ON: Gtk.AccessibleTristate.TRUE}


def _width(widget: Gtk.Widget | None) -> int:
    return widget.measure(Gtk.Orientation.HORIZONTAL, -1)[1] if widget is not None else 0


def _height(widget: Gtk.Widget) -> int:
    return widget.measure(Gtk.Orientation.VERTICAL, -1)[1]


def _place(widget: Gtk.Widget, x: int, width: int, height: int) -> None:
    """Allocate ``widget`` its natural height, centred in ``height``, at ``x``."""
    own = _height(widget)
    widget.allocate(width, own, -1, Gsk.Transform().translate(Graphene.Point().init(x, (height - own) // 2)))


class MenuItem(Gtk.Widget):
    """One item: its mark, icon, label, accelerator and submenu arrow, laid out as GtkMenuItem laid them out."""

    __gtype_name__ = "NeodeskTrayMenuItem"

    def __init__(self, entry: Entry) -> None:
        """The item showing ``entry``."""
        super().__init__(accessible_role=_ROLES[entry.toggle], sensitive=entry.enabled, focusable=True)
        self.entry = entry
        self.mark: Gtk.Widget = Radio(entry.mark) if entry.toggle == Toggle.RADIO else Check(entry.mark)
        self.icon = Gtk.Image(gicon=entry.icon, pixel_size=ICON_PX) if entry.icon is not None else None
        self.label = BarLabel(entry.label)
        self.accelerator = Accelerator(entry.accelerator) if entry.accelerator else None
        self.arrow = Arrow() if entry.children is not None else None
        for child in (self.mark, self.icon, self.label, self.accelerator, self.arrow):
            if child is not None:
                child.set_parent(self)
        self.submenu: TrayMenu | None = None
        self.update_property([Gtk.AccessibleProperty.LABEL], [entry.label])
        if entry.children is not None:
            self.update_property([Gtk.AccessibleProperty.HAS_POPUP], [True])
        if entry.toggle != Toggle.NONE:
            state = _CHECKED.get(entry.mark, Gtk.AccessibleTristate.MIXED)
            self.update_state([Gtk.AccessibleState.CHECKED], [int(state)])

    def toggle_width(self) -> int:
        """The space in front of the icon and label (the mark and its gap)."""
        return _width(self.mark)

    def content_width(self) -> int:
        """Icon, label and arrow: what GtkMenu sizes its items by (at least MIN_CONTENT_PX)."""
        return max(MIN_CONTENT_PX, _width(self.icon) + _width(self.label) + _width(self.arrow))

    def accelerator_width(self) -> int:
        """The accelerator with its gap (0 without one)."""
        return _width(self.accelerator)

    @override
    def do_measure(self, orientation: Gtk.Orientation | str, _for_size: int) -> tuple[int, int, int, int]:
        if orientation == Gtk.Orientation.HORIZONTAL:
            width = 2 * self.toggle_width() + self.content_width() + self.accelerator_width()
            return width, width, -1, -1
        children = (self.mark, self.icon, self.label, self.accelerator, self.arrow)
        height = max(_height(child) for child in children if child is not None)
        return height, height, -1, -1

    @override
    def do_size_allocate(self, width: int, height: int, _baseline: int) -> None:
        x = 0
        for child in (self.mark, self.icon, self.label):
            if child is not None:
                own = _width(child)
                _place(child, x, own, height)
                x += own
        right = width
        if self.arrow is not None:
            right -= _width(self.arrow)
            _place(self.arrow, right, _width(self.arrow), height)
        if self.accelerator is not None:
            own = _width(self.accelerator)
            _place(self.accelerator, right - own, own, height)

    @override
    def do_dispose(self) -> None:
        self.close_submenu()
        for child in (self.mark, self.icon, self.label, self.accelerator, self.arrow):
            if child is not None and child.get_parent() is self:
                child.unparent()
        super().do_dispose()

    def close_submenu(self) -> None:
        """Close and drop this item's submenu at once, if open (the item is going away)."""
        submenu, self.submenu = self.submenu, None
        if submenu is not None:
            submenu.popdown()
            submenu.unparent()

    def hide_submenu(self) -> None:
        """Close this item's submenu, if open: its closed handler tells the app and drops it once GTK is done.

        Dropping it at once, from the pointer's event, freed the popup while GTK was still closing it: the bar
        crashed moments later (a submenu left by moving onto another line).
        """
        if self.submenu is not None:
            self.submenu.popdown()


MenuItem.set_css_name("menuitem")


class Menu(Gtk.Widget):
    """The items of one menu level, one under another, as wide as GtkMenu made them."""

    __gtype_name__ = "NeodeskTrayMenuBox"

    def __init__(self) -> None:
        """An empty menu."""
        # focusable: the menu holds the keyboard while it is open (and has the focus when no item is selected)
        super().__init__(accessible_role=Gtk.AccessibleRole.MENU, focusable=True)
        self.lines: list[Gtk.Widget] = []

    def show_entries(self, entries: Sequence[Entry]) -> list[MenuItem]:
        """Replace the lines with ``entries``; the items made, in order."""
        for line in self.lines:
            if isinstance(line, MenuItem):
                line.close_submenu()
            line.unparent()
        self.lines = [Gtk.Separator() if entry.separator else MenuItem(entry) for entry in entries]
        for line in self.lines:
            line.set_parent(self)
        self.queue_resize()
        return [line for line in self.lines if isinstance(line, MenuItem)]

    def items(self) -> list[MenuItem]:
        """The items (not the separators)."""
        return [line for line in self.lines if isinstance(line, MenuItem)]

    def line_at(self, y: float) -> Gtk.Widget | None:
        """The item or separator at height ``y`` (None in the padding above and below them)."""
        for line in self.lines:
            ok, bounds = line.compute_bounds(self)
            if ok and bounds.get_y() <= y < bounds.get_y() + bounds.get_height():
                return line
        return None

    @override
    def do_measure(self, orientation: Gtk.Orientation | str, _for_size: int) -> tuple[int, int, int, int]:
        if orientation == Gtk.Orientation.HORIZONTAL:
            items = self.items()
            if not items:
                return 0, 0, -1, -1
            # GtkMenu: the widest item (padding, both toggle spaces, content) plus the widest accelerator
            widest = max(_width(item) - item.accelerator_width() for item in items)
            width = widest + max(item.accelerator_width() for item in items)
            return width, width, -1, -1
        height = sum(_height(line) for line in self.lines)
        return height, height, -1, -1

    @override
    def do_size_allocate(self, width: int, _height_px: int, _baseline: int) -> None:
        y = 0
        for line in self.lines:
            own = _height(line)
            line.allocate(width, own, -1, Gsk.Transform().translate(Graphene.Point().init(0, y)))
            y += own

    @override
    def do_dispose(self) -> None:
        self.show_entries([])
        super().do_dispose()


Menu.set_css_name("menu")


class TrayMenu(Gtk.Popover):
    """One level of a tray menu: the root under the pointer, or a submenu beside its item."""

    __gtype_name__ = "NeodeskTrayMenu"

    def __init__(self, entries: Sequence[Entry], hooks: Hooks, parent_menu: TrayMenu | None = None) -> None:
        """A menu showing ``entries``; ``parent_menu`` is set for a submenu."""
        super().__init__(has_arrow=False, autohide=True, css_classes=[CSS_CLASS])
        self.hooks, self.parent_menu = hooks, parent_menu
        self.menu = Menu()
        self.set_child(self.menu)
        self.selected: MenuItem | None = None
        self._delay = 0
        keys = Gtk.EventControllerKey(propagation_phase=Gtk.PropagationPhase.CAPTURE)
        keys.connect("key-pressed", self._key)
        self.add_controller(keys)
        self._hovered: Gtk.Widget | None = None  # the line under the pointer
        motion = Gtk.EventControllerMotion()
        motion.connect("enter", lambda _m, _x, y: self._hover(y))
        motion.connect("motion", lambda _m, _x, y: self._hover(y))
        motion.connect("leave", lambda *_: self._left())
        self.menu.add_controller(motion)
        self.connect("closed", lambda *_: self._cancel_delay())
        self.show_entries(entries)

    def root_menu(self) -> TrayMenu:
        """The menu this level belongs to (itself for the root)."""
        menu = self
        while menu.parent_menu is not None:
            menu = menu.parent_menu
        return menu

    def show_entries(self, entries: Sequence[Entry]) -> None:
        """Show ``entries`` (an open submenu closes: its item is replaced)."""
        self._cancel_delay()
        self.selected = self._hovered = None
        for item in self.menu.show_entries(entries):
            self._wire(item)

    def _wire(self, item: MenuItem) -> None:
        click = Gtk.GestureClick(button=0)
        click.connect("released", lambda *_: self.choose(item))
        item.add_controller(click)

    def popup_at(self, x: float, y: float) -> None:
        """Show the menu with its top-left corner below and right of (x, y) in its parent, or flipped as GTK 3 did."""
        parent = self.get_parent()
        root = parent.get_root() if parent is not None else None
        px, py = math.floor(x), math.floor(y)
        flip = False
        if parent is not None and isinstance(root, Gtk.Window):
            ok, at = parent.compute_point(root, Graphene.Point().init(px, py))
            width = self.menu.measure(Gtk.Orientation.HORIZONTAL, -1)[1]
            flip = ok and at.x + 1 + width > root.get_width()  # the bar spans its monitor
        self.set_position(Gtk.PositionType.BOTTOM)
        self.set_halign(Gtk.Align.END if flip else Gtk.Align.START)
        point = Gdk.Rectangle()
        point.x, point.y, point.width, point.height = px - 1 if flip else px + 1, py, 1, 1
        self.set_pointing_to(point)
        self.popup()

    def choose(self, item: MenuItem) -> None:
        """Choose ``item``: a submenu opens; anything else is told to the app and every level closes."""
        if not item.entry.enabled:
            return
        if item.entry.children is not None:
            self._open(item)
            return
        self.root_menu().popdown()
        self.hooks.chosen(item.entry.id)

    def _select(self, item: MenuItem | None) -> None:
        if self.selected is item:
            return
        if self.selected is not None:
            self.selected.unset_state_flags(Gtk.StateFlags.SELECTED)
        self.selected = item
        if item is not None:
            item.set_state_flags(Gtk.StateFlags.SELECTED, clear=False)
            item.grab_focus()  # screen readers follow the selection

    def _hover(self, y: float) -> None:
        """The pointer is at height ``y``: the line there is selected, or nothing (a separator, a disabled item)."""
        line = self.menu.line_at(y)
        if line is self._hovered:
            return
        self._hovered = line
        self._cancel_delay()
        for other in self.menu.items():
            if other is not line and other.submenu is not None:
                other.hide_submenu()
        if not isinstance(line, MenuItem) or not line.entry.enabled:
            self._select(None)
            return
        item = line
        self._select(item)
        if item.entry.children is not None and item.submenu is None:
            self._delay = GLib.timeout_add(SUBMENU_DELAY_MS, self._delayed, item)

    def _delayed(self, item: MenuItem) -> bool:
        self._delay = 0
        if self.selected is item:
            self._open(item)
        return False

    def _cancel_delay(self) -> None:
        if self._delay:
            GLib.source_remove(self._delay)
            self._delay = 0

    def _left(self) -> None:
        """The pointer left the menu: GtkMenuShell drops the selection, unless it is showing a submenu."""
        self._hovered = None
        self._cancel_delay()
        if self.selected is not None and self.selected.submenu is None:
            self._select(None)

    def _open(self, item: MenuItem) -> TrayMenu | None:
        if item.submenu is not None or item.entry.children is None:
            return item.submenu
        submenu = TrayMenu(item.entry.children, self.hooks, self)
        submenu.set_parent(item)
        submenu.set_position(Gtk.PositionType.RIGHT)
        submenu.set_valign(Gtk.Align.START)
        submenu.set_offset(SUBMENU_OFFSET_PX, -MENU_PADDING_PX)
        item_id = item.entry.id
        submenu.connect("closed", lambda *_: self._submenu_closed(item, submenu, item_id))
        item.submenu = submenu
        self._select(item)
        self.hooks.opened(item_id)
        submenu.popup()
        return submenu

    def _submenu_closed(self, item: MenuItem, submenu: TrayMenu, item_id: int) -> None:
        self.hooks.closed(item_id)
        if item.submenu is submenu:
            item.submenu = None
            GLib.idle_add(_unparent, submenu)  # after GTK has finished closing it

    def _key(self, _controller: Gtk.EventControllerKey, keyval: int, _code: int, _state: Gdk.ModifierType) -> bool:
        if keyval in {Gdk.KEY_Down, Gdk.KEY_Up}:
            self._move(1 if keyval == Gdk.KEY_Down else -1)
        elif keyval in {Gdk.KEY_Return, Gdk.KEY_KP_Enter, Gdk.KEY_space} and self.selected is not None:
            self.choose(self.selected)
        elif keyval == Gdk.KEY_Right and self.selected is not None and self.selected.entry.children is not None:
            submenu = self._open(self.selected)
            if submenu is not None:
                submenu.select_first()
        elif keyval == Gdk.KEY_Left and self.parent_menu is not None:
            self.popdown()
        elif keyval == Gdk.KEY_Escape:
            self.root_menu().popdown()
        else:
            return False
        return True

    def select_first(self) -> None:
        """Select the first item that can be chosen (as GTK 3 did when a submenu was opened from the keyboard)."""
        self._select(None)
        self._move(1)

    def _move(self, step: int) -> None:
        usable = [item for item in self.menu.items() if item.entry.enabled]
        if not usable:
            return
        if self.selected in usable:
            index = (usable.index(self.selected) + step) % len(usable)
        else:
            index = 0 if step > 0 else len(usable) - 1
        self._select(usable[index])


def _unparent(widget: Gtk.Widget) -> bool:
    if widget.get_parent() is not None:
        widget.unparent()
    return False


def install_css(display: Gdk.Display) -> None:
    """The tray menus' look on ``display`` (once) in the bar's theme, scoped to their popovers."""
    theming.install(display, "tray-menu", CSS, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
