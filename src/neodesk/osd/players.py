"""The media players the media keys control, over MPRIS on the session bus (the interface playerctl uses).

The player chosen is one that is playing; otherwise the one that most recently reported a change (paused, a new
track); otherwise the first by name. That keeps the keys on the music just paused, even with a browser tab that also
registered as a player. playerctld is a proxy for the other players, not a player, and is never chosen.
"""

import logging
from collections.abc import Callable
from dataclasses import dataclass

from gi.repository import Gio, GLib

PLAYING = "Playing"
STOPPED = "Stopped"


@dataclass(frozen=True)
class MediaState:
    """What the media player is playing."""

    status: str
    title: str
    artist: str
    player: str


log = logging.getLogger(__name__)

PREFIX = "org.mpris.MediaPlayer2."
PATH = "/org/mpris/MediaPlayer2"
ROOT = "org.mpris.MediaPlayer2"
PLAYER = "org.mpris.MediaPlayer2.Player"
PROXIES = frozenset({"org.mpris.MediaPlayer2.playerctld"})
BUS, BUS_PATH = "org.freedesktop.DBus", "/org/freedesktop/DBus"
PROPERTIES = "org.freedesktop.DBus.Properties"
CALL_TIMEOUT_MS = 1_000
KEY_METHODS = {"play-pause": "PlayPause", "next": "Next", "previous": "Previous"}
FOLLOWED = frozenset({"PlaybackStatus", "Metadata"})


class PlayerError(LookupError):
    """There is no player to control, or the session bus could not be asked."""


type Changed = Callable[[str], None]


class Players:
    """Finds the player the media keys control, controls it and reads its state."""

    def __init__(self, bus: Gio.DBusConnection) -> None:
        """Use the session ``bus``."""
        self.bus = bus
        self.recent: str | None = None  # the unique bus name of the player that last reported a change

    def follow(self, on_change: Changed) -> None:
        """Remember which player reports a change, and tell ``on_change`` its unique bus name."""

        def changed(
            _bus: Gio.DBusConnection, sender: str | None, _path: str, _iface: str, _signal: str, params: GLib.Variant
        ) -> None:
            interface, properties, _invalidated = params.unpack()
            if sender is None or interface != PLAYER or not FOLLOWED & set(properties):
                return
            self.recent = sender
            on_change(sender)

        self.bus.signal_subscribe(None, PROPERTIES, "PropertiesChanged", PATH, None, Gio.DBusSignalFlags.NONE, changed)

    def _call(
        self, name: str, interface: str, method: str, *, args: GLib.Variant | None = None, reply: str | None = None
    ) -> tuple[object, ...]:
        """Call a player (its MPRIS object) or the bus itself."""
        answer = self.bus.call_sync(
            name,
            BUS_PATH if name == BUS else PATH,
            interface,
            method,
            args,
            GLib.VariantType(reply) if reply else None,
            Gio.DBusCallFlags.NONE,
            CALL_TIMEOUT_MS,
            None,
        )
        return tuple(answer.unpack())

    def _property(self, name: str, interface: str, prop: str) -> object:
        """A player's property (None: it does not have it or did not answer)."""
        try:
            return self._call(name, PROPERTIES, "Get", args=GLib.Variant("(ss)", (interface, prop)), reply="(v)")[0]
        except GLib.Error:
            return None

    def owner(self, name: str) -> str | None:
        """The unique bus name behind a player's well-known name (None: it has gone)."""
        try:
            owner = self._call(BUS, BUS, "GetNameOwner", args=GLib.Variant("(s)", (name,)), reply="(s)")[0]
        except GLib.Error:
            return None
        return owner if isinstance(owner, str) else None

    def names(self) -> list[str]:
        """Every player on the bus, by name."""
        try:
            (listed,) = self._call(BUS, BUS, "ListNames", reply="(as)")
        except GLib.Error as err:
            msg = f"the session bus did not list its players: {err.message}"
            raise PlayerError(msg) from err
        names = listed if isinstance(listed, list) else []
        return sorted(n for n in names if isinstance(n, str) and n.startswith(PREFIX) and n not in PROXIES)

    def current(self) -> str | None:
        """The player the keys control (None: there is none)."""
        names = self.names()
        if not names:
            return None
        playing = [n for n in names if self._property(n, PLAYER, "PlaybackStatus") == PLAYING]
        if playing:
            return playing[0]
        recent = [n for n in names if self.recent is not None and self.owner(n) == self.recent]
        return recent[0] if recent else names[0]

    def control(self, key: str) -> tuple[str | None, str | None]:
        """Send a media key (play-pause, next, previous) to the current player: (its name, its status before).

        (None, None) when there is no player. A player that refuses is logged; its card still shows where it is.
        """
        method = KEY_METHODS.get(key)
        if method is None:
            msg = f"unknown media key {key!r}"
            raise PlayerError(msg)
        name = self.current()
        if name is None:
            return None, None
        before = self._property(name, PLAYER, "PlaybackStatus")
        try:
            self._call(name, PLAYER, method)
        except GLib.Error as err:
            log.warning("osd: %s %s: %s", name, method, err.message)
        return name, before if isinstance(before, str) else None

    def state(self, name: str) -> MediaState:
        """A player's status, track, artist and name."""
        found = self._property(name, PLAYER, "Metadata")
        meta: dict[str, object] = found if isinstance(found, dict) else {}
        artist = meta.get("xesam:artist") or []
        artists = ", ".join(str(a) for a in artist) if isinstance(artist, list) else str(artist)
        identity = self._property(name, ROOT, "Identity")
        status = self._property(name, PLAYER, "PlaybackStatus")
        title = meta.get("xesam:title")
        return MediaState(
            status if isinstance(status, str) and status else STOPPED,
            title if isinstance(title, str) else "",
            artists,
            identity if isinstance(identity, str) and identity else name.removeprefix(PREFIX).split(".")[0],
        )
