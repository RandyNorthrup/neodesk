"""The card: rose gold glass in the top-right corner, shown for a moment after each key press.

The flyouts' glass with all four corners rounded: an icon, a title with the value at its right, a detail line (the
output's name, the artist and player) and a bar for levels. It sits on the overlay layer 12 px from the top and right
edges (under the bar, whose reserved space pushes it down), takes no keyboard and lets clicks through to what is
under it. Each press shows the new state and keeps the card up for VISIBLE_MS after the last one; Hyprland's
animations are off, so it appears and goes at once, as desktop-osd's did.

A media card follows its player: after play/pause or next/previous it updates when the player reports its new state
or track. A volume card follows the output while it is up, so it always ends on what PipeWire has.
"""

import cairo
from gi.repository import Gdk, GLib, Gtk, Pango

from neodesk import ipc
from neodesk.bar import audio
from neodesk.bar.flyouts import frame, sound
from neodesk.osd import actions, cards, keys
from neodesk.osd.players import Players
from neodesk.ui import layer_shell

NAMESPACE = "neodesk-osd"
VISIBLE_MS = 1600  # how long a card stays up after the last key press
MARGIN = 12  # from the top (under the bar, whose exclusive zone pushes the card down) and right edges
WIDTH = 320
BAR_MARGIN_TOP = 8
HEADING_SPACING = 10
OFF = "off"  # the CSS class of a dimmed icon and bar
CSS = (
    """
window.osd { background: transparent; }
window.osd .panel { """
    + frame.PANEL_GLASS
    + """ }
/* The flyout glass, but floating: all four corners rounded and a top border. */
window.osd .panel.osd-card { border-top: 1px solid rgba(224, 191, 184, 0.32); border-radius: 20px; padding: 14px 18px; }
window.osd .osd-icon { color: #b76e79; -gtk-icon-size: 28px; margin-right: 14px; }
window.osd .osd-icon.off { color: rgba(224, 191, 184, 0.45); }
window.osd .osd-title { font-weight: bold; font-size: 11pt; color: #f0d4cf; }
window.osd .osd-value { font-size: 10pt; color: rgba(224, 191, 184, 0.75); font-feature-settings: "tnum"; }
window.osd .osd-detail { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.osd progressbar trough { background: rgba(224, 191, 184, 0.18); min-height: 6px; border-radius: 3px;
                                border: none; }
window.osd progressbar progress { background: linear-gradient(90deg, #b76e79, #e0bfb8); min-height: 6px;
                                  border-radius: 3px; border: none; margin: 0; min-width: 0; }
window.osd progressbar.off progress { background: rgba(224, 191, 184, 0.35); }
"""
)


def _label(css_class: str, xalign: float, *, ellipsize: bool = False) -> Gtk.Label:
    label = Gtk.Label(xalign=xalign)
    if ellipsize:  # takes the room left over, cut short with an ellipsis rather than widening the card
        label.set_ellipsize(Pango.EllipsizeMode.END)
        label.set_max_width_chars(1)
    label.add_css_class(css_class)
    return label


class Osd:
    """The card, and the requests that change something and show it."""

    def __init__(self, lights: actions.Lights, players: Players) -> None:
        """Build the card (hidden) and start following the sound output and the players."""
        display = Gdk.Display.get_default()
        if display is None:
            msg = "no display: the key OSD needs the graphical session"
            raise RuntimeError(msg)
        provider = Gtk.CssProvider()
        provider.load_from_string(CSS)
        Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
        self.lights, self.players = lights, players
        self.output = audio.Audio(self._sound_changed)
        players.follow(self._player_changed)
        self.card: cards.Card | None = None  # what is on screen (None: hidden)
        self.media: tuple[str, str | None, str | None] | None = None  # (player, its owner, key) of a media card
        self._hide_source = 0

        self.icon = Gtk.Image()
        self.icon.add_css_class("osd-icon")
        self.title = _label("osd-title", 0, ellipsize=True)
        self.title.set_hexpand(True)
        self.value = _label("osd-value", 1)
        self.detail = _label("osd-detail", 0, ellipsize=True)
        self.bar = Gtk.ProgressBar(margin_top=BAR_MARGIN_TOP)
        heading = Gtk.Box(spacing=HEADING_SPACING)
        heading.append(self.title)
        heading.append(self.value)
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, valign=Gtk.Align.CENTER, hexpand=True)
        for widget in (heading, self.detail, self.bar):
            text.append(widget)
        panel = Gtk.Box(width_request=WIDTH)
        panel.add_css_class("panel")
        panel.add_css_class("osd-card")
        panel.append(self.icon)
        panel.append(text)

        self.window = Gtk.Window(child=panel)
        self.window.add_css_class("osd")
        layer_shell.init(self.window, NAMESPACE, layer_shell.Layer.OVERLAY, layer_shell.Keyboard.NONE)
        edges = {layer_shell.Edge.TOP, layer_shell.Edge.RIGHT}
        layer_shell.anchor(self.window, edges, dict.fromkeys(edges, MARGIN))
        self.window.connect("realize", self._pass_clicks_through)
        self.window.realize()  # built once now, so the first key press does not pay for it

    @staticmethod
    def _pass_clicks_through(window: Gtk.Window) -> None:
        surface = window.get_surface()
        if surface is not None:
            surface.set_input_region(cairo.Region())

    # Requests ---------------------------------------------------------------------------------------------------

    def request(self, args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        """IPC: make a key's change and show the card (``{"action": ...}``, one of ``keys.ACTIONS``)."""
        action = args.get("action")
        if not isinstance(action, str) or action not in keys.ACTIONS:
            msg = f"unknown action {action!r} ({', '.join(keys.ACTIONS)})"
            raise ValueError(msg)
        self.handle(action)
        return {"card": self.card.kind if self.card is not None else None}

    def handle(self, action: str) -> None:
        """Make the change of ``action`` and show the result."""
        if action in keys.LIGHT_KEYS:
            self.show(cards.brightness_card(self.lights.screen.step(keys.LIGHT_KEYS[action])))
        elif action in keys.KEYBOARD_KEYS:
            self.show(cards.keyboard_card(self.lights.keyboard.step(keys.KEYBOARD_KEYS[action])))
        elif action in keys.VOLUME_KEYS:
            changed = actions.change_volume(self.output, action)
            self.show(self._volume_card(changed[0], changed[1]) if changed is not None else cards.no_output_card())
        elif action in keys.MEDIA_KEYS:
            key = keys.MEDIA_KEYS[action]
            name, before = self.players.control(key)
            self.show_media(name, key, before)
        elif action == "show-brightness":
            self.show(cards.brightness_card(self.lights.screen.percent()))
        elif action == "show-kbd":
            self.show(cards.keyboard_card(self.lights.keyboard.percent()))
        elif action == "show-volume":
            self.show(self._current_volume_card())
        else:
            self.show_media(self.players.current(), None, None)

    @staticmethod
    def _volume_card(device: audio.Device, level: audio.Level) -> cards.Card:
        return cards.volume_card(audio.percent_of(level.volume), muted=level.muted, device=sound.describe(device)[1])

    def _current_volume_card(self) -> cards.Card:
        device = self.output.default(audio.SINK)
        level = self.output.level(device.id) if device is not None else None
        if device is None or level is None:
            return cards.no_output_card()
        return self._volume_card(device, level)

    def show_media(self, name: str | None, key: str | None, before: str | None) -> None:
        """The card of player ``name`` after ``key`` (None: no player)."""
        if name is None:
            self.media = None
            self.show(cards.media_card(None))
            return
        state = cards.expected(self.players.state(name), key, before)
        self.media = (name, self.players.owner(name), key)
        self.show(cards.media_card(state, key))

    def _player_changed(self, sender: str) -> None:
        if self.media is None or self.card is None or sender != self.media[1]:
            return
        name, _owner, key = self.media
        self.show(cards.media_card(self.players.state(name), key if key != cards.PLAY_PAUSE else None))

    def _sound_changed(self) -> None:
        if self.card is not None and self.card.kind == "volume":
            self._draw(self._current_volume_card())  # what PipeWire has now; the card's time is not extended

    # Window -----------------------------------------------------------------------------------------------------

    def show(self, card: cards.Card) -> None:
        """Put ``card`` on screen and keep it there for VISIBLE_MS from now."""
        self._draw(card)
        self.window.set_visible(True)
        if self._hide_source:
            GLib.source_remove(self._hide_source)
        self._hide_source = GLib.timeout_add(VISIBLE_MS, self._hide)

    def _draw(self, card: cards.Card) -> None:
        self.card = card
        self.icon.set_from_icon_name(card.icon)
        self.title.set_text(card.title)
        self.value.set_text(card.value)
        self.detail.set_text(card.detail)
        self.detail.set_visible(bool(card.detail))
        self.bar.set_visible(card.fraction is not None)
        self.bar.set_fraction(max(0.0, min(1.0, card.fraction or 0.0)))
        for widget in (self.icon, self.bar):
            if card.dimmed:
                widget.add_css_class(OFF)
            else:
                widget.remove_css_class(OFF)

    def _hide(self) -> bool:
        self._hide_source = 0
        self.card, self.media = None, None
        self.window.set_visible(False)
        return False
