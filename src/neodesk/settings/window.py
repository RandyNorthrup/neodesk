"""The Settings overlay: a sidebar of pages and the selected page, as a centred glass sheet."""

from collections.abc import Sequence

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.settings import page as page_view  # noqa: E402
from neodesk.settings.controls import PageSpec  # noqa: E402
from neodesk.ui import a11y, overlay  # noqa: E402

WIDTH_PX = 940
HEIGHT_PX = 640
SIDEBAR_PX = 230
COLUMN_GAP_PX = 20
CSS = """
.settings-sidebar row { border-radius: 10px; padding: 6px 10px; }
.settings-sidebar row:selected { background: rgba(255, 255, 255, 0.14); }
.settings-section { font-size: 8.5pt; font-weight: bold; letter-spacing: 1px; margin-top: 8px; }
.settings-row { padding: 8px 12px; border-radius: 12px; background: rgba(255, 255, 255, 0.04); }
.settings-detail { font-size: 9pt; opacity: 0.75; }
.settings-message { padding: 8px 12px; border-radius: 12px; background: rgba(232, 115, 124, 0.14); }
.settings-danger { background: #e8737c; color: #1a0f12; }
"""


class Settings:
    """The overlay; ``open`` shows a page by id."""

    def __init__(self, specs: Sequence[PageSpec]) -> None:
        """Build the overlay with ``specs`` in sidebar order (pages are built when first shown)."""
        if not specs:
            msg = "Settings needs at least one page"
            raise ValueError(msg)
        self.specs = list(specs)
        self.pages: dict[str, page_view.Page] = {}
        self.surface = overlay.Overlay("neodesk-settings", "Settings", on_closed=self._closed)
        provider = Gtk.CssProvider()
        provider.load_from_string(CSS)
        display = Gdk.Display.get_default()
        if display is not None:
            Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
        sheet = Gtk.Box(spacing=COLUMN_GAP_PX)  # the sidebar, the page and the close button each stand apart
        sheet.add_css_class("neodesk-glass")
        sheet.add_css_class("neodesk-sheet")
        sheet.set_size_request(WIDTH_PX, HEIGHT_PX)
        sidebar = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, width_request=SIDEBAR_PX)
        title = Gtk.Label(label="Settings", xalign=0)
        title.add_css_class("heading")
        sidebar.append(title)
        self.list = Gtk.ListBox(selection_mode=Gtk.SelectionMode.SINGLE)
        self.list.add_css_class("settings-sidebar")
        a11y.name(self.list, "Settings pages")
        for spec in self.specs:
            row = Gtk.Box(spacing=10)
            row.append(Gtk.Image.new_from_icon_name(spec.icon))
            row.append(Gtk.Label(label=spec.title, xalign=0))
            self.list.append(row)
            list_row = self.list.get_last_child()
            if isinstance(list_row, Gtk.ListBoxRow):
                a11y.name(list_row, spec.title)
        self.list.connect("row-selected", self._selected)
        sidebar.append(self.list)
        sheet.append(sidebar)
        # Each page as tall as itself: a stack is as tall as its tallest page by default, so a short page scrolled
        # on into empty space.
        self.stack = Gtk.Stack(hexpand=True, vhomogeneous=False, transition_type=Gtk.StackTransitionType.CROSSFADE)
        self.scroller = Gtk.ScrolledWindow(child=self.stack, hexpand=True, hscrollbar_policy=Gtk.PolicyType.NEVER)
        sheet.append(self.scroller)
        close = Gtk.Button(icon_name="window-close-symbolic", valign=Gtk.Align.START)
        a11y.name(close, "Close Settings")
        close.connect("clicked", lambda *_: self.surface.close())
        sheet.append(close)
        self.surface.set_child(sheet)

    @property
    def is_open(self) -> bool:
        """Whether Settings is showing."""
        return self.surface.is_open

    @property
    def current(self) -> str:
        """The id of the page on show."""
        return self.stack.get_visible_child_name() or self.specs[0].id

    def _spec(self, page_id: str) -> PageSpec:
        """The page ``page_id``'s spec; LookupError naming the pages there are."""
        spec = next((s for s in self.specs if s.id == page_id), None)
        if spec is None:
            msg = f"no Settings page {page_id!r} (pages: {', '.join(s.id for s in self.specs)})"
            raise LookupError(msg)
        return spec

    def page(self, page_id: str) -> page_view.Page:
        """The page with ``page_id``, built on first use."""
        if page_id not in self.pages:
            self.pages[page_id] = page_view.Page(self._spec(page_id))
            self.stack.add_named(self.pages[page_id].root, page_id)
        return self.pages[page_id]

    def show_page(self, page_id: str) -> None:
        """Show ``page_id`` (values re-read) and select it in the sidebar."""
        shown = self.page(page_id)
        shown.refresh()
        name = self.stack.get_visible_child_name()
        previous = self.pages.get(name) if name is not None and name != page_id else None
        if previous is not None:
            previous.set_shown(False)
        focus = self.surface.window.get_focus()
        hidden_focus = previous is not None and focus is not None and focus.is_ancestor(previous.root)
        self.stack.set_visible_child_name(page_id)
        shown.set_shown(self.is_open)
        index = next(i for i, s in enumerate(self.specs) if s.id == page_id)
        row = self.list.get_row_at_index(index)
        if row is not None and self.list.get_selected_row() is not row:
            self.list.select_row(row)
        if hidden_focus and row is not None:
            # The keyboard was in the page that went away; it stayed there, unseen, and typing changed a field
            # nobody could see. It goes to the page's row in the sidebar.
            row.grab_focus()

    def open(self, page_id: str | None = None) -> None:
        """Open Settings on ``page_id`` (default: the page shown last, or the first)."""
        self.surface.open()
        self.show_page(page_id or self.current)

    def show_message(self, text: str) -> None:
        """Show ``text`` on the page on show (an operation that finished later)."""
        if self.current in self.pages:
            self.pages[self.current].show_message(text)

    def refresh_current(self) -> None:
        """Re-read the page on show (the system changed under it)."""
        if self.is_open and self.current in self.pages:
            self.pages[self.current].refresh()

    def toggle(self, page_id: str | None = None) -> bool:
        """Open (on ``page_id``) or close; returns whether it is now open (a page that does not exist opens nothing)."""
        if page_id is not None:
            self._spec(page_id)
        if self.is_open and (page_id is None or page_id == self.current):
            self.surface.close()
            return False
        self.open(page_id)
        return True

    def _closed(self) -> None:
        if self.current in self.pages:
            self.pages[self.current].set_shown(False)

    def _selected(self, _list: Gtk.ListBox, row: Gtk.ListBoxRow | None) -> None:
        if row is not None:
            page_id = self.specs[row.get_index()].id
            if page_id != self.stack.get_visible_child_name():
                self.show_page(page_id)
