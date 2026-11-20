"""Workspace hover thumbnails, ported from the owner's waybar-workspace-preview plugin (C) with the same behaviour.

Every window on a workspace is captured (``grim -T <stableId>``, which also works on hidden workspaces) and
drawn, bottom to top, where it sits on the monitor, over the wallpaper. Every workspace is captured once at the
start so the first hover already has a picture; a workspace is captured again 250 ms after it is left, and on
hover when its picture is older than 1.5 s (the last picture shows at once; the fresh one replaces it).

The owner's settings were: 320 px wide, their wallpaper with ``fit``, a black background, and no window list.
The preview hangs under the hovered button in the same frosted glass as the Waybar tooltip it replaces.
"""

import json
import logging
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Any, override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("Graphene", "1.0")
gi.require_version("Gsk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Graphene, Gsk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config  # noqa: E402
from neodesk.bar import sources  # noqa: E402
from neodesk.ui import layer_shell  # noqa: E402

log = logging.getLogger(__name__)

WIDTH_PX = 320  # the plugin's default width (logical pixels)
LEAVE_DELAY_MS = 250  # after switching away from a workspace, before capturing it
REFRESH_AGE_S = 1.5  # on hover, re-capture a picture older than this
GRIM_TIMEOUT_MS = 3000  # a capture that never comes back must not block the rest
# GTK 3's tooltip timing (gtktooltip.c), which Waybar's previews had: the preview shows once the pointer has rested
# on a button this long (any motion restarts the wait); while browsing (a preview is up, or one hid less than
# BROWSE_DISABLE_MS ago) the wait is BROWSE_MS.
HOVER_MS = 500
BROWSE_MS = 60
BROWSE_DISABLE_MS = 500
GAP_PX = 4  # GTK 3 anchors a tooltip to its widget grown by 4 px: it hangs 4 px below the bar
NAMESPACE = "neodesk-bar-preview"
DEFAULT_ASPECT = 10 / 16
BITS_PER_SAMPLE = 8
NO_FOCUS_HISTORY = 1000  # Hyprland's focusHistoryID is -1 or small; unknown windows go to the bottom
FULLSCREEN, FLOATING, TILED = 2, 1, 0
TRANSFORMS_ROTATED = {1, 3, 5, 7}  # Hyprland monitor transforms that turn the output sideways
CSS = """
window.neodesk-bar-preview { background: transparent; }
.workspace-preview {  /* Waybar's tooltip: 1 px border, 4 px padding, and GTK 3's own 6 px margin inside it */
  background: linear-gradient(170deg, rgba(74, 44, 51, 0.70) 0%, rgba(20, 12, 14, 0.66) 45%,
                                      rgba(13, 8, 9, 0.74) 100%);
  border: 1px solid rgba(224, 191, 184, 0.32); border-radius: 14px; padding: 10px;
  box-shadow: inset 0 1px rgba(255, 255, 255, 0.10), inset 0 -1px rgba(183, 110, 121, 0.35);
  backdrop-filter: blur(18px);
}
.workspace-preview-image { border: 1px solid rgba(224, 191, 184, 0.22); border-radius: 8px; }
"""


class Fit(StrEnum):
    """How the wallpaper fills the thumbnail (the plugin's ``wallpaper-fit``)."""

    FILL = "fill"
    FIT = "fit"
    CENTER = "center"
    STRETCH = "stretch"


@dataclass(frozen=True)
class Options:
    """What the thumbnails look like."""

    width: int = WIDTH_PX
    background: tuple[int, int, int, int] = (0, 0, 0, 255)  # RGBA
    wallpaper: Path | None = None
    fit: Fit = Fit.FILL


def options_of(settings: config.BarConfig, home: Path) -> Options:
    """The thumbnail options set in ``[bar]`` (the plugin's ``width``, ``background``, ``wallpaper``...)."""
    rgba = Gdk.RGBA()
    if not rgba.parse(settings.preview_background):
        rgba = Gdk.RGBA(red=0, green=0, blue=0, alpha=0)  # the plugin's default, transparent
    r, g, b, a = (round(max(0.0, min(1.0, c)) * 255) for c in (rgba.red, rgba.green, rgba.blue, rgba.alpha))
    wallpaper = None
    if settings.preview_wallpaper:
        try:
            wallpaper = config.expand_home(settings.preview_wallpaper, home)
        except config.ConfigError:
            log.warning("the thumbnails' wallpaper must be an absolute path or start with ~/")
    return Options(settings.preview_width, (r, g, b, a), wallpaper, Fit(settings.preview_wallpaper_fit))


@dataclass(frozen=True)
class Window:
    """A window to draw: where it is on its monitor (logical pixels) and how to capture it."""

    stable_id: str
    x: float
    y: float
    width: float
    height: float
    layer: int  # tiled, floating, fullscreen: drawn in that order
    focus_history: int  # 0 is the most recently focused


@dataclass(frozen=True)
class Monitor:
    """The monitor a workspace is on, in logical pixels."""

    width: float
    height: float
    scale: float


@dataclass
class Picture:
    """A workspace's last thumbnail."""

    texture: Gdk.Texture
    captured_at: float
    scale: int


def thumbnail_size(monitor: Monitor, width_px: int) -> tuple[int, int]:
    """The thumbnail's size in pixels: ``width_px`` wide, the monitor's proportions."""
    aspect = monitor.height / monitor.width if monitor.width > 0 else DEFAULT_ASPECT
    return max(1, width_px), max(1, round(width_px * aspect))


def drawing_order(windows: list[Window]) -> list[Window]:
    """Bottom to top: tiled, then floating, then fullscreen; within a layer, least recently focused first."""
    return sorted(windows, key=lambda w: (w.layer, -w.focus_history))


type Json = dict[str, Any]


@dataclass(frozen=True)
class Layout:
    """A workspace to draw: its monitor and its windows, bottom to top."""

    monitor: Monitor
    windows: list[Window]


def workspace_layout(name: str, listed: list[Json], monitors: list[Json], clients: list[Json]) -> Layout | None:
    """The monitor and windows of workspace ``name`` from Hyprland's JSON, or None when it does not exist."""
    workspace = next((w for w in listed if w.get("name") == name), None)
    if workspace is None:
        return None
    found = next((m for m in monitors if m.get("name") == workspace.get("monitor")), None)
    if found is None:
        return None
    scale = float(found.get("scale") or 1)
    width, height = float(found["width"]) / scale, float(found["height"]) / scale
    if int(found.get("transform") or 0) in TRANSFORMS_ROTATED:
        width, height = height, width
    origin_x, origin_y = float(found.get("x") or 0), float(found.get("y") or 0)
    windows = []
    for client in clients:
        if (client.get("workspace") or {}).get("name") != name or not client.get("mapped", True):
            continue
        (x, y), (w, h) = client.get("at", (0, 0)), client.get("size", (0, 0))
        layer = FULLSCREEN if client.get("fullscreen") else FLOATING if client.get("floating") else TILED
        windows.append(
            Window(
                str(client.get("stableId", "")),
                x - origin_x,
                y - origin_y,
                w,
                h,
                layer,
                int(client.get("focusHistoryID", NO_FOCUS_HISTORY)),
            )
        )
    return Layout(Monitor(width, height, scale), drawing_order(windows))


def _draw_scaled(
    src: GdkPixbuf.Pixbuf, dest: GdkPixbuf.Pixbuf, origin: tuple[float, float], factor: tuple[float, float]
) -> None:
    """``src`` scaled by ``factor`` with its top-left at ``origin``, drawn onto ``dest`` and clipped to it."""
    (ox, oy), (sx, sy) = origin, factor
    dw, dh = dest.get_width(), dest.get_height()
    x0, y0 = max(0, int(ox // 1)), max(0, int(oy // 1))
    x1 = min(dw, -int(-(ox + src.get_width() * sx) // 1))
    y1 = min(dh, -int(-(oy + src.get_height() * sy) // 1))
    if x1 <= x0 or y1 <= y0:
        return
    src.composite(dest, x0, y0, x1 - x0, y1 - y0, ox, oy, sx, sy, GdkPixbuf.InterpType.BILINEAR, 255)


@dataclass(frozen=True)
class Look:
    """What goes under the windows."""

    options: Options
    wallpaper: GdkPixbuf.Pixbuf | None


def compose(layout: Layout, shots: list[GdkPixbuf.Pixbuf | None], width_px: int, look: Look) -> GdkPixbuf.Pixbuf:
    """The thumbnail: the background, the wallpaper, then every captured window where it sits."""
    monitor, options, wallpaper = layout.monitor, look.options, look.wallpaper
    tw, th = thumbnail_size(monitor, width_px)
    canvas = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, True, BITS_PER_SAMPLE, tw, th)  # noqa: FBT003 - alpha
    if canvas is None:
        raise MemoryError(tw * th)
    r, g, b, a = options.background
    canvas.fill((r << 24) | (g << 16) | (b << 8) | a)
    if wallpaper is not None:
        iw, ih = wallpaper.get_width(), wallpaper.get_height()
        sx, sy = tw / iw, th / ih
        if options.fit is Fit.FIT:
            sx = sy = min(sx, sy)
        elif options.fit is Fit.CENTER:
            sx = sy = min(1.0, max(sx, sy))
        elif options.fit is Fit.FILL:
            sx = sy = max(sx, sy)
        _draw_scaled(wallpaper, canvas, ((tw - iw * sx) / 2, (th - ih * sy) / 2), (sx, sy))
    factor = tw / monitor.width if monitor.width > 0 else 1.0
    for window, shot in zip(layout.windows, shots, strict=True):
        if shot is None:
            continue
        x, y, w, h = window.x * factor, window.y * factor, window.width * factor, window.height * factor
        _draw_scaled(shot, canvas, (x, y), (w / shot.get_width(), h / shot.get_height()))
    return canvas


def texture_of(pixbuf: GdkPixbuf.Pixbuf) -> Gdk.Texture:
    """A GPU-ready texture of an RGBA pixbuf (straight alpha, as gdk-pixbuf keeps it)."""
    return Gdk.MemoryTexture.new(
        pixbuf.get_width(),
        pixbuf.get_height(),
        Gdk.MemoryFormat.R8G8B8A8,
        pixbuf.read_pixel_bytes(),
        pixbuf.get_rowstride(),
    )


def decode_ppm(data: bytes) -> GdkPixbuf.Pixbuf | None:
    """A grim capture (PPM) as a pixbuf, or None when it is not a picture."""
    loader = GdkPixbuf.PixbufLoader.new_with_type("pnm")
    try:
        loader.write(data)
        loader.close()
    except GLib.Error:
        return None
    return loader.get_pixbuf()


@dataclass
class Store:
    """One thumbnail per workspace, kept fresh (shared by every bar)."""

    hyprland: sources.Hyprland
    options: Options
    scale: int
    pictures: dict[str, Picture] = field(default_factory=dict)
    capturing: set[str] = field(default_factory=set)
    listeners: list[Callable[[str], None]] = field(default_factory=list)
    active: str = ""
    leaving: set[str] = field(default_factory=set)
    _leave_source: int = 0
    _wallpaper: GdkPixbuf.Pixbuf | None = None

    def start(self) -> None:
        """Capture every workspace, then follow Hyprland."""
        if self.options.wallpaper is not None and self.options.wallpaper.is_file():
            try:
                self._wallpaper = GdkPixbuf.Pixbuf.new_from_file(str(self.options.wallpaper))
            except GLib.Error:
                log.warning("the thumbnails' wallpaper %s could not be read", self.options.wallpaper)
        try:
            self.active = str(json.loads(self.hyprland.request("j/activeworkspace")).get("name", ""))
            listed = json.loads(self.hyprland.request("j/workspaces"))
            names = [str(w["name"]) for w in listed if not str(w.get("name", "")).startswith(sources.SPECIAL_PREFIX)]
        except OSError, ValueError:
            log.exception("could not list the workspaces to capture")
            names = []
        for name in names:
            self.capture(name)
        self.hyprland.listen(self._event)

    def _event(self, event: str, data: str) -> None:
        if event != "workspacev2":
            return
        name = data.split(",", 1)[1] if "," in data else data
        left, self.active = self.active, name
        if left and left != name:
            self.leaving.add(left)
            if self._leave_source:
                GLib.source_remove(self._leave_source)
            self._leave_source = GLib.timeout_add(LEAVE_DELAY_MS, self._capture_left)

    def _capture_left(self) -> bool:
        self._leave_source = 0
        for name in self.leaving - {self.active}:
            self.capture(name)
        self.leaving.clear()
        return False

    def refresh(self, name: str) -> None:
        """Re-capture ``name`` if its picture is older than REFRESH_AGE_S (on hover)."""
        picture = self.pictures.get(name)
        if picture is None or picture.scale < self.scale or time.monotonic() - picture.captured_at >= REFRESH_AGE_S:
            self.capture(name)

    def capture(self, name: str) -> None:
        """Capture every window of workspace ``name`` and compose its thumbnail (asynchronously)."""
        if name in self.capturing:
            return
        try:
            layout = workspace_layout(
                name,
                json.loads(self.hyprland.request("j/workspaces")),
                json.loads(self.hyprland.request("j/monitors")),
                json.loads(self.hyprland.request("j/clients")),
            )
        except OSError, ValueError:
            log.exception("could not read workspace %s", name)
            return
        if layout is None:
            return
        self.capturing.add(name)
        shots: list[GdkPixbuf.Pixbuf | None] = [None] * len(layout.windows)
        pending = [1]  # held until every capture has started

        def finished() -> None:
            pending[0] -= 1
            if pending[0] == 0:
                self._composed(name, layout, shots)

        def shot_for(index: int) -> Callable[[GdkPixbuf.Pixbuf | None], None]:
            def got(shot: GdkPixbuf.Pixbuf | None) -> None:
                shots[index] = shot
                finished()

            return got

        for index, window in enumerate(layout.windows):
            if window.stable_id:
                pending[0] += 1
                self._grim(window.stable_id, shot_for(index))
        finished()

    def _grim(self, stable_id: str, done: Callable[[GdkPixbuf.Pixbuf | None], None]) -> None:
        try:
            process = Gio.Subprocess.new(
                ["grim", "-T", stable_id, "-t", "ppm", "-"],
                Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_SILENCE,
            )
        except GLib.Error:
            log.warning("grim could not be started; workspace thumbnails need grim 1.5 or later")
            done(None)
            return
        timer = [0]

        def give_up() -> bool:
            timer[0] = 0
            process.force_exit()  # a capture that never comes back must not block the rest
            return False

        timer[0] = GLib.timeout_add(GRIM_TIMEOUT_MS, give_up)

        def communicated(proc: Gio.Subprocess, result: Gio.AsyncResult) -> None:
            if timer[0]:
                GLib.source_remove(timer[0])
            try:
                _ok, out, _err = proc.communicate_finish(result)
            except GLib.Error:
                out = None
            ok = proc.get_if_exited() and proc.get_exit_status() == 0
            done(decode_ppm(out.get_data()) if ok and out is not None else None)

        process.communicate_async(None, None, communicated)

    def _composed(self, name: str, layout: Layout, shots: list[GdkPixbuf.Pixbuf | None]) -> None:
        self.capturing.discard(name)
        canvas = compose(layout, shots, self.options.width * self.scale, Look(self.options, self._wallpaper))
        self.pictures[name] = Picture(texture_of(canvas), time.monotonic(), self.scale)
        for listener in self.listeners:
            listener(name)


class Thumbnail(Gtk.Widget):
    """A picture captured at the output's scale, drawn at its logical size (so it stays sharp)."""

    __gtype_name__ = "NeodeskWorkspaceThumbnail"

    def __init__(self) -> None:
        """An empty thumbnail."""
        super().__init__(css_classes=["workspace-preview-image"], overflow=Gtk.Overflow.HIDDEN)
        self.picture: Picture | None = None

    def show_picture(self, picture: Picture) -> None:
        """Draw ``picture`` (resizing when its logical size changed)."""
        old, self.picture = self.picture, picture
        if old is None or self._size(old) != self._size(picture):
            self.queue_resize()
        self.queue_draw()

    @staticmethod
    def _size(picture: Picture) -> tuple[int, int]:
        texture, scale = picture.texture, max(1, picture.scale)
        return round(texture.get_width() / scale), round(texture.get_height() / scale)

    @override
    def do_measure(self, orientation: Gtk.Orientation | str, _for_size: int) -> tuple[int, int, int, int]:
        """Exactly the picture's logical size."""
        if self.picture is None:
            return 0, 0, -1, -1
        width, height = self._size(self.picture)
        size = width if orientation == Gtk.Orientation.HORIZONTAL else height
        return size, size, -1, -1

    @override
    def do_snapshot(self, snapshot: Gtk.Snapshot) -> None:
        """The texture, filling the widget (GSK samples it at the device scale)."""
        if self.picture is not None:
            bounds = Graphene.Rect().init(0, 0, self.get_width(), self.get_height())
            snapshot.append_scaled_texture(self.picture.texture, Gsk.ScalingFilter.TRILINEAR, bounds)


class Preview:
    """The glass window under a hovered workspace button (one per bar)."""

    def __init__(self, store: Store, monitor: Gdk.Monitor) -> None:
        """A hidden preview for the bar on ``monitor`` (it hangs below the bar's reserved space)."""
        self.store = store
        self.window = Gtk.Window(title="Workspace preview", decorated=False)
        self.window.add_css_class(NAMESPACE)
        layer_shell.init(self.window, NAMESPACE, layer_shell.Layer.TOP, layer_shell.Keyboard.NONE)
        layer_shell.set_monitor(self.window, monitor)
        self.window.set_can_target(False)  # the pointer stays with the bar under it
        self.frame = Gtk.Box(css_classes=["workspace-preview"])
        self.thumbnail = Thumbnail()
        self.frame.append(self.thumbnail)
        self.window.set_child(self.frame)
        self.showing = ""
        self.browsing = False
        self._timer = 0
        self._browse_expiry = 0
        store.listeners.append(self._captured)

    def close(self) -> None:
        """Remove the preview (its bar is going away)."""
        self._cancel()
        if self._browse_expiry:
            GLib.source_remove(self._browse_expiry)
            self._browse_expiry = 0
        self.store.listeners.remove(self._captured)
        self.window.destroy()

    def hover(self, name: str, button: Gtk.Widget, bar: Gtk.Window) -> None:
        """The pointer entered or moved on ``name``'s button: (re)start the wait before its preview shows."""
        if self.showing == name:
            return
        self._cancel()
        wait = BROWSE_MS if self.browsing else HOVER_MS
        self._timer = GLib.timeout_add(wait, self._delayed, name, button, bar)

    def _delayed(self, name: str, button: Gtk.Widget, bar: Gtk.Window) -> bool:
        self._timer = 0
        self.show(name, button, bar)
        return False

    def leave(self) -> None:
        """The pointer left the button (or it was clicked): hide the preview."""
        self._cancel()
        if not self.showing:
            return
        self.showing = ""
        self.window.set_visible(False)
        if not self._browse_expiry:
            self._browse_expiry = GLib.timeout_add(BROWSE_DISABLE_MS, self._stop_browsing)

    def _stop_browsing(self) -> bool:
        self._browse_expiry = 0
        self.browsing = False
        return False

    def _cancel(self) -> None:
        if self._timer:
            GLib.source_remove(self._timer)
            self._timer = 0

    def show(self, name: str, button: Gtk.Widget, bar: Gtk.Window) -> None:
        """Show ``name``'s picture under ``button`` (centred on it, kept on screen)."""
        self._timer = 0
        self.store.refresh(name)
        picture = self.store.pictures.get(name)
        if picture is None:
            return  # nothing captured yet: like the plugin, no preview rather than an empty one
        self.showing, self.browsing = name, True
        if self._browse_expiry:
            GLib.source_remove(self._browse_expiry)
            self._browse_expiry = 0
        self.thumbnail.show_picture(picture)
        width = self.frame.measure(Gtk.Orientation.HORIZONTAL, -1)[1]
        ok, bounds = button.compute_bounds(bar)
        centre = bounds.get_x() + bounds.get_width() / 2 if ok else 0
        left = max(0, min(round(centre - width / 2), bar.get_width() - width))  # GDK_ANCHOR_SLIDE_X
        layer_shell.anchor(
            self.window,
            {layer_shell.Edge.TOP, layer_shell.Edge.LEFT},
            {layer_shell.Edge.TOP: GAP_PX, layer_shell.Edge.LEFT: left},
        )
        self.window.present()

    def _captured(self, name: str) -> None:
        if name == self.showing:
            self.thumbnail.show_picture(self.store.pictures[name])  # the fresh capture replaces the last one


def install_css(display: Gdk.Display) -> Gtk.CssProvider:
    """The preview's look (the Waybar tooltip's frosted rose gold glass)."""
    provider = Gtk.CssProvider()
    provider.load_from_string(CSS)
    Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
    return provider
