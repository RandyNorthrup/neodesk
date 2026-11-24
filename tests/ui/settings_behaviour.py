"""Drives the Settings overlay inside a real compositor and prints one result per line."""

import sys
import time
from collections.abc import Callable

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.settings import controls as c  # noqa: E402
from neodesk.settings import page as page_view  # noqa: E402
from neodesk.settings.window import Settings  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui.settings_app import MOVED, build  # noqa: E402

SETTLE_MS = 300


MIN_COLUMN_GAP_PX = 12  # the selected row's highlight must not touch the page


def handled() -> None:
    """Run what is waiting on the main loop (a focus loss is acted on once the events that came with it are)."""
    context = GLib.MainContext.default()
    while context.iteration(False):
        pass


def widgets[W: Gtk.Widget](root: Gtk.Widget, kind: type[W]) -> list[W]:
    found: list[W] = []
    child = root.get_first_child()
    while child is not None:
        if isinstance(child, kind):
            found.append(child)
        found += widgets(child, kind)
        child = child.get_next_sibling()
    return found


def settle(ready: Callable[[], bool], seconds: float = 2.0) -> None:
    """Let GTK lay out and draw until ``ready`` (or the time is up)."""
    context, deadline = GLib.MainContext.default(), time.monotonic() + seconds
    while not ready() and time.monotonic() < deadline:
        context.iteration(False)
        time.sleep(0.01)


def button_labelled(root: Gtk.Widget, label: str) -> Gtk.Button:
    return next(b for b in widgets(root, Gtk.Button) if b.get_label() == label)


def rows(settings: Settings) -> None:
    """Rows of live state (networks, devices) run their actions; a password is asked for in place."""
    settings.show_page("network")
    page = settings.page("network")
    entry = widgets(page.root, Gtk.PasswordEntry)[0]  # Cafe Secure's, the first secured network not yet saved
    connect = entry.get_next_sibling()
    assert isinstance(connect, Gtk.Button), "the row's Connect button follows its password field"
    print(f"the password field stays hidden until needed: {not entry.get_visible()}", flush=True)
    connect.emit("clicked")
    print(f"Connect on a secured network asks for its password: {entry.get_visible()}", flush=True)
    entry.set_text("short")
    entry.emit("activate")
    print(f"a refused password is explained: {'8 to 63' in page.message.get_label()}", flush=True)
    entry = widgets(page.root, Gtk.PasswordEntry)[0]  # the rows were rebuilt
    entry.set_text("correct horse")
    entry.emit("activate")
    print(f"the password connects: {page.message.get_label() == 'Connecting to Cafe Secure…'}", flush=True)
    settings.show_page("bluetooth")
    devices = settings.page("bluetooth")
    button_labelled(devices.root, "Pair").emit("clicked")
    print(f"a nearby device can be paired: {devices.message.get_label() == 'Pairing…'}", flush=True)
    settings.show_page("display")
    screens = settings.page("display")
    screens.expander.set_expanded(True)
    area = widgets(screens.root, Gtk.DrawingArea)[0]
    settle(lambda: area.get_width() > 0)  # laid out once the expander has opened
    drag = next(c for c in area.observe_controllers() if isinstance(c, Gtk.GestureDrag))
    # The TV (right half of the drawing) dragged far to the left of the panel: it must land touching its left edge.
    drag.emit("drag-begin", area.get_width() * 0.7, area.get_height() / 2)
    drag.emit("drag-update", -area.get_width() * 0.6, 0.0)
    drag.emit("drag-end", -area.get_width() * 0.6, 0.0)
    moved = MOVED[-1] if MOVED else ("", {})
    snapped = moved[0] == "HDMI-A-1" and moved[1].get("position") == "-1920x0"
    print(f"a screen dragged onto the other snaps beside it: {snapped}", flush=True)
    settings.show_page("sound")
    sound = settings.page("sound")
    listening = sound.shown
    settings.show_page("about")
    stopped = not sound.shown
    settings.show_page("sound")
    settings.surface.close()
    shown_meter = listening and stopped and not sound.shown
    print(f"the input level meter runs only while shown: {shown_meter}", flush=True)
    settings.open("sound")


def robustness(settings: Settings) -> None:
    """A wrong page opens nothing; a control whose value could not be read still takes the user's change."""
    try:
        settings.toggle("no-such-page")
    except LookupError:
        refused = True
    else:
        refused = False
    print(f"an unknown page is refused and opens nothing: {refused and not settings.is_open}", flush=True)
    changes: list[bool] = []
    readable = [False]

    def get() -> bool:
        if not readable[0]:
            msg = "not readable"
            raise c.SettingError(msg)
        return changes[-1] if changes else False

    spec = c.PageSpec("t", "T", "x", lambda: [c.Section("S", [c.Toggle("Switch", get, changes.append)])])
    page = page_view.Page(spec)  # its first reading fails
    explained = page.message.get_label() == "not readable"
    readable[0] = True
    widgets(page.root, Gtk.Switch)[0].set_active(True)
    print(f"a control that could not be read still takes a change: {explained and changes == [True]}", flush=True)
    shown_for()


def shown_for() -> None:
    """A slider shown only for some state (Brightness: the screen whose light it is) hides its row, unread, and back."""
    shown, values = [True], [50.0]
    slider = c.Slider("Light", 1, 100, 1, lambda: values[-1], values.append, shown=lambda: shown[0])
    page = page_view.Page(c.PageSpec("u", "U", "x", lambda: [c.Section("S", [slider])]))
    scale = widgets(page.root, Gtk.Scale)[0]
    row = scale.get_parent()
    assert row is not None
    first = row.get_visible() and scale.get_value() == values[-1]
    shown[0], values[-1] = False, 70.0
    page.refresh()
    hidden = not row.get_visible() and scale.get_value() == 50.0  # not read while hidden
    shown[0] = True
    page.refresh()
    back = row.get_visible() and scale.get_value() == 70.0
    print(f"a row shown only for some screens hides, unread, and comes back: {first and hidden and back}", flush=True)


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("powder-blue"))
    settings, desktop = build()
    loop = GLib.MainLoop()

    def step() -> bool:
        print(f"opens on the requested page: {settings.current == 'privacy' and settings.is_open}", flush=True)
        page = settings.page("privacy")
        switch = widgets(page.root, Gtk.Switch)[0]
        switch.set_active(not switch.get_active())
        print(f"a switch changes the real setting: {desktop.load().search.web_suggestions is False}", flush=True)
        print(f"advanced settings are behind an expander: {not page.expander.get_expanded()}", flush=True)
        page.expander.set_expanded(True)
        entries = widgets(page.root, Gtk.Entry)
        entries[0].set_text("~/does-not-exist")
        entries[0].emit("activate")
        shown = page.message.get_visible() and "not a folder" in page.message.get_label()
        print(
            f"an invalid value is explained and not saved: {shown and desktop.load().search.indexed_folders == ('~',)}",
            flush=True,
        )
        # A page refreshes when the system changes under it (a Wi-Fi scan, a device event); a field being typed
        # in keeps what was typed, while one not being edited shows the saved value again.
        page.refresh()
        saved = entries[0].get_text()
        entries[0].grab_focus()
        entries[0].set_text("~/half-typ")
        page.refresh()
        kept = entries[0].get_text() == "~/half-typ"
        settings.list.grab_focus()
        page.refresh()
        print(f"a refresh keeps a field being typed in: {kept and entries[0].get_text() == saved}", flush=True)
        sidebar_ok, sidebar = settings.list.compute_bounds(settings.surface.window)
        page_ok, page_box = settings.scroller.compute_bounds(settings.surface.window)
        gap = page_box.get_x() - (sidebar.get_x() + sidebar.get_width()) if sidebar_ok and page_ok else 0
        print(f"the sidebar stands apart from the page: {gap >= MIN_COLUMN_GAP_PX}", flush=True)
        sheet_widths, too_wide = set(), []
        for spec in settings.specs:
            settings.show_page(spec.id)
            settle(lambda: False, 0.05)
            sheet_widths.add(settings.scroller.get_parent().get_width())  # type: ignore[union-attr]
            needed = settings.page(spec.id).root.measure(Gtk.Orientation.HORIZONTAL, -1)[0]
            if needed > settings.scroller.get_width():
                too_wide.append(spec.id)
        print(f"every page fits one fixed sheet: {(len(sheet_widths) == 1 and not too_wide) or too_wide}", flush=True)
        settings.list.select_row(settings.list.get_row_at_index(15))
        print(f"the sidebar switches pages: {settings.current == 'about'}", flush=True)
        dock = settings.page("dock")
        dock.expander.set_expanded(True)
        # The orb size slider, found by its range (the Magnify Size slider came before it, and the test kept
        # moving the wake distance after that, by index).
        orb = config.DockConfig.__dataclass_fields__["orb_size"].metadata
        orb_slider = next(
            s
            for s in widgets(dock.root, Gtk.Scale)
            if (s.get_adjustment().get_lower(), s.get_adjustment().get_upper()) == (orb["min"], orb["max"])
        )
        orb_slider.set_value(100)
        print(f"a slider changes the real setting: {desktop.load().dock.orb_size == 100}", flush=True)
        desktop.set_config("dock", "orb_size", 64)
        settings.show_page("dock")
        print(f"pages re-read values changed elsewhere: {orb_slider.get_value() == 64}", flush=True)
        rows(settings)
        settings.show_page("dock")
        GLib.timeout_add(SETTLE_MS, lambda: step_drawn(orb_slider))
        return False

    def step_menu() -> bool:
        # Opening a dropdown moves keyboard focus into its menu; the overlay took that for focus leaving and
        # closed Settings the moment a dropdown was clicked.
        dropdown = widgets(settings.page("dock").root, Gtk.DropDown)[0]
        dropdown.activate()
        GLib.timeout_add(SETTLE_MS, lambda: step_menu_open(dropdown))
        return False

    def step_menu_open(dropdown: Gtk.DropDown) -> bool:
        popovers = widgets(dropdown, Gtk.Popover)
        shown = bool(popovers) and popovers[0].get_visible()
        # Hyprland moves keyboard focus into the menu, so the Settings window stops being active; the test
        # compositor does not, so the test makes the window report it.
        window = settings.surface.window
        active = [True]
        window.is_active = lambda: active[0]  # type: ignore[method-assign]
        window.notify("is-active")  # Settings has had the keyboard
        active[0] = False
        window.notify("is-active")  # and now the menu has it
        handled()  # a focus loss counts once the events that came with it are handled
        kept = settings.is_open
        if popovers:
            popovers[0].popdown()
        window.notify("is-active")  # focus really leaves, no menu open: Settings closes
        handled()
        closes_otherwise = not settings.is_open
        print(f"a dropdown's menu does not close Settings: {shown and kept and closes_otherwise}", flush=True)
        robustness(settings)
        loop.quit()
        return False

    def step_drawn(slider: Gtk.Scale) -> bool:
        # GTK sizes a slider's track from its knob's border; styling the knob without one collapsed the track
        # to nothing, leaving a bare knob.
        parts = [slider.get_first_child()]
        while parts[-1] is not None:
            parts.append(parts[-1].get_next_sibling())
        troughs = [part for part in parts if part is not None and part.get_css_name() == "trough"]
        print(f"a slider shows its track: {len(troughs) == 1 and troughs[0].get_height() > 0}", flush=True)
        GLib.timeout_add(SETTLE_MS, step_menu)
        return False

    settings.open("privacy")
    GLib.timeout_add(SETTLE_MS, step)
    loop.run()
    return 0


sys.exit(main())
