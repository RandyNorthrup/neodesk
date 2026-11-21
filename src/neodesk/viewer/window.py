"""One image viewer window: the owner's Image Viewer (``~/.local/lib/image-viewer/image_viewer.py``) recreated.

Look: its rose gold CSS, unchanged (a dark #0d0809 canvas under a #2b1a1e to #160d10 header bar with the file name,
"n of N", the width and the height, and icon buttons; the rose gold "Edit in GIMP" button at the right).

Behaviour, as in the prototype:

- ←/→, PgUp/PgDn, Space/Backspace, Home/End and the scroll wheel (when fitted) step through the images in the
  file's folder (natural name order); a touchpad moves one image per 120 px of scrolling.
- F or a double click switches between fitted and actual size; +, -, 0 and 1, Ctrl+scroll and a touchpad pinch zoom
  (5 % to 3200 %, keeping the point under the pointer in place); dragging pans a zoomed picture.
- R / Shift+R rotate the view (the file is not changed); photos are shown the right way up (EXIF orientation).
- E opens the file in GIMP, Ctrl+Enter shows it in the file manager, F11 is full screen; Esc leaves full screen,
  then closes; Ctrl+W closes.

Images are decoded (and rotated) on a worker thread and handed to the main loop, so a large photo never freezes the
window; a request overtaken by a newer one is dropped without being decoded.
"""

import logging
from collections.abc import Callable
from concurrent.futures import Future, ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango  # noqa: E402 - must follow gi.require_version

from neodesk import launching  # noqa: E402
from neodesk.settings.backends.default_apps import desktop_info  # noqa: E402
from neodesk.ui import a11y  # noqa: E402
from neodesk.viewer import folder, zoom  # noqa: E402

CSS = """
window.viewer { background: #0d0809; color: #e0bfb8; }
window.viewer headerbar { background: linear-gradient(170deg, #2b1a1e 0%, #160d10 100%); color: #e0bfb8;
                          border-bottom: 1px solid rgba(183, 110, 121, 0.30); box-shadow: none; min-height: 46px; }
window.viewer headerbar:backdrop { background: linear-gradient(170deg, #22151a 0%, #140c0f 100%); }
.viewer-title { font-weight: bold; color: #f0d4cf; }
.viewer-subtitle { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.viewer headerbar button { background: transparent; color: #e0bfb8; border: 1px solid transparent;
                                 border-radius: 8px; box-shadow: none; min-height: 30px; min-width: 30px; }
window.viewer headerbar button:hover { background: rgba(224, 191, 184, 0.10); border-color: rgba(224, 191, 184, 0.20); }
window.viewer headerbar button:active, window.viewer headerbar button:checked { background: rgba(183, 110, 121, 0.45); }
window.viewer headerbar button:disabled { color: rgba(224, 191, 184, 0.30); }
window.viewer headerbar button.edit { background: #b76e79; color: #1a0f12; font-weight: bold; padding: 0 12px;
                                      border-color: #b76e79; }
window.viewer headerbar button.edit:hover { background: #c98591; }
window.viewer headerbar button.edit label { color: #1a0f12; }
window.viewer headerbar windowcontrols button { min-width: 26px; min-height: 26px; padding: 0; }
.zoom-label { font-size: 9pt; color: rgba(224, 191, 184, 0.7); min-width: 44px; font-feature-settings: "tnum"; }
.canvas { background: #0d0809; }
.message { color: rgba(224, 191, 184, 0.6); font-size: 12pt; }
scrollbar { background: transparent; }
scrollbar slider { background: rgba(224, 191, 184, 0.35); border-radius: 4px; min-width: 6px; min-height: 6px; }
"""
DEFAULT_WIDTH, DEFAULT_HEIGHT = 1100, 760
TITLE_MAX_CHARS = 40
BUTTON_SPACING = 6
EDITOR_APP = "gimp.desktop"
EDITOR_FALLBACK_ICON = "applications-graphics-symbolic"
CANNOT_SHOW = "Cannot show this image"
MESSAGE_WIDTH_CHARS = 60  # the error message wraps at this width
UNREADABLE = "the file could not be read as an image"
TIMES, DOT, MINUS = "\N{MULTIPLICATION SIGN}", "\N{MIDDLE DOT}", "\N{MINUS SIGN}"
QUARTER_TURN, FULL_TURN = 90, 360
DOUBLE_CLICK = 2
ROTATIONS = {
    90: GdkPixbuf.PixbufRotation.CLOCKWISE,
    180: GdkPixbuf.PixbufRotation.UPSIDEDOWN,
    270: GdkPixbuf.PixbufRotation.COUNTERCLOCKWISE,
}
IMAGE_PAGE, MESSAGE_PAGE = "image", "message"
log = logging.getLogger(__name__)


def texture_for(pixbuf: GdkPixbuf.Pixbuf) -> Gdk.Texture:
    """The pixbuf's pixels as a texture (no conversion: 8-bit RGB or RGBA, as decoded)."""
    memory_format = Gdk.MemoryFormat.R8G8B8A8 if pixbuf.get_has_alpha() else Gdk.MemoryFormat.R8G8B8
    return Gdk.MemoryTexture.new(
        pixbuf.get_width(), pixbuf.get_height(), memory_format, pixbuf.read_pixel_bytes(), pixbuf.get_rowstride()
    )


def decode(path: str) -> GdkPixbuf.Pixbuf:
    """The image at ``path``, the right way up (GLib.Error when it cannot be read)."""
    pixbuf = GdkPixbuf.Pixbuf.new_from_file(path)
    if pixbuf is None:
        raise GLib.Error(UNREADABLE)
    return pixbuf.apply_embedded_orientation() or pixbuf


def rotated(pixbuf: GdkPixbuf.Pixbuf, rotation: int) -> GdkPixbuf.Pixbuf:
    """``pixbuf`` turned clockwise by ``rotation`` degrees (a multiple of 90)."""
    if not rotation:
        return pixbuf
    turned = pixbuf.rotate_simple(ROTATIONS[rotation])
    if turned is None:
        raise GLib.Error(UNREADABLE)
    return turned


@dataclass(frozen=True)
class Shown:
    """A decoded image: its file, the picture as decoded (for its size and later rotations) and the texture to draw."""

    path: str
    pixbuf: GdkPixbuf.Pixbuf
    texture: Gdk.Texture


class ZoomPicture(Gtk.Picture):
    """A picture that is either fitted to the space it gets (zoom None) or drawn at ``zoom`` times its size."""

    __gtype_name__ = "NeodeskViewerPicture"

    def __init__(self, on_resize: Callable[[], object]) -> None:
        """An empty, fitted picture; ``on_resize`` runs whenever it gets a new size (the fitted zoom follows it)."""
        # never above actual size, as the fitted zoom reads (zoom.fitted): CONTAIN enlarged a small image to fill
        # the window while the label said 100 %
        super().__init__(content_fit=Gtk.ContentFit.SCALE_DOWN, can_shrink=True)
        self.zoom: float | None = None
        self.on_resize = on_resize

    @override
    def do_size_allocate(self, width: int, height: int, baseline: int) -> None:
        Gtk.Picture.do_size_allocate(self, width, height, baseline)
        self.on_resize()

    @override
    def do_measure(self, orientation: Gtk.Orientation | str, _for_size: int) -> tuple[int, int, int, int]:
        paintable = self.get_paintable()
        if paintable is None:
            return 0, 0, -1, -1
        size = (
            paintable.get_intrinsic_width()
            if orientation == Gtk.Orientation.HORIZONTAL
            else paintable.get_intrinsic_height()
        )
        minimum, natural = zoom.measured(size, self.zoom)
        return minimum, natural, -1, -1


class Viewer:
    """A window showing one image of a folder at a time."""

    def __init__(self, app: Gtk.Application, path: str) -> None:
        """Build the window for ``path`` (call ``present``); the image is decoded in the background."""
        self.window = Gtk.ApplicationWindow(application=app, default_width=DEFAULT_WIDTH, default_height=DEFAULT_HEIGHT)
        self.window.add_css_class("viewer")
        self.path, self.images, self.index = "", [path], 0
        self.pixbuf: GdkPixbuf.Pixbuf | None = None
        self.pixbuf_path = ""  # the file ``pixbuf`` was decoded from (another one while the next is decoding)
        self.rotation = 0
        self.token = 0  # the newest picture asked for; results for older ones are dropped
        self._decoder = ThreadPoolExecutor(1, "viewer")

        header = Gtk.HeaderBar()
        self.title = Gtk.Label(ellipsize=Pango.EllipsizeMode.END, max_width_chars=TITLE_MAX_CHARS)
        self.title.add_css_class("viewer-title")
        self.subtitle = Gtk.Label()
        self.subtitle.add_css_class("viewer-subtitle")
        titles = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, valign=Gtk.Align.CENTER)
        titles.append(self.title)
        titles.append(self.subtitle)
        header.set_title_widget(titles)

        self.prev_button = _button("go-previous-symbolic", "Previous image (←)", lambda: self.step(-1))
        self.next_button = _button("go-next-symbolic", "Next image (→)", lambda: self.step(1))
        header.pack_start(self.prev_button)
        header.pack_start(self.next_button)
        header.pack_start(
            _button("object-rotate-left-symbolic", "Rotate left (Shift+R)", lambda: self.rotate(-QUARTER_TURN))
        )
        header.pack_start(
            _button("object-rotate-right-symbolic", "Rotate right (R)", lambda: self.rotate(QUARTER_TURN))
        )

        edit = _button(_editor_icon(), "Edit in GIMP (E)", self.edit, label="Edit in GIMP")
        edit.add_css_class("edit")
        header.pack_end(edit)
        header.pack_end(_button("folder-open-symbolic", "Show in Thunar (Ctrl+Enter)", self.reveal))
        header.pack_end(_button("view-fullscreen-symbolic", "Full screen (F11)", self.toggle_fullscreen))
        self.zoom_label = Gtk.Label()
        self.zoom_label.add_css_class("zoom-label")
        header.pack_end(_button("zoom-in-symbolic", "Zoom in (+)", lambda: self.zoom_by(zoom.ZOOM_STEP)))
        header.pack_end(self.zoom_label)
        header.pack_end(_button("zoom-out-symbolic", f"Zoom out ({MINUS})", lambda: self.zoom_by(1 / zoom.ZOOM_STEP)))
        header.pack_end(_button("zoom-fit-best-symbolic", "Fit / actual size (F)", self.toggle_fit))
        self.window.set_titlebar(header)

        self.picture = ZoomPicture(self.update_zoom_label)
        self.scroller = Gtk.ScrolledWindow(child=self.picture)
        self.scroller.add_css_class("canvas")
        # wrapped: a decoder's long error would otherwise widen the window past the screen, header buttons with it
        self.message = Gtk.Label(wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, justify=Gtk.Justification.CENTER)
        self.message.set_max_width_chars(MESSAGE_WIDTH_CHARS)
        self.message.add_css_class("message")
        self.stack = Gtk.Stack()
        self.stack.add_named(self.scroller, IMAGE_PAGE)
        self.stack.add_named(self.message, MESSAGE_PAGE)
        self.window.set_child(self.stack)
        self.pointer: tuple[float, float] | None = None
        self.travel = zoom.Travel()
        self._controllers()
        self.open(path)

    def present(self) -> None:
        """Show the window."""
        self.window.present()

    # Loading ──────────────────────────────────────────────────────────────────────────────────────────────────

    def open(self, path: str) -> None:
        """Show ``path`` and make its folder the images to step through."""
        self.path = str(Path(path).absolute())
        self.images = folder.folder_images(self.path)
        self.index = self.images.index(self.path)
        self.load()

    def load(self) -> None:
        """Decode the current image in the background (the name and buttons change at once)."""
        name = Path(self.path).name
        self.title.set_text(name)
        self.window.set_title(name)
        self.prev_button.set_sensitive(self.index > 0)
        self.next_button.set_sensitive(self.index < len(self.images) - 1)
        self.rotation = 0
        self._decode()

    def _decode(self) -> None:
        path = self.path
        self._submit(lambda: decode(path))

    def _submit(self, make: Callable[[], GdkPixbuf.Pixbuf]) -> None:
        """Run ``make`` on the worker; its picture, turned by the rotation asked for now, is shown on the main loop."""
        self.token += 1
        token, rotation, path = self.token, self.rotation, self.path

        def work() -> Shown | None:  # on the worker
            if token != self.token:
                return None  # overtaken before it started: not worth decoding
            pixbuf = make()
            return Shown(path, pixbuf, texture_for(rotated(pixbuf, rotation)))

        def done(future: Future[Shown | None]) -> None:  # on the worker: hand over to the main loop
            GLib.idle_add(self._shown, token, future)

        self._decoder.submit(work).add_done_callback(done)

    def _shown(self, token: int, future: Future[Shown | None]) -> bool:
        if token != self.token or future.cancelled():
            return False  # a newer picture was asked for meanwhile
        try:
            shown = future.result()
        except GLib.Error as error:
            self.pixbuf = None
            self.message.set_text(f"{CANNOT_SHOW}\n{error.message}")
            self.stack.set_visible_child_name(MESSAGE_PAGE)
            self.subtitle.set_text(f"{self.index + 1} of {len(self.images)}")
            return False
        if shown is None:
            return False
        self.pixbuf, self.pixbuf_path = shown.pixbuf, shown.path  # a rotation keeps the size of the decoded one
        self.stack.set_visible_child_name(IMAGE_PAGE)
        self.picture.set_paintable(shown.texture)
        self.subtitle.set_text(
            f"{self.index + 1} of {len(self.images)}  {DOT}  "
            f"{shown.pixbuf.get_width()} {TIMES} {shown.pixbuf.get_height()}"
        )
        self.fit()
        return False

    # Actions ──────────────────────────────────────────────────────────────────────────────────────────────────

    def step(self, delta: int) -> None:
        """Show the image ``delta`` places on in the folder (held at the first and the last)."""
        index = folder.stepped(self.index, delta, len(self.images))
        if index != self.index:
            self.index, self.path = index, self.images[index]
            self.load()

    def jump(self, index: int) -> None:
        """Show the image at ``index`` in the folder."""
        self.step(index - self.index)

    def rotate(self, degrees: int) -> None:
        """Turn the view by ``degrees`` (the file is not changed) and fit it again."""
        pixbuf = self.pixbuf
        if pixbuf is None:
            return  # nothing shown yet, or the file could not be read
        self.rotation = (self.rotation + degrees) % FULL_TURN
        if self.pixbuf_path == self.path:
            self._submit(lambda: pixbuf)
        else:  # the next picture is still decoding: it comes turned (the prototype turned the old one meanwhile)
            self._decode()

    def fit(self) -> None:
        """Fit the picture to the window (GTK's CONTAIN: a small picture is enlarged to fill it, as before)."""
        self.picture.zoom = None
        self.scroller.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.NEVER)
        self.picture.queue_resize()

    def set_zoom(self, wanted: float, anchor: tuple[float, float] | None = None) -> None:
        """Draw the picture at ``wanted`` (clamped), keeping the point at ``anchor`` (default: the centre) still."""
        if self.picture.get_paintable() is None:
            return
        old = self.current_zoom()
        new = zoom.clamped(wanted)
        hadj, vadj = self.scroller.get_hadjustment(), self.scroller.get_vadjustment()
        ax, ay = anchor or (self.scroller.get_width() / 2, self.scroller.get_height() / 2)
        x, y = (
            zoom.anchored_offset(hadj.get_value(), ax, old, new),
            zoom.anchored_offset(vadj.get_value(), ay, old, new),
        )
        self.picture.zoom = new
        self.scroller.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.AUTOMATIC)
        self.picture.queue_resize()

        def recentre() -> bool:  # once the picture has its new size, so the scroll range allows the offsets
            hadj.set_value(x)
            vadj.set_value(y)
            self.update_zoom_label()
            return False

        GLib.idle_add(recentre)

    def current_zoom(self) -> float:
        """The scale the picture is drawn at now (fitted: the one CONTAIN chose)."""
        paintable = self.picture.get_paintable()
        if paintable is None:
            return zoom.ACTUAL_SIZE
        if self.picture.zoom is not None:
            return self.picture.zoom
        return zoom.fitted(
            (self.picture.get_width(), self.picture.get_height()),
            (paintable.get_intrinsic_width(), paintable.get_intrinsic_height()),
        )

    def zoom_by(self, factor: float, anchor: tuple[float, float] | None = None) -> None:
        """Zoom by ``factor`` from the current scale."""
        self.set_zoom(self.current_zoom() * factor, anchor)

    def toggle_fit(self) -> None:
        """Between fitted and actual size."""
        if zoom.toggles_to_actual(self.picture.zoom, self.current_zoom()):
            self.set_zoom(zoom.ACTUAL_SIZE)
        else:
            self.fit()

    def update_zoom_label(self) -> None:
        """Show the current zoom in the header (only when it changed: this runs on every allocation)."""
        text = zoom.label(self.current_zoom())
        if self.zoom_label.get_text() != text:
            self.zoom_label.set_text(text)

    def edit(self) -> None:
        """Open the image in GIMP."""
        info = desktop_info(EDITOR_APP)
        desktop_file = info.get_filename() if info is not None else None
        if desktop_file is None:
            log.warning("GIMP (%s) is not installed: cannot edit %s", EDITOR_APP, self.path)
            return
        launching.launch_app(desktop_file, files=[self.path])

    def reveal(self) -> None:
        """Show the image, selected, in the file manager."""
        launching.reveal(self.path)

    def toggle_fullscreen(self) -> None:
        """Into or out of full screen."""
        if self.window.is_fullscreen():
            self.window.unfullscreen()
        else:
            self.window.fullscreen()

    def close(self) -> None:
        """Close the window."""
        self.window.close()

    def closed(self) -> None:
        """The window has gone: drop the decoding that is still waiting."""
        self._decoder.shutdown(wait=False, cancel_futures=True)

    # Input ────────────────────────────────────────────────────────────────────────────────────────────────────

    def key_pressed(self, keyval: int, state: Gdk.ModifierType) -> bool:
        """Handle a key press; whether it was one of the viewer's keys."""
        ctrl = bool(state & Gdk.ModifierType.CONTROL_MASK)
        shift = bool(state & Gdk.ModifierType.SHIFT_MASK)
        if keyval == Gdk.KEY_Escape:
            if self.window.is_fullscreen():
                self.window.unfullscreen()
            else:
                self.close()
        elif ctrl and keyval == Gdk.KEY_w:
            self.close()
        elif ctrl and keyval in {Gdk.KEY_Return, Gdk.KEY_KP_Enter}:
            self.reveal()
        elif not ctrl and keyval in (actions := self._key_actions(shift=shift)):
            actions[keyval]()
        else:
            return False
        return True

    def _key_actions(self, *, shift: bool) -> dict[int, Callable[[], None]]:
        def zoom_in() -> None:
            self.zoom_by(zoom.ZOOM_STEP)

        def zoom_out() -> None:
            self.zoom_by(1 / zoom.ZOOM_STEP)

        return {
            Gdk.KEY_Left: lambda: self.step(-1),
            Gdk.KEY_Page_Up: lambda: self.step(-1),
            Gdk.KEY_BackSpace: lambda: self.step(-1),
            Gdk.KEY_Right: lambda: self.step(1),
            Gdk.KEY_Page_Down: lambda: self.step(1),
            Gdk.KEY_space: lambda: self.step(1),
            Gdk.KEY_Home: lambda: self.jump(0),
            Gdk.KEY_End: lambda: self.jump(len(self.images) - 1),
            Gdk.KEY_f: self.toggle_fit,
            Gdk.KEY_F11: self.toggle_fullscreen,
            Gdk.KEY_plus: zoom_in,
            Gdk.KEY_equal: zoom_in,
            Gdk.KEY_KP_Add: zoom_in,
            Gdk.KEY_minus: zoom_out,
            Gdk.KEY_KP_Subtract: zoom_out,
            Gdk.KEY_0: self.fit,
            Gdk.KEY_1: lambda: self.set_zoom(zoom.ACTUAL_SIZE),
            Gdk.KEY_r: lambda: self.rotate(QUARTER_TURN),
            Gdk.KEY_R: lambda: self.rotate(-QUARTER_TURN if shift else QUARTER_TURN),
            Gdk.KEY_e: self.edit,
        }

    def scrolled(self, dy: float, *, wheel: bool, ctrl: bool) -> bool:
        """Handle a vertical scroll over the picture; whether it was used (else it pans a zoomed picture)."""
        if ctrl:
            self.zoom_by(zoom.scroll_factor(dy, wheel=wheel), self.pointer)
            return True
        if self.picture.zoom is not None:
            return False
        steps = zoom.wheel_step(dy) if wheel else self.travel.scrolled(dy)
        if steps:
            self.step(steps)
        return True

    def _controllers(self) -> None:
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", lambda _c, keyval, _code, state: self.key_pressed(keyval, state))
        self.window.add_controller(keys)

        motion = Gtk.EventControllerMotion()
        motion.connect("motion", lambda _c, x, y: setattr(self, "pointer", (x, y)))
        self.scroller.add_controller(motion)

        scroll = Gtk.EventControllerScroll(flags=Gtk.EventControllerScrollFlags.VERTICAL)

        def on_scroll(controller: Gtk.EventControllerScroll, _dx: float, dy: float) -> bool:
            state = controller.get_current_event_state()
            return self.scrolled(
                dy,
                wheel=controller.get_unit() == Gdk.ScrollUnit.WHEEL,
                ctrl=bool(state & Gdk.ModifierType.CONTROL_MASK),
            )

        scroll.connect("scroll", on_scroll)
        scroll.connect("scroll-end", lambda *_: self.travel.reset())
        self.scroller.add_controller(scroll)

        pinch = Gtk.GestureZoom()  # touchpad pinch
        pinch_start = [zoom.ACTUAL_SIZE]
        pinch.connect("begin", lambda *_: pinch_start.__setitem__(0, self.current_zoom()))
        pinch.connect("scale-changed", lambda _g, scale: self.set_zoom(pinch_start[0] * scale, self.pointer))
        self.scroller.add_controller(pinch)

        drag = Gtk.GestureDrag()  # pan when zoomed
        origin = [0.0, 0.0]

        def drag_begin(*_: object) -> None:
            origin[:] = [self.scroller.get_hadjustment().get_value(), self.scroller.get_vadjustment().get_value()]

        def drag_update(_gesture: Gtk.GestureDrag, dx: float, dy: float) -> None:
            if self.picture.zoom is not None:
                self.scroller.get_hadjustment().set_value(origin[0] - dx)
                self.scroller.get_vadjustment().set_value(origin[1] - dy)

        drag.connect("drag-begin", drag_begin)
        drag.connect("drag-update", drag_update)
        self.scroller.add_controller(drag)

        double = Gtk.GestureClick()

        def pressed(_gesture: Gtk.GestureClick, presses: int, _x: float, _y: float) -> None:
            if presses == DOUBLE_CLICK:
                self.toggle_fit()

        double.connect("pressed", pressed)
        self.scroller.add_controller(double)


def _button(icon: str, tooltip: str, handler: Callable[[], None], label: str | None = None) -> Gtk.Button:
    """A header button that never takes the keyboard focus (the keys stay the viewer's), named for screen readers."""
    widget = Gtk.Button(tooltip_text=tooltip, focusable=False)
    if label:
        content = Gtk.Box(spacing=BUTTON_SPACING)
        content.append(Gtk.Image(icon_name=icon))
        content.append(Gtk.Label(label=label))
        widget.set_child(content)
    else:
        widget.set_icon_name(icon)
        a11y.name(widget, tooltip)
    widget.connect("clicked", lambda *_: handler())
    return widget


def _editor_icon() -> str:
    """GIMP's own icon for the edit button (a generic one when GIMP is not installed)."""
    info = desktop_info(EDITOR_APP)
    icon = info.get_icon() if info is not None else None
    return (icon.to_string() if icon is not None else None) or EDITOR_FALLBACK_ICON


def install_style(display: Gdk.Display) -> None:
    """The viewer's CSS and GTK's dark widget style (the CSS assumes it) for every window on ``display``."""
    provider = Gtk.CssProvider()
    provider.load_from_string(CSS)
    Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    Gtk.Settings.get_for_display(display).props.gtk_interface_color_scheme = Gtk.InterfaceColorScheme.DARK
