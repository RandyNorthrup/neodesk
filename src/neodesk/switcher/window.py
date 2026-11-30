"""The window switcher surface (Mission Control key, F3), recreated from desktop-menus' window_switcher.py.

A full-screen frosted rose gold layer with three views (the toggle in the header, or Ctrl+1/2/3; the last one used
is remembered):

  Grid     every window as a card; the column count is whichever gives the biggest thumbnails that fit, so a few
           windows get large cards and many get a denser grid. Rows and the grid are centred.
  List     one row per window: small thumbnail, app, title, workspace.
  Gallery  a large preview of the selected window over a filmstrip of all of them.

The view appears at once with each app's icon, and thumbnails fill in as they are captured (``grim -T`` per window,
on worker threads: the main loop only turns finished pictures into textures). Arrows or Tab move, typing filters,
Enter or a click switches to the window (in Gallery a filmstrip click selects, a click on the preview switches),
Esc / a click on the background / F3 again closes it. The window you were on before starts selected, so F3 then
Enter switches back.

Differences in how, not in what: it lives in the warm host (opening it starts nothing), the same key closes it
through the host instead of a signal to a process, and the chosen window is focused through the compositor backend.
"""

import functools
import logging
import math
from concurrent.futures import Future, ThreadPoolExecutor
from dataclasses import dataclass
from typing import TYPE_CHECKING, override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango  # noqa: E402 - must follow gi.require_version

from neodesk import desktop_entries  # noqa: E402
from neodesk.bar import theming, thumbnails  # noqa: E402
from neodesk.bar.flyouts import frame  # noqa: E402
from neodesk.compositor.base import Backend, CompositorError, Monitor  # noqa: E402
from neodesk.switcher import model  # noqa: E402
from neodesk.switcher.model import View  # noqa: E402
from neodesk.ui import a11y, layer_shell, overlay  # noqa: E402

if TYPE_CHECKING:
    from collections.abc import Callable
    from pathlib import Path

log = logging.getLogger(__name__)

NAMESPACE = "window-switcher"  # the layer's name, as desktop-menus called it
ACCESSIBLE_NAME = "Window switcher"
TITLE = "Windows"
PLACEHOLDER = "Type to filter windows"
HINT = "←→↑↓ move   ⏎ switch   esc close"
VIEW_HINT = "ctrl + 1 / 2 / 3"
NO_WINDOWS, NO_MATCH, NO_LIST = "No open windows", "No windows match", "Could not list the windows"
SEARCH_WIDTH = 420
CAPTURE_THREADS = 4
PROBE_W, PROBE_H = 400, 250  # the thumbnail inside the cards measured for their chrome
MS_PER_S = 1000
ICON_MIN, ICON_MAX = 16, 96  # the placeholder icon is half the thumbnail's height, within these
SMALL_LABEL_ICON = 20  # labels with an icon up to this size space their parts closer
LABEL_SPACING_SMALL, LABEL_SPACING_LARGE = 8, 12
VIEW_BUTTON_SPACING = 6
HEADER_SPACING = 8
LIST_ROW_SPACING = 16
FALLBACK_ICON = "application-x-executable-symbolic"
VIEW_LABELS = {
    View.GRID: ("view-grid-symbolic", "Grid"),
    View.LIST: ("view-list-symbolic", "List"),
    View.GALLERY: ("view-paged-symbolic", "Gallery"),
}
VIEW_KEYS = {
    Gdk.KEY_1: View.GRID,
    Gdk.KEY_2: View.LIST,
    Gdk.KEY_3: View.GALLERY,
    Gdk.KEY_KP_1: View.GRID,
    Gdk.KEY_KP_2: View.LIST,
    Gdk.KEY_KP_3: View.GALLERY,
}
ARROWS = {Gdk.KEY_Left: (-1, 0), Gdk.KEY_Right: (1, 0), Gdk.KEY_Up: (0, -1), Gdk.KEY_Down: (0, 1)}
CLOSE_KEYS = (Gdk.KEY_Escape, Gdk.KEY_LaunchA)
SCOPE = "window.switcher"
# The original ran with GTK's light style, whose window text colour (#2e3436) is what its symbolic app icons (and the
# fallback icon) were drawn in; the warm host asks GTK for its dark style, so that colour is set here.
CSS = f"""
{SCOPE} {{ background: rgba(13, 8, 9, 0.55); backdrop-filter: blur(24px); color: #2e3436; }}
{SCOPE} .switcher-title {{ font-weight: bold; font-size: 14pt; color: #f0d4cf; }}
{SCOPE} .switcher-hint {{ font-size: 9pt; color: rgba(224, 191, 184, 0.55); }}

{SCOPE} .views button.pill {{ min-width: 34px; padding: 0 12px; }}
{SCOPE} .views button.pill:not(:first-child) {{ border-top-left-radius: 0; border-bottom-left-radius: 0;
                                               border-left: none; }}
{SCOPE} .views button.pill:not(:last-child) {{ border-top-right-radius: 0; border-bottom-right-radius: 0; }}
{SCOPE} .views button.pill:checked image, {SCOPE} .views button.pill:checked label {{ color: #1a0f12; }}
{SCOPE} .card {{ padding: 10px; border-radius: 18px;
        background: linear-gradient(170deg, rgba(74, 44, 51, 0.55) 0%, rgba(20, 12, 14, 0.55) 60%);
        border: 1px solid rgba(224, 191, 184, 0.18); }}
{SCOPE} .card:hover {{ border-color: rgba(224, 191, 184, 0.40); }}
{SCOPE} .card.selected {{ background: linear-gradient(170deg, rgba(183, 110, 121, 0.45) 0%,
                                                     rgba(43, 26, 30, 0.65) 70%);
                 border-color: #e0bfb8;
                 box-shadow: 0 0 0 2px rgba(183, 110, 121, 0.55), 0 0 22px rgba(183, 110, 121, 0.45); }}
{SCOPE} .list-panel {{ padding: 10px; border-radius: 20px; border: 1px solid rgba(224, 191, 184, 0.25);
              background: linear-gradient(170deg, rgba(74, 44, 51, 0.50) 0%, rgba(13, 8, 9, 0.62) 100%); }}
{SCOPE} .list-row {{ padding: 8px 12px; border-radius: 12px; border: 1px solid transparent; }}
{SCOPE} .list-row:hover {{ background: rgba(224, 191, 184, 0.08); }}
{SCOPE} .list-row.selected {{ background: rgba(183, 110, 121, 0.30); border-color: rgba(224, 191, 184, 0.35); }}
{SCOPE} .strip-item {{ padding: 6px; border-radius: 12px; border: 1px solid rgba(224, 191, 184, 0.15);
              background: rgba(20, 12, 14, 0.55); }}
{SCOPE} .strip-item:hover {{ border-color: rgba(224, 191, 184, 0.40); }}
{SCOPE} .strip-item.selected {{ border-color: #e0bfb8; background: rgba(183, 110, 121, 0.40);
                       box-shadow: 0 0 0 2px rgba(183, 110, 121, 0.55), 0 0 16px rgba(183, 110, 121, 0.45); }}
{SCOPE} .gallery-preview {{ padding: 12px; border-radius: 22px; border: 1px solid #e0bfb8;
                   background: linear-gradient(170deg, rgba(183, 110, 121, 0.35) 0%, rgba(43, 26, 30, 0.65) 70%);
                   box-shadow: 0 0 0 2px rgba(183, 110, 121, 0.45), 0 0 30px rgba(183, 110, 121, 0.40); }}
{SCOPE} .thumb {{ background: rgba(0, 0, 0, 0.45); border-radius: 10px; }}
{SCOPE} .thumb-placeholder {{ color: rgba(224, 191, 184, 0.35); }}
{SCOPE} .app-name {{ font-weight: bold; color: #f0d4cf; }}
{SCOPE} .win-title {{ color: rgba(224, 191, 184, 0.65); }}
{SCOPE} .selected .win-title {{ color: rgba(255, 255, 255, 0.8); }}
{SCOPE} .gallery-label .app-name {{ font-size: 13pt; }}
{SCOPE} .badge {{ font-size: 8.5pt; font-weight: bold; color: #1a0f12; background: #b76e79; border-radius: 8px;
         padding: 1px 7px; }}
{SCOPE} .badge.special {{ background: #e0bfb8; }}
{SCOPE} .empty {{ color: rgba(224, 191, 184, 0.6); font-size: 12pt; }}
{SCOPE} scrollbar {{ background: transparent; }}
{SCOPE} scrollbar slider {{ background: rgba(224, 191, 184, 0.35); border-radius: 4px; min-width: 6px;
                           min-height: 6px; }}
"""

type Capture = Callable[[str], bytes | None]
type Apps = Callable[[], dict[str, desktop_entries.WindowApp]]


@dataclass(frozen=True)
class LabelStyle:
    """How a view labels a window: the icon's size, the space above, and an extra style class."""

    icon_size: int = SMALL_LABEL_ICON
    margin_top: int = 8
    css_class: str | None = None


CARD_LABEL = LabelStyle()
LIST_LABEL = LabelStyle(icon_size=28, margin_top=0)
PREVIEW_LABEL = LabelStyle(icon_size=32, margin_top=12, css_class="gallery-label")


class ThumbPicture(Gtk.Picture):
    """A picture that asks for exactly the size it is given.

    A plain Picture asks for its image's own size, so a full-resolution capture made its thumbnail (and the list) grow.
    """

    __gtype_name__ = "NeodeskSwitcherThumb"

    def __init__(self, width: int, height: int) -> None:
        """A picture of ``width`` by ``height`` logical pixels."""
        super().__init__(content_fit=Gtk.ContentFit.CONTAIN, can_shrink=True)
        self.size = (width, height)

    @override
    def do_measure(self, orientation: Gtk.Orientation | str, _for_size: int) -> tuple[int, int, int, int]:
        value = self.size[0] if orientation == Gtk.Orientation.HORIZONTAL else self.size[1]
        return value, value, -1, -1


def scaled(pixbuf: GdkPixbuf.Pixbuf, width_px: int) -> GdkPixbuf.Pixbuf:
    """``pixbuf`` no wider than ``width_px`` (scaled here, off the main loop, so the GPU upload stays small)."""
    if pixbuf.get_width() <= width_px:
        return pixbuf
    height = max(1, round(pixbuf.get_height() * width_px / pixbuf.get_width()))
    return pixbuf.scale_simple(width_px, height, GdkPixbuf.InterpType.BILINEAR) or pixbuf


@dataclass
class Geometry:
    """The open switcher's screen, the area its views get and what their boxes add around a thumbnail."""

    screen_w: float
    screen_h: float
    scale: float
    area: model.Area
    card: model.Chrome
    preview: model.Chrome
    strip: model.Chrome
    row: model.Chrome
    panel: model.Chrome


class Switcher:
    """Owns the switcher overlay; ``toggle`` opens it (in a view, or as a timed preview) or closes it."""

    def __init__(
        self,
        compositor: Backend,
        state_dir: Path,
        apps: Apps = desktop_entries.by_window_class,
        capture: Capture = thumbnails.capture_window,
    ) -> None:
        """Build the surface (hidden); windows come from ``compositor`` and are captured with ``capture``."""
        self.compositor, self.state_dir, self.apps, self.capture = compositor, state_dir, apps, capture
        display = Gdk.Display.get_default()
        if display is not None:  # the prototype's rose gold, in the desktop's theme
            theming.install(
                display, "switcher", frame.css_scoped(SCOPE) + CSS, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1
            )
        self.surface = overlay.Overlay(NAMESPACE, ACCESSIBLE_NAME, scrim=False, on_closed=self._closed)
        self.surface.outside = self._on_background  # a click on no window, the search or the toggle closes it
        self.surface.close_on_focus_loss = False  # as the original: only Esc, a click, the key or a choice close it
        self.surface.fill()
        self.window = self.surface.window
        self.window.add_css_class("switcher")
        self.entries: list[model.Entry] = []
        self.shown: list[model.Entry] = []
        self.selected: model.Entry | None = None
        self.view = View.GRID
        self.preview_seconds: float | None = None
        self.problem: str | None = None
        self.chosen: model.Entry | None = None
        self.columns = 1
        self.geometry: Geometry | None = None
        self.textures: dict[str, Gdk.Texture] = {}
        self.pictures: dict[str, list[tuple[Gtk.Stack, ThumbPicture]]] = {}
        self.items: dict[str, Gtk.Widget] = {}
        self.scrollers: list[Gtk.ScrolledWindow] = []
        self.preview_box: Gtk.Box | None = None
        self.preview_size = (0, 0)
        self.generation = 0  # captures for an earlier opening are dropped when they arrive
        self.futures: list[Future[None]] = []
        self.pool = ThreadPoolExecutor(CAPTURE_THREADS, "switcher-capture")
        self._preview_timer = 0
        self.view_buttons: dict[View, Gtk.ToggleButton] = {}
        self.header = self._header()
        self.content = Gtk.Box(vexpand=True, halign=Gtk.Align.FILL, valign=Gtk.Align.FILL)
        body = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=model.HEADER_GAP,
            hexpand=True,
            margin_top=model.TOP_MARGIN,
            margin_bottom=model.SIDE_MARGIN,
            margin_start=model.SIDE_MARGIN,
            margin_end=model.SIDE_MARGIN,
        )
        body.append(self.header)
        body.append(self.content)
        self.surface.set_child(body)
        keys = Gtk.EventControllerKey(propagation_phase=Gtk.PropagationPhase.CAPTURE)
        keys.connect("key-pressed", self._key_pressed)
        self.window.add_controller(keys)

    # Opening and closing -------------------------------------------------------------------------------------

    @property
    def is_open(self) -> bool:
        """Whether the switcher is showing."""
        return self.surface.is_open

    def toggle(self, view: View | None = None, preview_seconds: float | None = None) -> bool:
        """Open (in ``view``, or the one used last) or close; returns whether it is now open.

        A preview (``preview_seconds``) shows without taking the keyboard and closes itself; it always opens, in place
        of one that is showing.
        """
        if self.is_open:
            self.surface.close()
            if preview_seconds is None:
                return False
        self.open(view, preview_seconds)
        return True

    def open(self, view: View | None = None, preview_seconds: float | None = None) -> None:
        """List the windows, show them at once (with their icons) and start capturing them."""
        self.generation += 1
        self.preview_seconds = preview_seconds
        self.problem = None
        try:
            windows = self.compositor.windows()
        except CompositorError as err:
            log.exception("could not list the windows")
            self.problem, windows = f"{NO_LIST}: {err}", []
        apps = self.apps()
        self.entries = [model.entry_of(w, apps) for w in model.shown(windows)]
        self.shown = list(self.entries)
        self.selected = model.initial_selection(self.entries)
        self.view = view or self._saved_view()
        self.view_buttons[self.view].set_active(True)  # the group lets go of the others
        self.search.set_text("")
        self.geometry = self._measure(self._monitor())
        self.rebuild()
        self._capture_all()
        self.surface.set_keyboard(layer_shell.Keyboard.NONE if preview_seconds else layer_shell.Keyboard.EXCLUSIVE)
        self.surface.open()
        self.search.grab_focus()
        if preview_seconds:
            self._preview_timer = GLib.timeout_add(int(preview_seconds * MS_PER_S), self._preview_over)

    def close(self, chosen: model.Entry | None = None) -> None:
        """Close; focus ``chosen`` once the switcher is gone."""
        if not self.is_open:
            return  # a click that lands after it closed chooses nothing
        self.chosen = chosen
        self.surface.close()

    def _preview_over(self) -> bool:
        self._preview_timer = 0
        self.surface.close()
        return False

    def _closed(self) -> None:
        self.generation += 1
        for future in self.futures:
            future.cancel()
        self.futures.clear()
        if self._preview_timer:
            GLib.source_remove(self._preview_timer)
            self._preview_timer = 0
        self._clear_content()
        self.textures.clear()
        chosen, self.chosen = self.chosen, None
        if chosen is not None:
            try:
                self.compositor.focus_window(chosen.window)
            except CompositorError:
                log.exception("could not switch to the window %s", chosen.address)

    def _saved_view(self) -> View:
        try:
            return model.saved_view(self.state_dir)
        except OSError:
            log.exception("could not read the switcher's last view")
            return View.GRID

    def _monitor(self) -> Monitor | None:
        try:
            return self.compositor.focused_monitor()
        except CompositorError:
            log.exception("could not read the screen's size; the switcher assumes %s", model.FALLBACK_SCREEN)
            return None

    # Header --------------------------------------------------------------------------------------------------

    def _header(self) -> Gtk.CenterBox:
        title = Gtk.Label(label=TITLE)
        title.add_css_class("switcher-title")
        self.search = Gtk.SearchEntry(placeholder_text=PLACEHOLDER, width_request=SEARCH_WIDTH)
        self.search.add_css_class("hit")
        a11y.name(self.search, PLACEHOLDER)
        self.search.connect("search-changed", lambda *_: self.filter_changed())
        self.search.connect("activate", lambda *_: self.activate())
        self.search.set_key_capture_widget(self.window)
        toggle = Gtk.Box()
        toggle.add_css_class("views")
        group: Gtk.ToggleButton | None = None
        for index, view in enumerate(model.VIEWS):
            icon, label = VIEW_LABELS[view]
            content = Gtk.Box(spacing=VIEW_BUTTON_SPACING)
            content.append(Gtk.Image(icon_name=icon))
            content.append(Gtk.Label(label=label))
            button = Gtk.ToggleButton(child=content, tooltip_text=f"{label} view (Ctrl+{index + 1})", focusable=False)
            button.add_css_class("pill")
            button.add_css_class("hit")
            if group is not None:
                button.set_group(group)
            group = group or button
            button.connect("toggled", self._view_toggled, view)
            toggle.append(button)
            self.view_buttons[view] = button
        hint = Gtk.Label(label=HINT)
        hint.add_css_class("switcher-hint")
        middle = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=HEADER_SPACING, halign=Gtk.Align.CENTER)
        for widget in (title, self.search, hint):
            middle.append(widget)
        # A CenterBox keeps the title and search box centred on the screen whatever sits beside them; the view
        # toggle goes at the top right, level with the title and in line with the view's right edge.
        view_hint = Gtk.Label(label=VIEW_HINT, halign=Gtk.Align.CENTER)
        view_hint.add_css_class("switcher-hint")
        views = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=HEADER_SPACING, valign=Gtk.Align.START)
        views.append(toggle)
        views.append(view_hint)
        return Gtk.CenterBox(hexpand=True, center_widget=middle, end_widget=views)

    def _view_toggled(self, button: Gtk.ToggleButton, view: View) -> None:
        if button.get_active():
            self.set_view(view)

    # Measuring -----------------------------------------------------------------------------------------------

    def _natural(self, widget: Gtk.Widget, orientation: Gtk.Orientation) -> int:
        """``widget``'s natural size, measured inside the switcher's window (its style rules are scoped to it)."""
        self.content.append(widget)
        try:
            return widget.measure(orientation, -1)[1]
        finally:
            self.content.remove(widget)

    def _measure(self, monitor: Monitor | None) -> Geometry:
        screen_w, screen_h, scale = model.screen_of(monitor)
        header_h = self.header.measure(Gtk.Orientation.VERTICAL, -1)[1]
        area = model.Area(
            screen_w - 2 * model.SIDE_MARGIN,
            screen_h - model.TOP_MARGIN - header_h - model.HEADER_GAP - model.SIDE_MARGIN,
            model.aspect_of(screen_w, screen_h),
        )
        horizontal = Gtk.Orientation.HORIZONTAL
        return Geometry(
            screen_w,
            screen_h,
            scale,
            area,
            card=self._chrome("card", CARD_LABEL),
            preview=self._chrome("gallery-preview", PREVIEW_LABEL),
            strip=self._chrome("strip-item", None, horizontal),
            row=self._chrome("list-row", None, horizontal),
            panel=self._chrome("list-panel", None),
        )

    def _chrome(
        self, css_class: str, label: LabelStyle | None, orientation: Gtk.Orientation = Gtk.Orientation.VERTICAL
    ) -> model.Chrome:
        """(width, height) a ``css_class`` box adds around a thumbnail.

        That is its padding and border, plus the label line under it when ``label`` is given. The label height is the
        tallest among the open windows: titles differ (a symbol from a fallback font is taller).
        """
        box = Gtk.Box(orientation=orientation)
        box.add_css_class(css_class)
        thumb = Gtk.Box()
        thumb.add_css_class("thumb")
        thumb.append(ThumbPicture(PROBE_W, PROBE_H))
        box.append(thumb)
        extra_w = self._natural(box, Gtk.Orientation.HORIZONTAL) - PROBE_W
        extra_h = self._natural(box, Gtk.Orientation.VERTICAL) - PROBE_H
        if label is not None:
            heights = [self._natural(self._label(e, label), Gtk.Orientation.VERTICAL) for e in self.entries]
            extra_h += max(heights or [0])
        return extra_w, extra_h

    # Pieces shared by the views ------------------------------------------------------------------------------

    @staticmethod
    def _icon(entry: model.Entry, size: int) -> Gtk.Image:
        image = Gtk.Image(pixel_size=size)
        if entry.icon is not None:
            image.set_from_gicon(entry.icon)
        else:
            image.set_from_icon_name(FALLBACK_ICON)
        return image

    def _thumb(self, entry: model.Entry, width: int, height: int) -> Gtk.Stack:
        """A thumbnail area: the app icon until the capture arrives, then the window."""
        stack = Gtk.Stack(width_request=width, height_request=height, overflow=Gtk.Overflow.HIDDEN)
        stack.add_css_class("thumb")
        placeholder = self._icon(entry, max(ICON_MIN, min(ICON_MAX, height // 2)))
        placeholder.add_css_class("thumb-placeholder")
        stack.add_named(placeholder, "icon")
        picture = ThumbPicture(width, height)
        stack.add_named(picture, "shot")
        texture = self.textures.get(entry.address)
        if texture is not None:
            picture.set_paintable(texture)
            stack.set_visible_child_name("shot")
        self.pictures.setdefault(entry.address, []).append((stack, picture))
        return stack

    def _label(self, entry: model.Entry, style: LabelStyle) -> Gtk.Box:
        name = Gtk.Label(label=entry.app_name, xalign=0, ellipsize=Pango.EllipsizeMode.END, max_width_chars=1)
        name.add_css_class("app-name")
        title = Gtk.Label(label=entry.title, xalign=0, ellipsize=Pango.EllipsizeMode.END, max_width_chars=1)
        title.add_css_class("win-title")
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True, valign=Gtk.Align.CENTER)
        text.append(name)
        text.append(title)
        badge = Gtk.Label(label=entry.workspace, valign=Gtk.Align.CENTER, tooltip_text=f"Workspace {entry.workspace}")
        badge.add_css_class("badge")
        if entry.special:
            badge.add_css_class("special")
        spacing = LABEL_SPACING_SMALL if style.icon_size <= SMALL_LABEL_ICON else LABEL_SPACING_LARGE
        row = Gtk.Box(spacing=spacing, margin_top=style.margin_top)
        if style.css_class:
            row.add_css_class(style.css_class)
        for widget in (self._icon(entry, style.icon_size), text, badge):
            row.append(widget)
        return row

    @staticmethod
    def _clickable(widget: Gtk.Widget, on_click: Callable[[], object]) -> None:
        click = Gtk.GestureClick()
        click.connect("released", lambda *_: on_click())
        widget.add_controller(click)
        widget.add_css_class("hit")

    @staticmethod
    def _scroller(child: Gtk.Widget) -> Gtk.ScrolledWindow:
        """A scrolled window that does not scroll.

        _allow_scrolling turns scrolling on only when the view really is bigger than the screen.
        """
        return Gtk.ScrolledWindow(
            child=child,
            hscrollbar_policy=Gtk.PolicyType.NEVER,
            vscrollbar_policy=Gtk.PolicyType.NEVER,
            propagate_natural_height=True,
            propagate_natural_width=True,
            halign=Gtk.Align.CENTER,
            valign=Gtk.Align.CENTER,
        )

    def _allow_scrolling(self, scroller: Gtk.ScrolledWindow, outer: Gtk.Widget, *, horizontal: bool = False) -> None:
        """Scroll ``scroller`` only if ``outer`` (the view as laid out, with nothing scrolled) does not fit."""
        area = self._area()
        if horizontal:
            if outer.measure(Gtk.Orientation.HORIZONTAL, -1)[1] > area.width:
                scroller.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
                scroller.set_max_content_width(int(area.width))
        elif outer.measure(Gtk.Orientation.VERTICAL, -1)[1] > area.height:
            scroller.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)

    def _geometry(self) -> Geometry:
        if self.geometry is None:
            msg = "the switcher is not open"
            raise RuntimeError(msg)
        return self.geometry

    def _area(self) -> model.Area:
        return self._geometry().area

    # Views ---------------------------------------------------------------------------------------------------

    def _clear_content(self) -> None:
        while (child := self.content.get_first_child()) is not None:
            self.content.remove(child)
        self.pictures, self.items, self.scrollers, self.preview_box = {}, {}, [], None

    def rebuild(self) -> None:
        """Build the current view for the windows that match the filter."""
        self._clear_content()
        if not self.shown:
            text = self.problem or (NO_WINDOWS if not self.entries else NO_MATCH)
            empty = Gtk.Label(label=text, hexpand=True, vexpand=True)
            empty.add_css_class("empty")
            self.content.append(empty)
            return
        match self.view:
            case View.GRID:
                self._build_grid()
            case View.LIST:
                self._build_list()
            case View.GALLERY:
                self._build_gallery()
        self.show_selection()

    def _build_grid(self) -> None:
        geometry = self._geometry()
        # Sized for all windows, not just the matching ones, so cards keep their size while you type.
        self.columns, thumb_w, thumb_h = model.grid(
            len(self.entries), geometry.area, geometry.card, geometry.screen_w * model.MAX_SCREEN_FRACTION
        )
        rows = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=model.GAP, halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER
        )
        for start in range(0, len(self.shown), self.columns):
            line = Gtk.Box(spacing=model.GAP, halign=Gtk.Align.CENTER)  # every row centred, a short last row too
            for entry in self.shown[start : start + self.columns]:
                card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
                card.add_css_class("card")
                card.append(self._thumb(entry, thumb_w, thumb_h))
                card.append(self._label(entry, CARD_LABEL))
                self._clickable(card, functools.partial(self.close, entry))
                a11y.name(card, f"{entry.app_name}, {entry.title}")
                self.items[entry.address] = card
                line.append(card)
            rows.append(line)
        scroller = self._scroller(rows)
        scroller.set_hexpand(True)
        self._allow_scrolling(scroller, scroller)
        self.scrollers = [scroller]
        self.content.append(scroller)

    def _build_list(self) -> None:
        geometry = self._geometry()
        aspect = geometry.area.aspect
        width = min(model.LIST_WIDTH, geometry.area.width)
        # Sized for all windows, not just the matching ones, so rows keep their size while you type.
        thumb_w = model.list_thumb(len(self.entries), geometry.area, geometry.row, geometry.panel)
        rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=model.LIST_SPACING, width_request=int(width))
        for entry in self.shown:
            row = Gtk.Box(spacing=LIST_ROW_SPACING)
            row.add_css_class("list-row")
            row.append(self._thumb(entry, thumb_w, math.floor(thumb_w * aspect)))
            label = self._label(entry, LIST_LABEL)
            label.set_hexpand(True)
            row.append(label)
            self._clickable(row, functools.partial(self.close, entry))
            a11y.name(row, f"{entry.app_name}, {entry.title}")
            self.items[entry.address] = row
            rows.append(row)
        scroller = self._scroller(rows)
        panel = Gtk.Box(halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER, hexpand=True)
        panel.add_css_class("list-panel")
        panel.append(scroller)
        self._allow_scrolling(scroller, panel)
        self.scrollers = [scroller]
        self.content.append(panel)

    def _gallery_size(self) -> tuple[int, int, int, int]:
        geometry = self._geometry()
        # Sized for all windows, not just the matching ones, so the view keeps its size while you type.
        return model.gallery(
            len(self.entries),
            geometry.area,
            geometry.preview,
            geometry.strip,
            geometry.screen_w * model.GALLERY_MAX_FRACTION,
        )

    def _build_gallery(self) -> None:
        preview_w, preview_h, strip_w, strip_h = self._gallery_size()
        preview = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, width_request=preview_w, halign=Gtk.Align.CENTER)
        preview.add_css_class("gallery-preview")
        self.preview_box, self.preview_size = preview, (preview_w, preview_h)
        self._clickable(preview, self.activate)
        strip = Gtk.Box(spacing=model.STRIP_SPACING, halign=Gtk.Align.CENTER)
        for entry in self.shown:
            item = Gtk.Box(tooltip_text=f"{entry.app_name} · {entry.title}")
            item.add_css_class("strip-item")
            item.append(self._thumb(entry, strip_w, strip_h))
            self._clickable(item, functools.partial(self.select, entry))
            a11y.name(item, f"{entry.app_name}, {entry.title}")
            self.items[entry.address] = item
            strip.append(item)
        strip_scroller = self._scroller(strip)
        self._allow_scrolling(strip_scroller, strip_scroller, horizontal=True)
        column = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=model.GAP, hexpand=True, valign=Gtk.Align.CENTER)
        column.append(preview)
        column.append(strip_scroller)
        self.scrollers = [strip_scroller]
        self.content.append(column)
        self._fill_preview()

    def _fill_preview(self) -> None:
        """Show the selected window in the gallery's large preview."""
        preview = self.preview_box
        if self.view is not View.GALLERY or self.selected is None or preview is None:
            return
        while (child := preview.get_first_child()) is not None:
            preview.remove(child)
        # The old preview's picture leaves the registry; the strip's stay.
        for address, pictures in self.pictures.items():
            self.pictures[address] = [p for p in pictures if p[0].get_parent() is not None]
        preview.append(self._thumb(self.selected, *self.preview_size))
        preview.append(self._label(self.selected, PREVIEW_LABEL))

    # Selection -----------------------------------------------------------------------------------------------

    def show_selection(self) -> None:
        """Mark the selected window in the view (and show it in the gallery's preview)."""
        for address, item in self.items.items():
            if self.selected is not None and address == self.selected.address:
                item.add_css_class("selected")
            else:
                item.remove_css_class("selected")
        self._fill_preview()
        shown_item = self.items.get(self.selected.address) if self.selected is not None else None
        if shown_item is not None:
            GLib.idle_add(self._scroll_to, shown_item)

    def _scroll_to(self, item: Gtk.Widget) -> bool:
        """Scroll the view so the selected item is in sight."""
        for scroller in self.scrollers:
            child = scroller.get_child()
            if child is None:
                continue
            ok, bounds = item.compute_bounds(child)
            if not ok:
                continue
            for adjustment, start, size in (
                (scroller.get_vadjustment(), bounds.get_y(), bounds.get_height()),
                (scroller.get_hadjustment(), bounds.get_x(), bounds.get_width()),
            ):
                if start < adjustment.get_value():
                    adjustment.set_value(start - model.GAP)
                elif start + size > adjustment.get_value() + adjustment.get_page_size():
                    adjustment.set_value(start + size - adjustment.get_page_size() + model.GAP)
        return False

    def select(self, entry: model.Entry) -> None:
        """Select ``entry``."""
        self.selected = entry
        self.show_selection()

    def move(self, dx: int, dy: int) -> None:
        """Move the selection by an arrow key's step."""
        if not self.shown:
            return
        index = self.shown.index(self.selected) if self.selected in self.shown else None
        columns = self.columns if self.view is View.GRID else None
        self.select(self.shown[model.move(index, len(self.shown), (dx, dy), columns)])

    def filter_changed(self) -> None:
        """Show only the windows matching the typed words."""
        if not self.is_open:
            return  # the text was cleared for the next opening, which builds its own view
        self.shown = model.matching(self.entries, self.search.get_text())
        if self.selected not in self.shown:
            self.selected = self.shown[0] if self.shown else None
        self.rebuild()

    def set_view(self, view: View) -> None:
        """Switch to ``view`` (remembered for next time, except in a preview)."""
        if view is self.view:
            return
        self.view = view
        self.view_buttons[view].set_active(True)
        if not self.preview_seconds:
            try:
                model.save_view(self.state_dir, view)
            except OSError:
                log.exception("could not remember the switcher's view")
        self.rebuild()

    def activate(self) -> None:
        """Switch to the selected window."""
        if self.selected is not None:
            self.close(self.selected)

    # Input ---------------------------------------------------------------------------------------------------

    def _key_pressed(self, _c: Gtk.EventControllerKey, keyval: int, _code: int, state: Gdk.ModifierType) -> bool:
        if keyval in CLOSE_KEYS:
            self.close()
        elif state & Gdk.ModifierType.CONTROL_MASK and keyval in VIEW_KEYS:
            self.set_view(VIEW_KEYS[keyval])
        elif keyval in ARROWS:
            self.move(*ARROWS[keyval])
        elif keyval in (Gdk.KEY_Tab, Gdk.KEY_ISO_Left_Tab):
            back = state & Gdk.ModifierType.SHIFT_MASK or keyval == Gdk.KEY_ISO_Left_Tab
            self.move(-1 if back else 1, 0)
        elif keyval in (Gdk.KEY_Return, Gdk.KEY_KP_Enter):
            self.activate()
        else:
            return False
        return True

    def _on_background(self, x: float, y: float) -> bool:
        """Whether a click at (x, y) is on the background (not on a window, the search box or the view toggle)."""
        picked = self.window.pick(x, y, Gtk.PickFlags.DEFAULT)
        while picked is not None and picked is not self.window:
            if picked.has_css_class("hit") or isinstance(picked, Gtk.Scrollbar):
                return False
            picked = picked.get_parent()
        return True

    # Thumbnails ----------------------------------------------------------------------------------------------

    def _capture_all(self) -> None:
        # One capture per window, at the largest size any view shows it (the gallery preview); the smaller views
        # scale the same texture down on the GPU.
        geometry = self._geometry()
        width_px = model.capture_width(self._gallery_size()[0], geometry.screen_w, geometry.scale)
        generation = self.generation
        self.futures = [
            self.pool.submit(self._capture_one, generation, entry.address, entry.window.stable_id, width_px)
            for entry in self.entries
            if entry.window.stable_id
        ]

    def _capture_one(self, generation: int, address: str, stable_id: str, width_px: int) -> None:
        """On a worker thread: capture, decode and scale one window, then hand it to the main loop."""
        if generation != self.generation:
            return
        data = self.capture(stable_id)
        pixbuf = thumbnails.decode_ppm(data) if data is not None else None
        if pixbuf is not None:
            pixbuf = scaled(pixbuf, width_px)
        GLib.idle_add(self._deliver, generation, address, pixbuf)

    def _deliver(self, generation: int, address: str, pixbuf: GdkPixbuf.Pixbuf | None) -> bool:
        if generation != self.generation or pixbuf is None:
            return False  # closed (or opened again) since, or grim could not capture it: the icon stays
        texture = self.textures[address] = thumbnails.texture_of(pixbuf)
        for stack, picture in self.pictures.get(address, []):
            picture.set_paintable(texture)
            stack.set_visible_child_name("shot")
        return False
