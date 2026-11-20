"""The default output's volume and mute, through WirePlumber in this process (what ``wpctl`` itself uses).

No helper program runs: WirePlumber's default-nodes and mixer plugins say when the default output or its volume
changes, and the volume is read from them directly. Volumes are on the cubic scale ``wpctl`` and Waybar's
pulseaudio module show (100 % is the device's nominal level). When PipeWire goes away (it restarts with an
update), the connection is made again a moment later.
"""

import functools
import importlib
import logging
from collections.abc import Callable
from typing import Any, Protocol, cast

import gi

gi.require_version("GLib", "2.0")
gi.require_version("GObject", "2.0")
gi.require_version("Wp", "0.5")
from gi.repository import GLib, GObject  # noqa: E402 - must follow gi.require_version

from neodesk.bar import text  # noqa: E402

# WirePlumber has no type stubs: it is loaded untyped and the part used here is typed by the protocols below.
_wp: Any = importlib.import_module("gi.repository.Wp")


class Plugin(Protocol):
    """A WirePlumber plugin (default-nodes-api, mixer-api): asked and followed through its signals."""

    def emit(self, signal: str, *args: object) -> object:
        """Run an action signal (each returns its own type: checked where it is used)."""

    def connect(self, signal: str, handler: Callable[..., object]) -> int:
        """Follow a signal."""

    def set_property(self, name: str, value: object) -> None:
        """Set a GObject property."""


class Core(Protocol):
    """A connection to PipeWire."""

    def load_component(
        self,
        _component: str,
        _kind: str,
        _args: GLib.Variant | None,
        _provides: str | None,
        _cancellable: object,
        _callback: Callable[..., None],
        _data: object,
        /,
    ) -> None:
        """Load a module, asynchronously (component, type, arguments, provides, cancellable, callback, data)."""

    def load_component_finish(self, _result: object, /) -> bool:
        """The outcome of ``load_component``."""

    def connect(self) -> bool:
        """Connect to PipeWire (this hides GObject's ``connect``: signals go through ``GObject.Object.connect``)."""


log = logging.getLogger(__name__)

MODULES = ("libwireplumber-module-default-nodes-api", "libwireplumber-module-mixer-api")
DEFAULTS, MIXER = "default-nodes-api", "mixer-api"
SINK = "Audio/Sink"
CUBIC = 1  # the mixer's "scale" property: 0 linear, 1 cubic (what wpctl and pulseaudio show)
NO_NODE = 0xFFFFFFFF  # SPA_ID_INVALID: there is no default output
RETRY_S = 2
PERCENT = 100


@functools.cache
def _init() -> None:
    """Set WirePlumber up, once per process: only PipeWire and its types (the rest would take over logging)."""
    _wp.init(_wp.InitFlags.PIPEWIRE | _wp.InitFlags.SPA_TYPES)


def _client_properties() -> object:
    """The connection's properties: no realtime module.

    PipeWire's client config loads libpipewire-module-rt, which sets the process's RLIMIT_RTTIME to 0 (RTKit's
    condition). Every program the bar starts inherits that limit, and the first one that asks for realtime
    scheduling (games, emulators, audio tools; Sway itself) is killed outright. Reading a volume needs no realtime.
    """
    properties = _wp.Properties.new_empty()
    properties.set("module.rt", "false")
    return properties


def state_of(volume: GLib.Variant | None) -> text.VolumeState | None:
    """The mixer's answer (``a{sv}`` with "volume" and "mute") as the bar shows it, or None without an answer."""
    values = volume.unpack() if volume is not None else {}
    level, mute = values.get("volume"), values.get("mute")
    if not isinstance(level, float):
        return None
    return text.VolumeState(round(level * PERCENT), muted=mute is True)


class Audio:
    """The default output, kept current; ``changed`` runs whenever ``state`` changes."""

    def __init__(self, changed: Callable[[], None]) -> None:
        """Connect to PipeWire and start following the default output."""
        _init()
        self.changed = changed
        self.state: text.VolumeState | None = None
        self.sink = NO_NODE
        self._core: Core | None = None
        self._defaults: Plugin | None = None
        self._mixer: Plugin | None = None
        self._retry = 0
        self._connect()

    def _connect(self) -> None:
        core: Core = _wp.Core.new(None, None, _client_properties())
        self._core, self._defaults, self._mixer = core, None, None
        loaded: list[str] = []

        def done(source: Core, result: object, name: str) -> None:
            try:
                source.load_component_finish(result)
            except GLib.Error as error:
                log.warning("audio: WirePlumber could not load %s: %s", name, error.message)
                return
            loaded.append(name)
            if len(loaded) == len(MODULES) and source is self._core:
                self._ready(source)

        for name in MODULES:
            core.load_component(name, "module", None, None, None, done, name)
        GObject.Object.connect(cast("GObject.Object", core), "disconnected", self._lost)  # a WpCore is a GObject
        if not core.connect():
            self._lost(core)

    def _ready(self, core: Core) -> None:
        defaults: Plugin | None = _wp.Plugin.find(core, DEFAULTS)
        mixer: Plugin | None = _wp.Plugin.find(core, MIXER)
        if defaults is None or mixer is None:
            log.warning("audio: WirePlumber's default-nodes or mixer plugin is missing")
            return
        mixer.set_property("scale", CUBIC)
        defaults.connect("changed", lambda *_: self.read())
        mixer.connect("changed", self._mixer_changed)
        self._defaults, self._mixer = defaults, mixer
        self.read()

    def _mixer_changed(self, _mixer: Plugin, node: int) -> None:
        if node == self.sink:  # the mixer reports every node; only the default output is shown
            self.read()

    def read(self) -> None:
        """Read the default output's volume (cheap: WirePlumber already holds it)."""
        if self._defaults is None or self._mixer is None:
            return
        sink = self._defaults.emit("get-default-node", SINK)
        self.sink = sink if isinstance(sink, int) else NO_NODE
        volume = None if self.sink == NO_NODE else self._mixer.emit("get-volume", self.sink)
        state = state_of(volume if isinstance(volume, GLib.Variant) else None)
        self._set(state)

    def _set(self, state: text.VolumeState | None) -> None:
        if state != self.state:
            self.state = state
            self.changed()

    def _lost(self, core: Core) -> None:
        if core is not self._core:
            return
        self._defaults = self._mixer = None
        self._set(None)
        if not self._retry:
            self._retry = GLib.timeout_add_seconds(RETRY_S, self._reconnect)

    def _reconnect(self) -> bool:
        self._retry = 0
        log.info("audio: connecting to PipeWire again")
        self._connect()
        return False

    def set_volume(self, percent: int) -> None:
        """Set the default output's volume (cubic scale, as shown)."""
        if self._mixer is not None and self.sink != NO_NODE:
            level = GLib.Variant("a{sv}", {"volume": GLib.Variant("d", max(0, percent) / PERCENT)})
            self._mixer.emit("set-volume", self.sink, level)

    def set_muted(self, *, muted: bool) -> None:
        """Mute or unmute the default output."""
        if self._mixer is not None and self.sink != NO_NODE:
            self._mixer.emit("set-volume", self.sink, GLib.Variant("a{sv}", {"mute": GLib.Variant("b", muted)}))
