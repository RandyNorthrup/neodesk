"""The flyouts' shared frame: rose gold glass panels that hang from their bar item, as desktop-menus drew them.

Recreated from ~/.local/lib/desktop-menus/dropdown.py, with the same look (its CSS, scoped to the flyout windows so
nothing else in the bar's process is restyled) and the same behaviour: a click anywhere else closes the flyout (a
transparent full-screen layer under it catches the click, the bar's own items included, so a second click on the
item closes it), and so do Esc and the focus moving elsewhere. A menu is a table of Sections of Items with a search
box: type to filter, arrows to move, Enter to choose.

Differences in how, not in what: it runs inside the bar's process (opening it starts nothing), the bar says where
the item is, the chosen action comes back through a callback instead of a nested main loop, and a menu is updated
in place when what it shows changes instead of being read again every few seconds.
"""

import json
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GLib", "2.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GLib, Gtk, Pango  # noqa: E402 - must follow gi.require_version

from neodesk.bar import theming  # noqa: E402
from neodesk.ui import a11y, layer_shell  # noqa: E402

NAME_MAX = 28  # longer names are shortened with an ellipsis
MAX_LIST_HEIGHT = 560
EDGE_GAP = 8  # minimum distance from the screen edges
METER_BARS = 4
METER_STEP = 25  # percent per bar
METER_BAR_WIDTH, METER_BAR_BASE, METER_BAR_RISE = 4, 4, 3
NAME_WIDTH_CHARS = 16
CONTROL_VALUE_CHARS = 5
METER_TEXT_CHARS = 4
KEYS_CONTROLLER = "flyout-keys"  # the popup's own key handler (GTK adds others to every window)
# Frosted rose gold glass (the same for every flyout, and the key OSD's card): the backdrop-filter makes GTK ask
# Hyprland to blur what is behind the panel (ext-background-effect), so decoration.blur must stay enabled.
PANEL_GLASS = """background: linear-gradient(170deg, rgba(74, 44, 51, 0.62) 0%, rgba(20, 12, 14, 0.58) 45%,
                                     rgba(13, 8, 9, 0.66) 100%);
         border: 1px solid rgba(224, 191, 184, 0.32); border-top: none; border-radius: 0 0 20px 20px;
         padding: 16px 18px 14px 18px; color: #e0bfb8; backdrop-filter: blur(18px);
         box-shadow: inset 0 1px rgba(255, 255, 255, 0.10), inset 0 -1px rgba(183, 110, 121, 0.35);"""
WINDOW_CSS = f"""
window.dropdown {{ background: transparent; }}
window.click-catcher {{ background: {layer_shell.CATCHER_BACKGROUND}; }}
"""  # the flyout windows' own backgrounds
SHARED_CSS = (
    """
window.dropdown .panel { """
    + PANEL_GLASS
    + """ }
window.dropdown .title { font-weight: bold; font-size: 12pt; color: #f0d4cf; margin: 0 4px 8px 4px; }
window.dropdown entry { background: rgba(26, 16, 19, 0.75); color: #e0bfb8; border: 1px solid rgba(183, 110, 121, 0.45);
        border-radius: 8px; min-height: 30px; caret-color: #b76e79; box-shadow: none; outline: none; }
window.dropdown entry:focus-within { border-color: #b76e79; }
window.dropdown entry image { color: #b76e79; }
window.dropdown scrolledwindow, window.dropdown list { background: transparent; }
window.dropdown .section { color: #b76e79; font-weight: bold; font-size: 9pt; letter-spacing: 1px;
           margin: 14px 4px 4px 4px; padding-bottom: 4px; border-bottom: 1px solid rgba(183, 110, 121, 0.35); }
window.dropdown .columns { color: rgba(224, 191, 184, 0.5); font-size: 8.5pt; padding: 4px 10px 2px 10px; }
window.dropdown row { padding: 6px 10px; border-radius: 10px; color: #e0bfb8; outline: none; background: transparent; }
window.dropdown row:hover { background: rgba(224, 191, 184, 0.08); }
window.dropdown row:selected, window.dropdown row:focus { background: rgba(183, 110, 121, 0.28); color: #ffffff;
                          box-shadow: inset 0 0 0 1px rgba(224, 191, 184, 0.22); }
window.dropdown row:disabled { color: rgba(224, 191, 184, 0.5); }
window.dropdown .mark { color: #b76e79; font-weight: bold; }
window.dropdown .current { font-weight: bold; color: #f0d4cf; }
window.dropdown .dim { color: rgba(224, 191, 184, 0.6); }
window.dropdown row:selected .dim, window.dropdown row:focus .dim { color: rgba(255, 255, 255, 0.75); }
window.dropdown .bar { background: rgba(224, 191, 184, 0.18); border-radius: 1px; }
window.dropdown .bar.on { background: #b76e79; }
window.dropdown .control { padding: 2px 10px; }
window.dropdown .control-label { color: #e0bfb8; }
window.dropdown .control-value { color: rgba(224, 191, 184, 0.6); }
window.dropdown .info { padding: 2px 10px; }
window.dropdown .info-label { color: rgba(224, 191, 184, 0.6); }
window.dropdown .info-value { color: #e0bfb8; }
/* GTK's own theme outlines a slider's trough and focused fields in its blue accent: none of it in the flyouts. */
window.dropdown scale { outline: none; }
window.dropdown scale trough { background: rgba(224, 191, 184, 0.18); min-height: 4px; border-radius: 2px;
               border: none; outline: none; box-shadow: none; }
window.dropdown scale highlight { background: #b76e79; border-radius: 2px; }
window.dropdown scale slider { background: #f0d4cf; min-width: 14px; min-height: 14px; border-radius: 7px; margin: -6px;
               box-shadow: none; }
window.dropdown scale:focus-within slider { background: #ffffff; }
/* Form controls (clock settings, password prompt) */
window.dropdown .setting { padding: 5px 2px; }
window.dropdown .setting-label { color: #e0bfb8; }
window.dropdown .setting-detail { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.dropdown .error { font-size: 9pt; color: #e8737c; }
window.dropdown switch { background: rgba(224, 191, 184, 0.18); border: none; border-radius: 13px; box-shadow: none; }
window.dropdown switch:checked { background: #b76e79; }
window.dropdown switch slider { background: #f0d4cf; border: none; border-radius: 11px; min-width: 20px;
                min-height: 20px; box-shadow: none; }
window.dropdown spinbutton { background: rgba(26, 16, 19, 0.75); color: #e0bfb8;
             border: 1px solid rgba(183, 110, 121, 0.45); border-radius: 8px; box-shadow: none; }
window.dropdown spinbutton button { background: none; border: none; color: #b76e79; box-shadow: none; }
window.dropdown spinbutton:focus-within { border-color: #b76e79; outline: none; box-shadow: none; }
window.dropdown selection { background: rgba(183, 110, 121, 0.55); color: #ffffff; }
window.dropdown *:focus-visible { outline-color: rgba(224, 191, 184, 0.55); }
window.dropdown button.pill { background: rgba(26, 16, 19, 0.75); color: #e0bfb8;
              border: 1px solid rgba(183, 110, 121, 0.45); border-radius: 8px; box-shadow: none; min-height: 28px;
              padding: 0 10px; }
window.dropdown button.pill:checked, window.dropdown button.pill.primary { background: #b76e79; color: #1a0f12;
                                                                          font-weight: bold; }
window.dropdown button.pill:hover { border-color: #e0bfb8; }
"""
)
CSS = WINDOW_CSS + SHARED_CSS  # every flyout rule, installed once per display

FLYOUT_SCOPE = "window.dropdown"


def css_scoped(scope: str) -> str:
    """The shared rose gold rules (entries, pill buttons, scrolled lists...) for the windows ``scope`` selects.

    desktop-menus' window switcher drew its widgets with these same rules; it lives in a process with other surfaces,
    so they are scoped to its own window as the flyouts' are to theirs.
    """
    return SHARED_CSS.replace(f"{FLYOUT_SCOPE} ", f"{scope} ")


type Action = Callable[[], object]


@dataclass(frozen=True)
class Column:
    """A table column; ``meter`` columns show their text followed by four bars filled from Item.meters."""

    key: str
    align: str = "start"
    dim: bool = False
    name: bool = False
    meter: bool = False


@dataclass
class Item:
    """A row: ``cells`` maps column keys to text, or holds a single "label" for a full-width row.

    Rows without an action are dimmed and cannot be chosen. ``key`` keeps the selection on the same row when the
    menu is updated.
    """

    cells: dict[str, str]
    action: Action | None = None
    active: bool = False
    meters: dict[str, int | None] = field(default_factory=dict)
    key: str = ""

    def __post_init__(self) -> None:
        """Give the row its key: its cells, unless one was given."""
        if not self.key:
            self.key = json.dumps(self.cells, sort_keys=True)


@dataclass
class Section:
    """A titled group of rows, with optional column headers."""

    title: str
    headers: dict[str, str] | None = None
    items: list[Item] = field(default_factory=list)


@dataclass
class Control:
    """A live slider above the list (a volume): ``on_change`` gets each new 0-100 value at once."""

    label: str
    value: int
    on_change: Callable[[int], object]
    suffix: str = "%"


@dataclass(frozen=True)
class Anchor:
    """Where the flyout hangs from: the bar item's place on its monitor, in logical pixels."""

    monitor: Gdk.Monitor
    x: int
    width: int
    bar_width: int


def fit(text: str, width: int = NAME_MAX) -> str:
    """``text`` shortened with an ellipsis to at most ``width`` characters."""
    return text if len(text) <= width else text[: width - 1] + "…"


def bar_count(percent: int | None) -> int:
    """How many of the four meter bars ``percent`` fills."""
    return 0 if percent is None or percent <= 0 else min(METER_BARS, 1 + percent // METER_STEP)


def render_text(columns: Sequence[Column], sections: Sequence[Section]) -> str:
    """The table as plain text (for checking a menu's content without a window)."""
    rows = [s.headers for s in sections if s.headers] + [
        i.cells for s in sections for i in s.items if "label" not in i.cells
    ]
    width = {c.key: max([len(fit(r.get(c.key, ""))) for r in rows] or [0]) for c in columns}

    def line(mark: str, cells: dict[str, str]) -> str:
        if "label" in cells:
            return f"{mark} {cells['label']}"
        parts = [f"{fit(cells.get(c.key, '')):{'>' if c.align == 'end' else '<'}{width[c.key]}}" for c in columns]
        return f"{mark} " + "  ".join(parts).rstrip()

    out: list[str] = []
    for section in sections:
        out += ["", section.title]
        if section.headers:
            out.append(line(" ", section.headers))
        out += [line("✓" if item.active else " ", item.cells) for item in section.items]
    return "\n".join(out[1:])


def signature(sections: Sequence[Section]) -> tuple[object, ...]:
    """What a table shows, to tell whether new sections would look any different (actions are not compared)."""
    return tuple(
        (
            section.title,
            tuple(sorted((section.headers or {}).items())),
            tuple(
                (
                    item.key,
                    tuple(sorted(item.cells.items())),
                    item.active,
                    item.action is not None,
                    tuple(sorted(item.meters.items())),
                )
                for item in section.items
            ),
        )
        for section in sections
    )


def install_css(display: Gdk.Display) -> None:
    """The flyouts' look on ``display`` (once), in the bar's theme."""
    theming.install(display, "flyouts", CSS)


type KeyHandler = Callable[[int, Gdk.ModifierType], bool]


class Flyout:
    """The window side of a flyout: the popup under its item, the click-catcher, and closing.

    ``align`` places the popup against the item: "start" lines up the left edges, "center" centres it under the
    item; either way it stays EDGE_GAP away from the screen edges. ``modal`` is for prompts that appear on their own
    (a password request): it takes the keyboard exclusively and stays until answered instead of closing on a click
    outside or focus loss. ``on_close`` gets the chosen action (None when dismissed) once the windows are gone.
    """

    def __init__(
        self,
        name: str,
        anchor: Anchor | None,
        on_close: Callable[[Action | None], object],
        *,
        align: str = "start",
        modal: bool = False,
    ) -> None:
        """A flyout called ``name`` (its layer namespace) hanging from ``anchor``."""
        self.name, self.anchor, self.on_close, self.align, self.modal = name, anchor, on_close, align, modal
        self.windows: list[Gtk.Window] = []
        self._timers: list[int] = []
        self._was_active = False
        self._focus_check: int | None = None

    @property
    def is_open(self) -> bool:
        """Whether the flyout is on screen."""
        return bool(self.windows)

    def close(self, action: Action | None = None) -> None:
        """Take the flyout away; ``on_close`` then gets ``action``."""
        if not self.windows:
            return
        closing = self.windows[:]
        self.windows.clear()  # first, so focus-out during destroy does not close twice
        for timer in self._timers:
            GLib.source_remove(timer)
        self._timers.clear()
        if self._focus_check is not None:
            GLib.source_remove(self._focus_check)
            self._focus_check = None
        for window in closing:
            window.destroy()
        self.on_close(action)

    def every(self, seconds: float, callback: Callable[[], object]) -> None:
        """Call ``callback`` every ``seconds`` while the flyout is open."""

        def tick() -> bool:
            callback()
            return True

        self._timers.append(GLib.timeout_add(int(seconds * 1000), tick))

    def open(
        self,
        panel: Gtk.Widget,
        on_key: KeyHandler | None = None,
        focus: Gtk.Widget | None = None,
        key_capture: Gtk.SearchEntry | None = None,
    ) -> None:
        """Show ``panel`` under the item.

        ``on_key`` sees key presses first (True consumes them), ``focus`` gets the keyboard once the popup is up, and
        typing anywhere goes to the ``key_capture`` search entry.
        """
        display = self.anchor.monitor.get_display() if self.anchor is not None else Gdk.Display.get_default()
        if display is not None:
            install_css(display)
        popup = Gtk.Window(child=panel)
        popup.add_css_class("dropdown")
        layer_shell.init(popup, self.name, layer_shell.Layer.OVERLAY, layer_shell.Keyboard.ON_DEMAND)
        if self.anchor is not None:
            layer_shell.set_monitor(popup, self.anchor.monitor)
        keys = Gtk.EventControllerKey(name=KEYS_CONTROLLER)
        keys.connect("key-pressed", self._key_pressed, on_key)
        popup.add_controller(keys)
        if key_capture is not None:
            key_capture.set_key_capture_widget(popup)
        if self.modal:
            layer_shell.set_keyboard(popup, layer_shell.Keyboard.EXCLUSIVE)
        else:
            self._catcher()
            # ON_DEMAND, not EXCLUSIVE: while a layer holds exclusive keyboard focus Hyprland sends pointer input
            # only to that layer, so the click-catcher would never see a click outside the menu.
            popup.connect("notify::is-active", self._focus_changed)
        popup.connect("close-request", self._close_request)
        self.windows.append(popup)
        self._place(popup)
        popup.present()
        if focus is not None:
            focus.grab_focus()

    def _catcher(self) -> None:
        """A transparent full-screen layer under the popup: a click anywhere else (the bar included) closes it."""
        catcher = Gtk.Window()
        catcher.add_css_class("click-catcher")
        layer_shell.init(catcher, f"{self.name}-catcher", layer_shell.Layer.TOP, layer_shell.Keyboard.NONE)
        if self.anchor is not None:
            layer_shell.set_monitor(catcher, self.anchor.monitor)
        layer_shell.anchor(catcher, set(layer_shell.Edge))
        layer_shell.cover_others(catcher)
        click = Gtk.GestureClick()
        click.connect("pressed", lambda *_: self.close())
        catcher.add_controller(click)
        catcher.present()
        self.windows.append(catcher)

    def _place(self, popup: Gtk.Window) -> None:
        """Directly under the bar (it reserves its height), lined up with the item, kept off the screen edges."""
        if self.anchor is None:
            layer_shell.anchor(popup, {layer_shell.Edge.TOP})
            return
        width = popup.measure(Gtk.Orientation.HORIZONTAL, -1)[1]
        x, item_width, bar_width = self.anchor.x, self.anchor.width, self.anchor.bar_width
        left = x + (item_width - width) // 2 if self.align == "center" else x
        margin = max(EDGE_GAP, min(left, bar_width - width - EDGE_GAP))
        layer_shell.anchor(popup, {layer_shell.Edge.TOP, layer_shell.Edge.LEFT}, {layer_shell.Edge.LEFT: margin})

    def _key_pressed(
        self, _keys: Gtk.EventControllerKey, keyval: int, _code: int, state: Gdk.ModifierType, on_key: KeyHandler | None
    ) -> bool:
        if on_key is not None and on_key(keyval, state):
            return True
        if keyval == Gdk.KEY_Escape:
            self.close()
            return True
        return False

    def _focus_changed(self, popup: Gtk.Window, _pspec: object) -> None:
        if popup.is_active():
            self._was_active = True
        elif self._was_active and self.windows and self._focus_check is None:
            # Decided once the events already received are handled: a compositor may take the keyboard away and give
            # it straight back (Sway does on a click inside the popup); only focus that has really moved elsewhere
            # (another window, a shortcut) closes the flyout.
            self._focus_check = GLib.idle_add(self._focus_settled, popup)

    def _focus_settled(self, popup: Gtk.Window) -> bool:
        self._focus_check = None
        if self.windows and not popup.is_active():
            self.close()
        return False

    def _close_request(self, _window: Gtk.Window) -> bool:
        self.close()
        return True


class MenuRow(Gtk.ListBoxRow):
    """A row of a menu, with the section and item it shows and the text the search matches."""

    __gtype_name__ = "NeodeskFlyoutRow"

    def __init__(self, child: Gtk.Widget, section: int, item: Item, search: str) -> None:
        """A row showing ``child``."""
        super().__init__(child=child)
        self.section, self.item, self.search = section, item, search
        # what the row says, for screen readers (its cells are separate labels)
        a11y.name(self, " ".join(str(text) for text in item.cells.values() if text))


@dataclass
class MenuSpec:
    """What a menu shows (the arguments of desktop-menus' ``show``)."""

    title: str
    placeholder: str
    columns: Sequence[Column]
    sections: list[Section]
    controls: list[Control] = field(default_factory=list)
    controls_title: str | None = None
    info: list[tuple[str, str]] = field(default_factory=list)
    info_title: str | None = None
    searchable: bool = True


class Menu:
    """A flyout menu: a table of sections of rows, sliders and facts above it, and a search box.

    ``open`` shows it; the chosen row's action runs once the flyout has closed. ``update`` replaces the sections in
    place (the selection stays on the same row), for menus whose content changes while they are open.
    """

    def __init__(self, flyout_name: str, anchor: Anchor | None, spec: MenuSpec) -> None:
        """A menu called ``flyout_name`` hanging from ``anchor``."""
        self.spec = spec
        self.flyout = Flyout(flyout_name, anchor, self._closed)
        self.groups = {
            key: Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL) for key in ["mark", *(c.key for c in spec.columns)]
        }
        self.current = spec.sections
        self.listbox = Gtk.ListBox(selection_mode=Gtk.SelectionMode.BROWSE)
        self.search = Gtk.SearchEntry(placeholder_text=spec.placeholder)
        a11y.name(self.search, spec.placeholder)
        self.sliders: list[tuple[Control, Gtk.Scale, Gtk.Label]] = []
        self.info_grid: Gtk.Grid | None = None
        self.panel = self._panel()

    @property
    def is_open(self) -> bool:
        """Whether the menu is on screen."""
        return self.flyout.is_open

    def open(self) -> None:
        """Show the menu (starting on the current choice)."""
        self.populate(self.spec.sections)
        first = self.listbox.get_selected_row()
        focus: Gtk.Widget | None = self.search if self.spec.searchable else first
        self.flyout.open(self.panel, self._key_pressed, focus, self.search if self.spec.searchable else None)

    def close(self) -> None:
        """Dismiss the menu."""
        self.flyout.close()

    def update(
        self, sections: list[Section], controls: Sequence[int] = (), info: list[tuple[str, str]] | None = None
    ) -> None:
        """Show new ``sections``, ``info`` facts, and slider values (unless a slider is being dragged).

        Rows are rebuilt only when what they show changed: sources that report often (Bluetooth signal strengths
        while scanning) would otherwise rebuild the table under the pointer several times a second.
        """
        if signature(sections) != signature(self.current):
            self.populate(sections)
        if info is not None and info != self.spec.info and self.info_grid is not None:
            self.spec.info = info
            self._fill_info(self.info_grid)
        for (control, slider, value_label), value in zip(self.sliders, controls, strict=False):
            if slider.has_focus() or round(slider.get_value()) == value:
                continue  # never move a slider out from under the pointer or the keyboard
            control.value = value
            slider.set_value(value)
            value_label.set_label(f"{value}{control.suffix}")

    def _closed(self, action: Action | None) -> None:
        if action is not None:
            action()

    # Cells -------------------------------------------------------------------------------------------------------

    def _label_cell(self, column: Column, text: str, extra: Sequence[str] = ()) -> Gtk.Label:
        label = Gtk.Label(label=text, xalign=1.0 if column.align == "end" else 0.0)
        if column.name:
            label.set_ellipsize(Pango.EllipsizeMode.END)
            label.set_max_width_chars(NAME_MAX)
            label.set_width_chars(NAME_WIDTH_CHARS)
        for css_class in (["dim"] if column.dim else []) + list(extra):
            label.add_css_class(css_class)
        self.groups[column.key].add_widget(label)
        return label

    def _meter_cell(self, column: Column, text: str, percent: int | None) -> Gtk.Box:
        box = Gtk.Box(spacing=8)
        box.append(Gtk.Label(label=text, xalign=1.0, width_chars=METER_TEXT_CHARS))
        if percent is not None:
            bars = Gtk.Box(spacing=2, valign=Gtk.Align.CENTER)
            for index in range(METER_BARS):
                bar = Gtk.Box(valign=Gtk.Align.END)
                bar.set_size_request(METER_BAR_WIDTH, METER_BAR_BASE + METER_BAR_RISE * index)
                bar.add_css_class("bar")
                if index < bar_count(percent):
                    bar.add_css_class("on")
                bars.append(bar)
            box.append(bars)
        self.groups[column.key].add_widget(box)
        return box

    def _mark_cell(self, text: str, classes: Sequence[str] = ()) -> Gtk.Label:
        label = Gtk.Label(label=text)
        for css_class in classes:
            label.add_css_class(css_class)
        self.groups["mark"].add_widget(label)
        return label

    def _headers_row(self, headers: dict[str, str]) -> Gtk.Box:
        box = Gtk.Box(spacing=12)
        box.add_css_class("columns")
        box.append(self._mark_cell(""))
        for column in self.spec.columns:
            label = Gtk.Label(label=headers.get(column.key, ""), xalign=1.0 if column.align == "end" else 0.0)
            self.groups[column.key].add_widget(label)
            box.append(label)
        return box

    # Rows --------------------------------------------------------------------------------------------------------

    def populate(self, sections: list[Section]) -> None:
        """Fill the table with ``sections``, keeping the selection on the same row (else the current choice)."""
        selected = self.listbox.get_selected_row()
        keep_key = selected.item.key if isinstance(selected, MenuRow) else None
        had_focus = selected is not None and selected.has_focus()
        self.listbox.remove_all()
        self.current = sections
        target: MenuRow | None = None
        current_row: MenuRow | None = None
        for index, section in enumerate(sections):
            for item in section.items:
                row = self._row(index, section, item)
                self.listbox.append(row)
                if item.key == keep_key and item.action is not None:
                    target = row
                if current_row is None and item.active and item.action is not None:
                    current_row = row
        chosen = target or current_row or self._first_row()  # start on the current choice
        if chosen is not None:
            self.listbox.select_row(chosen)
            if had_focus:
                chosen.grab_focus()

    def _row(self, index: int, section: Section, item: Item) -> MenuRow:
        box = Gtk.Box(spacing=12)
        box.append(self._mark_cell("✓" if item.active else "", ["mark"]))
        if "label" in item.cells:
            box.append(Gtk.Label(label=item.cells["label"], xalign=0.0))
        else:
            for column in self.spec.columns:
                text = item.cells.get(column.key, "")
                if column.meter:
                    box.append(self._meter_cell(column, text, item.meters.get(column.key)))
                else:
                    box.append(self._label_cell(column, text, ["current"] if column.name and item.active else ()))
        search = " ".join([section.title, *item.cells.values()]).lower()
        row = MenuRow(box, index, item, search)
        if item.action is None:
            row.set_sensitive(False)
            row.set_activatable(False)
        return row

    def _header(self, row: Gtk.ListBoxRow, before: Gtk.ListBoxRow | None) -> None:
        if not isinstance(row, MenuRow):
            return
        if isinstance(before, MenuRow) and before.section == row.section:
            row.set_header(None)
            return
        section = self.current[row.section]
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        heading = Gtk.Label(label=section.title, xalign=0.0)
        heading.add_css_class("section")
        box.append(heading)
        if section.headers:
            box.append(self._headers_row(section.headers))
        row.set_header(box)

    def _first_row(self) -> MenuRow | None:
        index = 0
        row = self.listbox.get_row_at_index(index)
        while row is not None and not (row.get_child_visible() and row.get_sensitive()):
            index += 1
            row = self.listbox.get_row_at_index(index)
        return row if isinstance(row, MenuRow) else None

    def _filter(self, row: Gtk.ListBoxRow) -> bool:
        return isinstance(row, MenuRow) and self.search.get_text().lower() in row.search

    def _searched(self, *_args: object) -> None:
        self.listbox.invalidate_filter()
        self.listbox.invalidate_headers()
        row = self._first_row()
        if row is not None:
            self.listbox.select_row(row)

    def _search_activated(self, *_args: object) -> None:
        row = self.listbox.get_selected_row() or self._first_row()
        if isinstance(row, MenuRow):
            self.flyout.close(row.item.action)

    def _activated(self, _listbox: Gtk.ListBox, row: Gtk.ListBoxRow) -> None:
        if isinstance(row, MenuRow):
            self.flyout.close(row.item.action)

    def _key_pressed(self, keyval: int, _state: Gdk.ModifierType) -> bool:
        if keyval in {Gdk.KEY_Down, Gdk.KEY_Up} and self.search.has_focus():
            row = self.listbox.get_selected_row() or self._first_row()
            if row is not None:
                row.grab_focus()
            return True
        return False

    # The panel ---------------------------------------------------------------------------------------------------

    def _panel(self) -> Gtk.Box:
        spec = self.spec
        self.listbox.set_header_func(self._header)
        self.listbox.set_filter_func(self._filter)
        self.listbox.connect("row-activated", self._activated)
        self.search.connect("search-changed", self._searched)
        self.search.connect("activate", self._search_activated)
        self.search.connect("stop-search", lambda *_: self.flyout.close())
        scroller = Gtk.ScrolledWindow(
            hscrollbar_policy=Gtk.PolicyType.NEVER,
            propagate_natural_height=True,
            propagate_natural_width=True,
            max_content_height=MAX_LIST_HEIGHT,
        )
        scroller.set_child(self.listbox)
        heading = Gtk.Label(label=spec.title, xalign=0.0)
        heading.add_css_class("title")
        panel = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        panel.add_css_class("panel")
        panel.append(heading)
        if spec.info:
            self._info(panel)
        if spec.controls:
            self._controls(panel)
        if spec.searchable:
            panel.append(self.search)
        panel.append(scroller)
        return panel

    def _section_title(self, panel: Gtk.Box, title: str | None) -> None:
        if title:
            label = Gtk.Label(label=title, xalign=0.0)
            label.add_css_class("section")
            panel.append(label)

    def _info(self, panel: Gtk.Box) -> None:
        self._section_title(panel, self.spec.info_title)
        grid = Gtk.Grid(column_spacing=24, row_spacing=4)
        grid.add_css_class("info")
        self._fill_info(grid)
        grid.set_margin_bottom(4)
        panel.append(grid)
        self.info_grid = grid

    def _fill_info(self, grid: Gtk.Grid) -> None:
        while (child := grid.get_first_child()) is not None:
            grid.remove(child)
        for index, (key, value) in enumerate(self.spec.info):
            key_label = Gtk.Label(label=key, xalign=0.0)
            key_label.add_css_class("info-label")
            value_label = Gtk.Label(label=value, xalign=0.0)
            value_label.add_css_class("info-value")
            grid.attach(key_label, 0, index, 1, 1)
            grid.attach(value_label, 1, index, 1, 1)

    def _controls(self, panel: Gtk.Box) -> None:
        self._section_title(panel, self.spec.controls_title)
        grid = Gtk.Grid(column_spacing=12, row_spacing=2)
        for index, control in enumerate(self.spec.controls):
            name_label = Gtk.Label(label=control.label, xalign=0.0)
            name_label.add_css_class("control-label")
            value_label = Gtk.Label(
                label=f"{control.value}{control.suffix}", xalign=1.0, width_chars=CONTROL_VALUE_CHARS
            )
            value_label.add_css_class("control-value")
            slider = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1)
            slider.set_value(control.value)
            slider.set_draw_value(False)
            slider.set_hexpand(True)
            slider.add_css_class("control")
            a11y.name(slider, control.label)
            slider.connect("value-changed", self._moved, control, value_label)
            grid.attach(name_label, 0, index, 1, 1)
            grid.attach(slider, 1, index, 1, 1)
            grid.attach(value_label, 2, index, 1, 1)
            self.sliders.append((control, slider, value_label))
        grid.add_css_class("control")
        grid.set_margin_bottom(8)
        panel.append(grid)

    def _moved(self, slider: Gtk.Scale, control: Control, value_label: Gtk.Label) -> None:
        value = round(slider.get_value())
        if value == control.value:
            return  # set by update(), not by the person dragging
        control.value = value
        value_label.set_label(f"{value}{control.suffix}")
        control.on_change(value)
