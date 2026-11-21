"""Drives a tray menu (the fake app's layout) inside a real compositor and prints one result per line.

The expected numbers are GTK 3's own, read from the live widgets of Waybar's menu for the same layout (libdbusmenu-gtk3,
the owner's RoseGold theme and Waybar's style.css): the menu 121 x 139 px, items 26 px tall from y 4 (31 after the
separator), labels at x 33, an icon's label at x 54, the submenu arrow ending at x 109.
"""

import sys

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.bar import tray, traymenu  # noqa: E402
from tests.ui.waiting import when  # noqa: E402
from tests.unit.test_bar_tray import LAYOUT_VARIANT  # noqa: E402

MENU_SIZE = (121, 139)
ITEM_TOPS = [4, 31, 57, 83, 109]  # Open | separator at 30 | Quit, More, Mute, Away
LABEL_X, ICON_LABEL_X, ARROW_END = 33, 54, 109
SEPARATOR_TOP = 30


def say(label: str, ok: object) -> None:
    print(f"{label}: {bool(ok)}", flush=True)


class Scenario:
    """The steps, one after another on the main loop."""

    def __init__(self, parent: Gtk.Widget) -> None:
        self.chosen: list[int] = []
        self.opened: list[int] = []
        self.closed: list[int] = []
        hooks = traymenu.Hooks(chosen=self.chosen.append, opened=self.opened.append, closed=self.closed.append)
        self.menu = traymenu.TrayMenu(tray.entries(LAYOUT_VARIANT), hooks)
        self.menu.set_parent(parent)
        self.loop = GLib.MainLoop()

    def at(self, widget: Gtk.Widget) -> tuple[int, int]:
        """Where ``widget`` is in the menu, counting the menu's padding as GTK 3 did (its items were inside it)."""
        ok, bounds = widget.compute_bounds(self.menu.menu)
        assert ok
        return round(bounds.get_x()), round(bounds.get_y()) + traymenu.MENU_PADDING_PX

    def laid_out(self) -> bool:
        return self.menu.get_visible() and self.menu.menu.get_width() > 0

    def step_shown(self) -> None:
        box = self.menu.menu
        size = (box.get_width(), box.get_height() + 2 * traymenu.MENU_PADDING_PX)
        say("the menu is GTK 3's size for this layout", size == MENU_SIZE)
        items = box.items()
        say("its items sit where GTK 3 put them", [self.at(item)[1] for item in items] == ITEM_TOPS)
        separator = next(line for line in box.lines if isinstance(line, Gtk.Separator))
        say(
            "the separator is a 1 px line across the menu",
            (self.at(separator)[1], separator.get_height(), separator.get_width()) == (SEPARATOR_TOP, 1, MENU_SIZE[0]),
        )
        open_, _quit, more, mute, _away = items
        say("labels start after the toggle space", self.at(open_.label)[0] == LABEL_X)
        say("an icon shows before its label", mute.icon is not None and self.at(mute.label)[0] == ICON_LABEL_X)
        arrow = more.arrow
        say("a submenu's arrow ends the item", arrow is not None and self.at(arrow)[0] + arrow.get_width() == ARROW_END)
        say("nothing is selected when the menu opens", self.menu.selected is None)
        self.key(Gdk.KEY_Down)
        say("Down selects the first item", self.menu.selected is open_)
        self.key(Gdk.KEY_Down)
        say("the next Down skips the separator and the disabled item", self.menu.selected is more)
        self.key(Gdk.KEY_Up)
        self.key(Gdk.KEY_Up)
        say("Up wraps around to the last item", self.menu.selected is items[-1])
        self.key(Gdk.KEY_Down)  # wraps to Open
        self.key(Gdk.KEY_Down)
        self.key(Gdk.KEY_Right)
        when(lambda: more.submenu is not None and more.submenu.get_visible(), lambda: self.step_submenu(more))

    def key(self, keyval: int, menu: traymenu.TrayMenu | None = None) -> None:
        """Deliver a key press as GTK delivers it to the menu (its key controller)."""
        target = menu or self.menu
        controller = next(c for c in target.observe_controllers() if isinstance(c, Gtk.EventControllerKey))
        controller.emit("key-pressed", keyval, 0, Gdk.ModifierType(0))

    def step_submenu(self, more: traymenu.MenuItem) -> None:
        submenu = more.submenu
        say("Right opens the submenu", submenu is not None and submenu.get_visible())
        say("and the app is told it opened", self.opened == [more.entry.id])
        assert submenu is not None
        say("its first item is selected", submenu.selected is submenu.menu.items()[0])
        say("its item stays selected in the menu", self.menu.selected is more)
        self.key(Gdk.KEY_Left, submenu)
        when(lambda: more.submenu is None, lambda: self.step_back(more))

    def step_back(self, more: traymenu.MenuItem) -> None:
        say("Left closes the submenu", more.submenu is None)
        say("and the app is told it closed", self.closed == [more.entry.id])
        self.key(Gdk.KEY_Up)
        self.key(Gdk.KEY_Return)
        say("Enter chooses the selected item", self.chosen == [1])
        when(lambda: not self.menu.get_visible(), self.step_chosen)

    def step_chosen(self) -> None:
        say("and choosing closes the menu", not self.menu.get_visible())
        self.menu.popup_at(4, 4)
        when(self.laid_out, self.step_reopened)

    def step_reopened(self) -> None:
        mute = self.menu.menu.items()[3]
        self.menu.choose(self.menu.menu.items()[1])
        say("a disabled item cannot be chosen", self.chosen == [1] and self.menu.get_visible())
        self.key(Gdk.KEY_Escape)
        when(lambda: not self.menu.get_visible(), lambda: self.step_escaped(mute))

    def step_escaped(self, mute: traymenu.MenuItem) -> None:
        say("Esc closes the menu without choosing", not self.menu.get_visible() and self.chosen == [1])
        state = mute.get_accessible_role() == Gtk.AccessibleRole.MENU_ITEM_CHECKBOX
        say("a check item is a checkbox menu item for screen readers", state)
        self.loop.quit()


def main() -> int:
    Gtk.init()
    window = Gtk.Window(title="tray menu")
    window.set_default_size(400, 300)
    parent = Gtk.Box(halign=Gtk.Align.START, valign=Gtk.Align.START, width_request=16, height_request=16)
    window.set_child(parent)
    traymenu.install_css(window.get_display())
    window.present()
    scenario = Scenario(parent)
    when(parent.get_mapped, lambda: scenario.menu.popup_at(4, 4))
    when(lambda: parent.get_mapped() and scenario.laid_out(), scenario.step_shown)
    GLib.timeout_add_seconds(40, scenario.loop.quit)
    scenario.loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
