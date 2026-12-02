"""Sound devices, their volumes and the defaults, through WirePlumber in this process (what ``wpctl`` itself uses).

No helper program runs: an object manager follows PipeWire's outputs and inputs, and WirePlumber's default-nodes and
mixer plugins say when a default or a volume changes; everything is read from them directly. Volumes are on the
cubic scale ``wpctl`` and Waybar's pulseaudio module show (100 % is the device's nominal level). When PipeWire goes
away (it restarts with an update), the connection is made again a moment later.

PipeWire reports a change a few milliseconds after it is made. A change asked for here counts as the device's level
until PipeWire reports it (``level``), so a relative change made sooner (a volume key held down) starts where the
previous one ends instead of from the level before it.
"""

import functools
import importlib
import logging
from collections.abc import Callable
from dataclasses import dataclass, replace
from typing import Any, Protocol, cast

import gi

gi.require_version("GLib", "2.0")
gi.require_version("GObject", "2.0")
gi.require_version("Wp", "0.5")
from gi.repository import GLib, GObject  # noqa: E402 - must follow gi.require_version


@dataclass(frozen=True)
class VolumeState:
    """The default output."""

    percent: int
    muted: bool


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

    def install_object_manager(self, _manager: object, /) -> None:
        """Start an object manager on this connection."""

    def connect(self) -> bool:
        """Connect to PipeWire (this hides GObject's ``connect``: signals go through ``GObject.Object.connect``)."""

    def disconnect(self) -> None:
        """Disconnect from PipeWire (this hides GObject's ``disconnect`` of a signal handler)."""

    def sync(self, _cancellable: object, _callback: Callable[..., None], _data: object, /) -> None:
        """A round trip: the callback runs once PipeWire has handled everything sent before it."""

    def sync_finish(self, _result: object, /) -> bool:
        """The outcome of ``sync``."""


log = logging.getLogger(__name__)

type Sent = Callable[[str | None], None]  # told None once PipeWire has a change, or why it may not

MODULES = ("libwireplumber-module-default-nodes-api", "libwireplumber-module-mixer-api")
DEFAULTS, MIXER = "default-nodes-api", "mixer-api"
SINK, SOURCE = "Audio/Sink", "Audio/Source"
CUBIC = 1  # the mixer's "scale" property: 0 linear, 1 cubic (what wpctl and pulseaudio show)
NO_NODE = 0xFFFFFFFF  # SPA_ID_INVALID: there is no such default
RETRY_S = 2
PERCENT = 100
# PipeWire keeps channel volumes as 32-bit floats: a volume it reports back is this close to the one that was set.
VOLUME_TOLERANCE = 1e-4


@dataclass(frozen=True)
class Level:
    """A device's volume on the cubic scale (1.0 = 100 %) and whether it is muted."""

    volume: float
    muted: bool

    def matches(self, other: Level) -> bool:
        """The same level, as PipeWire stores it."""
        return self.muted == other.muted and abs(self.volume - other.volume) < VOLUME_TOLERANCE


@dataclass(frozen=True)
class Device:
    """An output (``Audio/Sink``) or an input (``Audio/Source``) and its volume, as the audio flyout shows them."""

    id: int
    media_class: str
    name: str  # node.name: stable across restarts, what the default is remembered by
    description: str = ""
    nick: str = ""
    bus: str = ""
    codec: str = ""  # a Bluetooth output's codec (api.bluez5.codec)
    volume: VolumeState | None = None
    playing: bool = False  # running or idle (not suspended): what Waybar calls a running sink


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


def shown_sink(default: int, devices: list[Device]) -> int:
    """The output the bar shows, as Waybar chose it.

    The default while it plays (running or idle), else the first output that plays, else the default.
    """
    sinks = [d for d in devices if d.media_class == SINK]
    if any(d.id == default and d.playing for d in sinks):
        return default
    return next((d.id for d in sinks if d.playing), default)


def level_of(volume: GLib.Variant | None) -> Level | None:
    """The mixer's answer (``a{sv}`` with "volume" and "mute"), or None without an answer."""
    values = volume.unpack() if volume is not None else {}
    level, mute = values.get("volume"), values.get("mute")
    return Level(level, muted=mute is True) if isinstance(level, float) else None


def percent_of(volume: float) -> int:
    """A volume as ``wpctl get-volume`` prints it (two decimals), in percent."""
    return round(float(f"{volume:.2f}") * PERCENT)


def state_of(volume: GLib.Variant | None) -> VolumeState | None:
    """The mixer's answer (``a{sv}`` with "volume" and "mute") as the bar shows it, or None without an answer."""
    values = volume.unpack() if volume is not None else {}
    level, mute = values.get("volume"), values.get("mute")
    if not isinstance(level, float):
        return None
    return VolumeState(round(level * PERCENT), muted=mute is True)


def device_volume(volume: GLib.Variant | None) -> VolumeState | None:
    """The mixer's answer as ``wpctl get-volume`` prints it (two decimals), which the audio flyout showed."""
    level = level_of(volume)
    return VolumeState(percent_of(level.volume), muted=level.muted) if level is not None else None


class Audio:
    """The outputs, inputs, defaults and volumes, kept current; ``changed`` runs whenever any of them changes.

    ``state`` is the default output's volume (what the bar shows); ``devices`` and ``defaults`` are the rest.
    """

    def __init__(self, changed: Callable[[], None]) -> None:
        """Connect to PipeWire and start following the devices."""
        _init()
        self.listeners: list[Callable[[], None]] = [changed]  # the bar, and an open sound flyout
        self.state: VolumeState | None = None
        self.sink = NO_NODE
        self.devices: dict[int, Device] = {}
        self._followed: set[int] = set()  # nodes whose state changes are followed
        self.defaults: dict[str, int] = {SINK: NO_NODE, SOURCE: NO_NODE}
        self._core: Core | None = None
        self._nodes: Any = None  # the WpObjectManager following the devices
        self._defaults: Plugin | None = None
        self._mixer: Plugin | None = None
        self._retry = 0
        self._asked: dict[int, Level] = {}  # changes made here that PipeWire has not reported yet, by device
        # From the main loop, not here: listeners must never be called while their owner is still being built
        # (a bar started before PipeWire was told "no PipeWire" before it even had its Audio).
        self._first = GLib.idle_add(self._first_connect)

    def _first_connect(self) -> bool:
        self._first = 0
        self._connect()
        return False

    def close(self) -> None:
        """Stop following PipeWire: no connection, no reconnecting, no listener told anything more.

        The bar and the OSD keep theirs for their process's life; whatever ends one sooner must close it, or its
        retry keeps making connections every ``RETRY_S`` in whatever environment the process has by then.
        """
        for source in (self._first, self._retry):
            if source:
                GLib.source_remove(source)
        self._first = self._retry = 0
        self.listeners.clear()
        core, self._core = self._core, None  # its "disconnected" is then not ours (`_lost`): no retry
        self._defaults = self._mixer = self._nodes = None
        if core is not None:
            core.disconnect()

    def _connect(self) -> None:
        core: Core = _wp.Core.new(None, None, _client_properties())
        self._core, self._defaults, self._mixer = core, None, None
        # The plugins once connected: loading one waits for a connection, and holds its core until it has one. Asked
        # before a connection that never came, it kept every failed core (and its open files) of every retry.
        GObject.Object.connect(cast("GObject.Object", core), "connected", self._load_plugins)
        nodes = _wp.ObjectManager.new()
        interest = _wp.ObjectInterest.new_type(_wp.Node)
        interest.add_constraint(
            _wp.ConstraintType.PW_GLOBAL_PROPERTY,
            "media.class",
            _wp.ConstraintVerb.MATCHES,
            GLib.Variant("s", "Audio/S*"),
        )
        nodes.add_interest_full(interest)
        nodes.request_object_features(
            _wp.Node, _wp.ProxyFeatures.PROXY_FEATURE_BOUND | _wp.ProxyFeatures.PIPEWIRE_OBJECT_FEATURE_INFO
        )
        nodes.connect("objects-changed", lambda *_: self.read())
        self._nodes = nodes
        core.install_object_manager(nodes)
        GObject.Object.connect(cast("GObject.Object", core), "disconnected", self._lost)  # a WpCore is a GObject
        if not core.connect():
            self._lost(core)

    def _load_plugins(self, core: Core) -> None:
        if core is not self._core:
            return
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
        device = self.devices.get(node)
        if device is None or self._mixer is None:
            return
        answer = self._volume(node)
        reported, asked = level_of(answer), self._asked.get(node)
        landed = asked is not None and reported is not None and asked.matches(reported)
        if landed:
            del self._asked[node]
        volume = device_volume(answer)
        if volume != device.volume or landed:
            self.devices[node] = replace(device, volume=volume)
            self._publish()

    def _volume(self, node: int) -> GLib.Variant | None:
        answer = self._mixer.emit("get-volume", node) if self._mixer is not None else None
        return answer if isinstance(answer, GLib.Variant) else None

    def read(self) -> None:
        """Read the devices, their volumes and the defaults (cheap: WirePlumber already holds them)."""
        devices: dict[int, Device] = {}

        def add(node: object, *_data: object) -> None:
            device = self._device(node)
            if device is not None:
                devices[device.id] = device
                if device.id not in self._followed:  # a sink starting or stopping can change which one is shown
                    self._followed.add(device.id)
                    GObject.Object.connect(cast("GObject.Object", node), "state-changed", lambda *_: self.read())

        if self._nodes is not None:
            # foreach, not next(): next() hands Python an empty value at the end of the list, which PyGObject refuses.
            self._nodes.new_iterator().foreach(add, None)
        self.devices = devices
        self._asked = {node: level for node, level in self._asked.items() if node in devices}
        for kind in (SINK, SOURCE):
            answer = self._defaults.emit("get-default-node", kind) if self._defaults is not None else NO_NODE
            self.defaults[kind] = answer if isinstance(answer, int) else NO_NODE
        self._publish()

    def _device(self, node: object) -> Device | None:
        props = _wp.PipewireObject.get_properties(node)
        media_class = props.get("media.class") or ""
        if media_class not in {SINK, SOURCE}:  # Audio/Sink/Internal and the like are not devices to choose
            return None
        node_id = int(_wp.Proxy.get_bound_id(node))
        return Device(
            id=node_id,
            media_class=media_class,
            name=props.get("node.name") or "",
            description=props.get("node.description") or "",
            nick=props.get("node.nick") or "",
            bus=props.get("device.bus") or "",
            codec=props.get("api.bluez5.codec") or "",
            volume=device_volume(self._volume(node_id)),
            playing=_wp.Node.get_state(node)[0] in {_wp.NodeState.RUNNING, _wp.NodeState.IDLE},
        )

    def _publish(self) -> None:
        """Work out the bar's state and tell the listener (it is told on every change, the flyout needs them all)."""
        self.sink = shown_sink(self.defaults[SINK], list(self.devices.values()))
        sink = self.devices.get(self.sink)
        self.state = state_of(self._volume(self.sink)) if sink is not None else None
        for listener in list(self.listeners):
            listener()

    def default(self, media_class: str) -> Device | None:
        """The default output (``SINK``) or input (``SOURCE``)."""
        return self.devices.get(self.defaults.get(media_class, NO_NODE))

    def _lost(self, core: Core) -> None:
        if core is not self._core:
            return
        self._defaults = self._mixer = self._nodes = None
        self.devices = {}
        self._followed.clear()  # a new PipeWire numbers its nodes afresh
        self._asked = {}
        self.defaults = {SINK: NO_NODE, SOURCE: NO_NODE}
        self._publish()
        if not self._retry:
            self._retry = GLib.timeout_add_seconds(RETRY_S, self._reconnect)

    def _reconnect(self) -> bool:
        self._retry = 0
        log.info("audio: connecting to PipeWire again")
        self._connect()
        return False

    def level(self, device: int) -> Level | None:
        """A device's volume and mute, counting a change asked for here that PipeWire has not reported yet.

        The change counts until PipeWire reports that level, or the device or the connection goes.
        """
        if device not in self.devices:
            return None
        asked = self._asked.get(device)
        return asked if asked is not None else level_of(self._volume(device))

    def change(
        self,
        device: int,
        *,
        volume: float | None = None,
        muted: bool | None = None,
        sent: Sent | None = None,
    ) -> Level | None:
        """Set a device's volume (cubic scale, as shown) and/or mute it; returns the level asked for.

        None: there is no such device, or no connection to PipeWire, and nothing was changed. Only what differs is
        sent (a volume sets every channel to it, so an unchanged volume is left alone to keep the balance). ``sent``
        is told once PipeWire has received the change (None) or that the connection went first (why); a process
        that exits next waits for it.
        """
        current = self.level(device)
        if self._mixer is None or self._core is None or current is None:
            return None
        wanted = Level(
            max(0.0, volume) if volume is not None else current.volume, current.muted if muted is None else muted
        )
        values: dict[str, GLib.Variant] = {}
        if abs(wanted.volume - current.volume) >= VOLUME_TOLERANCE:
            values["volume"] = GLib.Variant("d", wanted.volume)
        if wanted.muted != current.muted:
            values["mute"] = GLib.Variant("b", wanted.muted)
        if values:
            self._asked[device] = wanted
            self._mixer.emit("set-volume", device, GLib.Variant("a{sv}", values))
        if sent is not None:
            self._core.sync(None, _synced, sent)
        return wanted

    def set_volume(self, device: int, percent: int) -> None:
        """Set a device's volume in percent (cubic scale, as shown)."""
        self.change(device, volume=max(0, percent) / PERCENT)

    def set_muted(self, device: int, *, muted: bool) -> None:
        """Mute or unmute a device."""
        self.change(device, muted=muted)

    def set_default(self, device: int) -> None:
        """Make a device the default output or input (remembered by name, as ``wpctl set-default`` does)."""
        chosen = self.devices.get(device)
        if self._defaults is not None and chosen is not None:
            self._defaults.emit("set-default-configured-node-name", chosen.media_class, chosen.name)


def _synced(core: Core, result: object, sent: Sent) -> None:
    try:
        core.sync_finish(result)
    except GLib.Error as error:  # the connection went: what was sent before it may not have arrived
        sent(error.message)
        return
    sent(None)
