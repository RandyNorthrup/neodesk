"""The launcher surface: a glass search pill a fifth of the way down the screen that grows results as you type.

Enter opens the selection with its default app; Ctrl+Enter shows a file in the file manager or copies a link;
Up/Down/Tab move the selection; Esc clears the search, then closes; a click outside closes. Suggestions are
fetched in a thread after a pause in typing and never move the selection.
"""

import threading
from collections.abc import Callable
from dataclasses import dataclass

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, Gio, GLib, Gtk, Pango  # noqa: E402 - must follow gi.require_version

from neodesk import config, desktop_entries, launching, paths  # noqa: E402
from neodesk.compositor.base import Backend, CompositorError  # noqa: E402
from neodesk.indexer import store  # noqa: E402
from neodesk.launcher import calculator, ranking, sources_web  # noqa: E402
from neodesk.ui import a11y, overlay  # noqa: E402

WIDTH_PX = 680
TOP_FRACTION = 0.22
FALLBACK_SCREEN_HEIGHT = 800
BOTTOM_ROOM_PX = 120  # the pill keeps this far above the screen's bottom edge (the dock's resting orb is there)
MIN_RESULTS_PX = 200  # the results' scroller is never capped lower than this
ICON_PX, CALC_ICON_PX = 32, 40
SUGGEST_DELAY_MS = 150
PLACEHOLDER = "Search apps, files, folders and the web"
HINT = "⏎ open    ctrl+⏎ show in folder / copy link    esc close"
CSS = """
.launcher-pill { border-radius: 30px; }
.launcher-pill.expanded { border-radius: 24px; }
.launcher-search { padding: 4px 22px; }
entry.launcher-entry { background: none; border: none; box-shadow: none; outline: none; font-size: 17pt;
                       min-height: 52px; padding: 0 0 0 12px; }
.launcher-results { padding: 8px 10px 6px 10px; }
.launcher-section { font-weight: bold; font-size: 8.5pt; letter-spacing: 1px; margin: 10px 12px 4px 12px; }
.launcher-row { padding: 6px 12px; border-radius: 12px; border: 1px solid transparent; }
.launcher-row:hover { background: rgba(255, 255, 255, 0.07); }
.launcher-row.selected { background: rgba(255, 255, 255, 0.16); border-color: rgba(255, 255, 255, 0.25); }
.launcher-title { font-size: 11pt; }
.launcher-detail, .launcher-kind, .launcher-hint { font-size: 9pt; opacity: 0.75; }
.launcher-hint { margin: 6px 12px 0 12px; padding-top: 6px; border-top: 1px solid rgba(255, 255, 255, 0.12); }
.launcher-calc .launcher-title { font-size: 20pt; font-weight: bold; }
"""


@dataclass
class Environment:
    """What the launcher reads."""

    dirs: paths.XdgDirs
    settings: config.SearchConfig
    compositor: Backend | None


class Launcher:
    """Owns the launcher overlay; ``toggle`` opens it (optionally with a query) or closes it."""

    def __init__(self, env: Environment, opener: Callable[[ranking.Result, bool], None] | None = None) -> None:
        """Build the surface (hidden)."""
        self.env = env
        self.opener = opener or self._open_result
        self.surface = overlay.Overlay("neodesk-launcher", "Launcher", scrim=False, on_closed=self._closed)
        self.rows: list[tuple[Gtk.Widget, ranking.Result]] = []
        self.selected: int | None = None
        self.suggested: dict[str, list[str]] = {}
        self.suggest_source: int | None = None
        self.apps: list[desktop_entries.App] = []
        self.websites: sources_web.Websites | None = None
        self._websites_wanted = (
            0  # the newest history read asked for; an older one (the launcher closed since) is dropped
        )
        self.apps_stale = True
        self._app_monitor = Gio.AppInfoMonitor.get()  # kept: GIO stops telling once it is dropped
        self._app_monitor.connect("changed", lambda *_: setattr(self, "apps_stale", True))
        self.usage = ranking.Usage(env.dirs.state_dir / ranking.USAGE_FILE)
        self.favicons: dict[str, Gio.Icon | None] = {}
        self._build()

    def _build(self) -> None:
        provider = Gtk.CssProvider()
        provider.load_from_string(CSS)
        display = Gdk.Display.get_default()
        if display is not None:
            Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
        self.pill = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, width_request=WIDTH_PX)
        self.pill.add_css_class("neodesk-glass")
        self.pill.add_css_class("launcher-pill")
        search = Gtk.Box()
        search.add_css_class("launcher-search")
        search.append(Gtk.Image(icon_name="system-search-symbolic", pixel_size=24))
        self.entry = Gtk.Entry(placeholder_text=PLACEHOLDER, hexpand=True)
        self.entry.add_css_class("launcher-entry")
        a11y.name(self.entry, "Search")
        self.entry.connect("changed", lambda *_: self.refresh())
        self.entry.connect("activate", lambda *_: self.activate(reveal=False))
        search.append(self.entry)
        self.pill.append(search)
        self.list = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.scroller = Gtk.ScrolledWindow(
            child=self.list, hscrollbar_policy=Gtk.PolicyType.NEVER, propagate_natural_height=True
        )
        hint = Gtk.Label(label=HINT, xalign=0)
        hint.add_css_class("launcher-hint")
        self.results_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, visible=False)
        self.results_box.add_css_class("launcher-results")
        self.results_box.append(self.scroller)
        self.results_box.append(hint)
        self.pill.append(self.results_box)
        self._room = 0  # how tall the whole pill may be on the screen it opened on
        self._chrome: int | None = None  # the pill's height less the results' scroller, measured once per opening
        self.surface.set_child(self.pill)
        keys = Gtk.EventControllerKey(propagation_phase=Gtk.PropagationPhase.CAPTURE)
        keys.connect("key-pressed", self._key_pressed)
        self.surface.window.add_controller(keys)

    @property
    def is_open(self) -> bool:
        """Whether the launcher is showing."""
        return self.surface.is_open

    def toggle(self, query: str = "") -> bool:
        """Open (with ``query``) or close; returns whether it is now open."""
        if self.surface.is_open:
            self.surface.close()
            return False
        if self.apps_stale:  # GIO says when apps are installed or removed; reading them on every open cost ~30 ms
            self.apps, self.apps_stale = desktop_entries.installed(), False
        if self.env.settings.browser_history and self.websites is None:
            self._read_websites()
        height = FALLBACK_SCREEN_HEIGHT
        if self.env.compositor is not None:
            try:
                height = self.env.compositor.focused_monitor().logical_size[1]
            except CompositorError:
                height = FALLBACK_SCREEN_HEIGHT
        top = int(height * TOP_FRACTION)
        self.surface.place_at_top(top)
        self._room = height - top - BOTTOM_ROOM_PX  # how tall the whole pill may be on this screen
        self._chrome = None  # the text size may have changed since the last opening
        self.entry.set_text(query)
        self.refresh()
        self.surface.open()
        self.entry.grab_focus()
        self.entry.set_position(-1)
        return True

    def _read_websites(self) -> None:
        """Read the browsers' history and bookmarks on a worker thread; their results join the list when ready.

        Reading and weighing the history took ~250 ms (most of the launcher's opening time) on the main loop. The
        launcher now appears at once with apps and files, and websites follow; history is still dropped on close.
        """
        self._websites_wanted += 1
        wanted = self._websites_wanted
        profiles = sources_web.profiles(self.env.dirs.config_home, self.env.settings.browsers)

        def read() -> None:
            websites = sources_web.Websites(profiles)
            GLib.idle_add(self._websites_read, wanted, websites)

        threading.Thread(target=read, name="launcher-history", daemon=True).start()

    def _websites_read(self, wanted: int, websites: sources_web.Websites) -> bool:
        if wanted == self._websites_wanted and self.is_open:
            self.websites = websites
            self.refresh(keep_selection=True)  # what was typed meanwhile gets its websites too
        return False

    def sources(self) -> ranking.Sources:
        """Where results come from right now."""
        return ranking.Sources(
            self.apps, self.env.dirs.cache_dir / store.DB_NAME, self.env.dirs.home, self.websites, self.usage
        )

    def _fit_results(self) -> None:
        """Cap the results' scroller so that the whole pill, not only its results, keeps BOTTOM_ROOM_PX clear.

        (The cap was the room left under the pill's top, as if the results were all of it: the search row, the hint
        and the paddings, about 90 px, then reached over the dock's orb.)
        """
        if self._chrome is None:  # the pill's height less the scroller's: the search row, the hint, paddings
            whole = self.pill.measure(Gtk.Orientation.VERTICAL, -1)[1]
            self._chrome = whole - self.scroller.measure(Gtk.Orientation.VERTICAL, -1)[1]
        self.scroller.set_max_content_height(max(MIN_RESULTS_PX, self._room - self._chrome))

    def refresh(self, *, keep_selection: bool = False) -> None:
        """Show results for the search text (``keep_selection`` keeps the selected row when suggestions arrive)."""
        selected_key = self.rows[self.selected][1].key if keep_selection and self.selected is not None else None
        while (child := self.list.get_first_child()) is not None:
            self.list.remove(child)
        self.rows, self.selected = [], None
        query = self.entry.get_text().strip()
        self.results_box.set_visible(bool(query))
        if not query:
            self.pill.remove_css_class("expanded")
            return
        self.pill.add_css_class("expanded")
        self._fit_results()
        sections = ranking.results(query, self.sources(), self.suggested.get(query, []))
        if not keep_selection:
            self._ask_suggestions(query)
        for title, items in sections:
            heading = Gtk.Label(label=title, xalign=0)
            heading.add_css_class("launcher-section")
            heading.add_css_class("accent-text")
            self.list.append(heading)
            for result in items:
                self._add_row(result)
        keys = [r.key for _, r in self.rows]
        self.select(keys.index(selected_key) if selected_key in keys else 0)

    def _icon_for(self, result: ranking.Result) -> Gio.Icon | None:
        if result.favicon_of is None or self.websites is None:
            return result.icon
        url = result.favicon_of.url
        if url not in self.favicons:
            data = self.websites.favicon(result.favicon_of)
            self.favicons[url] = Gio.BytesIcon.new(GLib.Bytes.new(data)) if data else result.icon
        return self.favicons[url]

    def _add_row(self, result: ranking.Result) -> None:
        row = Gtk.Box(spacing=12)
        row.add_css_class("launcher-row")
        if result.kind == "calc":
            row.add_css_class("launcher-calc")
        icon = self._icon_for(result)
        if icon is not None:
            row.append(Gtk.Image(gicon=icon, pixel_size=CALC_ICON_PX if result.kind == "calc" else ICON_PX))
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True, valign=Gtk.Align.CENTER)
        name = Gtk.Label(label=result.title, xalign=0, ellipsize=Pango.EllipsizeMode.MIDDLE, max_width_chars=1)
        name.add_css_class("launcher-title")
        text.append(name)
        if result.detail:
            detail = Gtk.Label(label=result.detail, xalign=0, ellipsize=Pango.EllipsizeMode.START, max_width_chars=1)
            detail.add_css_class("launcher-detail")
            text.append(detail)
        row.append(text)
        kind = Gtk.Label(label="⏎ copies" if result.kind == "calc" else result.kind_label, valign=Gtk.Align.CENTER)
        kind.add_css_class("launcher-kind")
        row.append(kind)
        a11y.name(row, f"{result.title}, {result.kind_label}" if result.kind_label else result.title)
        if result.kind != "notice":
            click = Gtk.GestureClick()
            click.connect("released", lambda *_: self._finish(result, reveal=False))
            row.add_controller(click)
            self.rows.append((row, result))
        self.list.append(row)

    def _ask_suggestions(self, query: str) -> None:
        if self.suggest_source is not None:
            GLib.source_remove(self.suggest_source)
            self.suggest_source = None
        if not self.env.settings.web_suggestions or query in self.suggested or calculator.calculate(query):
            return

        def arrived(found: list[str]) -> bool:
            self.suggested[query] = found
            if self.surface.is_open and found and self.entry.get_text().strip() == query:
                self.refresh(keep_selection=True)
            return False

        def fetch() -> bool:
            self.suggest_source = None
            enabled = self.env.settings.web_suggestions
            threading.Thread(
                target=lambda: GLib.idle_add(arrived, sources_web.suggestions(query, enabled=enabled)), daemon=True
            ).start()
            return False

        self.suggest_source = GLib.timeout_add(SUGGEST_DELAY_MS, fetch)

    def select(self, index: int) -> None:
        """Select row ``index`` (clamped)."""
        if not self.rows:
            return
        if self.selected is not None:
            self.rows[self.selected][0].remove_css_class("selected")
        self.selected = max(0, min(len(self.rows) - 1, index))
        self.rows[self.selected][0].add_css_class("selected")

    def activate(self, *, reveal: bool) -> None:
        """Open (or reveal) the selected row."""
        if self.selected is not None:
            self._finish(self.rows[self.selected][1], reveal=reveal)

    def _finish(self, result: ranking.Result, *, reveal: bool) -> None:
        self.surface.close()
        self.opener(result, reveal)

    def _open_result(self, result: ranking.Result, reveal: bool) -> None:  # noqa: FBT001 - opener signature
        match result.kind:
            case "calc":
                launching.copy_text(result.target)
                return
            case "site" | "url" | "search" if reveal:
                launching.copy_text(result.target)
                return
            case "dir" | "file" if reveal:
                launching.reveal(result.target)
            case "app":
                launching.launch_app(result.target)
            case _:
                launching.open_target(result.target)
        if result.kind != "search":
            self.usage.record(result.key)

    def _key_pressed(self, _c: Gtk.EventControllerKey, keyval: int, _code: int, state: Gdk.ModifierType) -> bool:
        ctrl = bool(state & Gdk.ModifierType.CONTROL_MASK)
        if keyval == Gdk.KEY_Escape:
            if self.entry.get_text():
                self.entry.set_text("")
            else:
                self.surface.close()
        elif keyval in (Gdk.KEY_Down, Gdk.KEY_Up) and self.selected is not None:
            self.select(self.selected + (1 if keyval == Gdk.KEY_Down else -1))
        elif keyval in (Gdk.KEY_Tab, Gdk.KEY_ISO_Left_Tab) and self.selected is not None:
            back = keyval == Gdk.KEY_ISO_Left_Tab or bool(state & Gdk.ModifierType.SHIFT_MASK)
            self.select((self.selected + (-1 if back else 1)) % len(self.rows))
        elif keyval in (Gdk.KEY_Return, Gdk.KEY_KP_Enter):
            self.activate(reveal=ctrl)
        else:
            return False
        return True

    def _closed(self) -> None:
        self.websites = None  # history is re-read on the next open; nothing of it stays in memory
        self._websites_wanted += 1  # a read still running is for an open that is over
        self.favicons.clear()
        if self.suggest_source is not None:
            GLib.source_remove(self.suggest_source)
            self.suggest_source = None
