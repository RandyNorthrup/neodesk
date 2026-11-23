"""Settings, Sound page: output and input devices, volume, mute, input level; apps, balance, profiles, priority."""

import time
from collections import Counter
from collections.abc import Sequence

from neodesk.settings import controls as c
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends.interface import Interface

SNAPSHOT_TTL_S = 0.25  # one pw-dump serves every control of a refresh
PERCENT = 100
BALANCE_RANGE = 100
SOUND_SCHEMA = "org.gnome.desktop.sound"


def app_labels(streams: list[snd.Stream]) -> list[str]:
    """One label per stream; apps with several streams are numbered."""
    totals = Counter(s.app for s in streams)
    seen: Counter[str] = Counter()
    labels = []
    for stream in streams:
        seen[stream.app] += 1
        labels.append(f"{stream.app} {seen[stream.app]}" if totals[stream.app] > 1 else stream.app)
    return labels


class SoundPage:
    """The page's settings and their backends."""

    def __init__(self, backend: snd.Sound, alerts: Interface, meter: snd.Meter | None = None) -> None:
        """``alerts`` is org.gnome.desktop.sound; ``meter`` reads the input level."""
        self.sound, self.alerts = backend, alerts
        self.meter = meter or snd.Meter()
        self._snapshot: snd.Snapshot | None = None
        self._read_at = 0.0

    def state(self) -> snd.Snapshot:
        """The current PipeWire state (one read per refresh)."""
        now = time.monotonic()
        if self._snapshot is None or now - self._read_at > SNAPSHOT_TTL_S:
            self._snapshot, self._read_at = self.sound.snapshot(), now
        return self._snapshot

    def _changed(self) -> None:
        self._snapshot = None

    def devices(self, kind: str) -> list[snd.Device]:
        """Outputs or inputs, the default first."""
        return sorted(
            (d for d in self.state().devices if d.kind == kind), key=lambda d: (not d.default, d.description.lower())
        )

    def current(self, kind: str) -> snd.Device:
        """The default output or input."""
        devices = self.devices(kind)
        if not devices:
            msg = "no output device" if kind == snd.OUTPUT else "no input device"
            raise c.SettingError(msg)
        return devices[0]

    def _device_volume(self, kind: str) -> float:
        devices = self.devices(kind)
        return round(devices[0].volume * PERCENT) if devices else 0

    def set_default(self, device_id: str) -> None:
        """Use another device."""
        self.sound.set_default(int(device_id))
        self._changed()

    def set_volume(self, node_id: int, percent: float) -> None:
        """Change a volume."""
        self.sound.set_volume(node_id, percent / PERCENT)
        self._changed()

    def set_mute(self, node_id: int, muted: bool) -> None:  # noqa: FBT001 - a switch
        """Mute or unmute."""
        self.sound.set_mute(node_id, muted)
        self._changed()

    def set_balance(self, value: float) -> None:
        """Balance of the default output."""
        self.sound.set_balance(self.current(snd.OUTPUT), value / BALANCE_RANGE)
        self._changed()

    def start_meter(self) -> None:
        """Listen to the default input while the page is on screen."""
        try:
            devices = self.devices(snd.INPUT)
        except c.SettingError:
            return  # PipeWire cannot be read: nothing to listen to (the page's reading says why); opening went on
        self.meter.start(devices[0].name if devices else "")

    def device_section(self, kind: str) -> c.Section:
        """Device, volume and mute for outputs or inputs."""
        word = "Output" if kind == snd.OUTPUT else "Input"
        controls: list[c.Control] = [
            c.Choice(
                f"{word} device",
                lambda: [(str(d.id), d.description) for d in self.devices(kind)],
                lambda: str(self.current(kind).id) if self.devices(kind) else "",
                self.set_default,
            ),
            c.Slider(
                f"{word} volume",
                0,
                snd.MAX_VOLUME * PERCENT,
                1,
                lambda: self._device_volume(kind),
                lambda v: self.set_volume(self.current(kind).id, v),
                unit=" %",
            ),
            c.Toggle(
                f"Mute {word.lower()}",
                lambda: bool(self.devices(kind)) and self.current(kind).muted,
                lambda v: self.set_mute(self.current(kind).id, v),
            ),
        ]
        if kind == snd.INPUT:
            controls.append(
                c.Meter(
                    "Input level",
                    lambda: self.meter.level,
                    self.start_meter,
                    self.meter.stop,
                    "Speak to check the microphone",
                )
            )
        return c.Section(word, controls)

    def app_controls(self) -> list[c.Control]:
        """A volume slider and a mute switch per app playing sound."""
        streams = list(self.state().streams)
        found: list[c.Control] = []
        for stream, label in zip(streams, app_labels(streams), strict=True):
            found += self._app(stream, label)
        return found

    def _app(self, stream: snd.Stream, label: str) -> list[c.Control]:
        def current() -> snd.Stream:  # re-read, so a refresh shows changes made elsewhere
            return next((s for s in self.state().streams if s.id == stream.id), stream)

        return [
            c.Slider(
                label,
                0,
                snd.MAX_VOLUME * PERCENT,
                1,
                lambda: round(current().volume * PERCENT),
                lambda v: self.set_volume(stream.id, v),
                unit=" %",
            ),
            c.Toggle(f"Mute {label}", lambda: current().muted, lambda v: self.set_mute(stream.id, v)),
        ]

    def profile_controls(self, *, bluetooth: bool | None = None) -> list[c.Control]:
        """A profile choice per card with more than one usable profile (only Bluetooth ones, or none of them)."""
        return [
            self._profile(card)
            for card in self.state().cards
            if sum(p.available for p in card.profiles) > 1 and bluetooth in {None, card.bluetooth}
        ]

    def _profile(self, card: snd.Card) -> c.Control:
        def current() -> snd.Card:
            return next((k for k in self.state().cards if k.id == card.id), card)

        return c.Choice(
            f"{card.description} profile",
            lambda: [(str(p.index), p.description) for p in current().profiles if p.available],
            lambda: str(current().active),
            lambda v: self.set_profile(card.id, v),
        )

    def set_profile(self, card_id: int, index: str) -> None:
        """Switch a card's profile."""
        self.sound.set_profile(card_id, int(index))
        self._changed()

    def priority(self) -> list[str]:
        """Saved preference order, then devices not ordered yet."""
        names = self.sound.priority()
        present = [d.name for d in self.state().devices if d.kind == snd.OUTPUT and d.name not in names]
        return [*names, *present]

    def describe(self, name: str) -> str:
        """A device name for people."""
        return next((d.description for d in self.state().devices if d.name == name), f"{name} (not connected)")

    def set_priority(self, names: Sequence[str]) -> None:
        """Save the preference order."""
        self.sound.set_priority(names)
        self._changed()

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [self.device_section(snd.OUTPUT), self.device_section(snd.INPUT)]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section("Apps", [c.Group("App volumes", self.app_controls, "No app is playing sound")]),
            c.Section(
                "Output",
                [
                    c.Slider(
                        "Balance",
                        -BALANCE_RANGE,
                        BALANCE_RANGE,
                        1,
                        lambda: (
                            round(self.current(snd.OUTPUT).balance * BALANCE_RANGE) if self.devices(snd.OUTPUT) else 0
                        ),
                        self.set_balance,
                        description="Left (-100) to right (100)",
                    ),
                ],
            ),
            c.Section(
                "Profiles",
                [c.Group("Device profiles", lambda: self.profile_controls(bluetooth=False), "No device has a choice")],
            ),
            c.Section(
                "Device priority",
                [
                    c.Items(
                        "Preferred outputs",
                        self.priority,
                        self.set_priority,
                        describe=self.describe,
                        reorderable=True,
                        description="The first connected one becomes the default (sound restarts briefly)",
                    ),
                ],
            ),
            c.Section(
                "Alert sounds",
                [
                    c.Toggle(
                        "Alert sounds",
                        lambda: self.alerts.get_bool("event-sounds"),
                        lambda v: self.alerts.set_bool("event-sounds", v),
                    ),
                    c.Toggle(
                        "Sounds for input feedback",
                        lambda: self.alerts.get_bool("input-feedback-sounds"),
                        lambda v: self.alerts.set_bool("input-feedback-sounds", v),
                    ),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("sound", "Sound", "audio-volume-high-symbolic", self.basic, self.advanced)
