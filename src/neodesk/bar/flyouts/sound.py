"""The sound flyout of the volume item, recreated from desktop-menus' audio-menu.

  VOLUME   sliders for the current output and microphone; they apply as you drag
  OUTPUT   speakers, headphone jack, Bluetooth and USB outputs; choose one to make it the default
  INPUT    microphones; choose one to make it the default
  ACTIONS  mute or unmute the output and the microphone

The devices come from the bar's own PipeWire connection (``audio.Audio``) and changes go through it, so nothing is
started to open the flyout or to change a device; while it is open it follows the devices (a headset connecting, a
volume changed elsewhere).
"""

from collections.abc import Callable

from neodesk.bar import audio
from neodesk.bar.flyouts.frame import Action, Anchor, Column, Control, Item, Menu, MenuSpec, Section

NAME = "audio-menu"
TITLE, PLACEHOLDER = "Sound", "Search outputs & inputs"
T2_AUDIO = "pci-0000_01_00.3"  # the MacBook's own audio (Apple T2)
FRIENDLY = {  # T2 nodes whose PipeWire names are generic
    "HiFi__Speaker__sink": ("Speakers", "MacBook speakers"),
    "HiFi__Headphones__sink": ("Headphone jack", "MacBook headphone jack"),
    "HiFi__Mic__source": ("Microphone", "MacBook microphone"),
}
COLUMNS = [
    Column("type", dim=True),
    Column("name", name=True),
    Column("detail", dim=True),
    Column("volume", meter=True),
    Column("status", dim=True),
]
OUT_HEADERS = {"type": "Type", "name": "Output", "detail": "Detail", "volume": "Volume", "status": ""}
IN_HEADERS = {"type": "Type", "name": "Input", "detail": "Detail", "volume": "Level", "status": ""}


def describe(device: audio.Device) -> tuple[str, str, str]:
    """(type, name, detail) for a device, in plain words."""
    name = device.name
    sink = device.media_class == audio.SINK
    for marker, (kind, label) in FRIENDLY.items():
        if T2_AUDIO in name and marker in name:
            return kind, label, ""
    if name.startswith("bluez_"):
        if sink:
            return "Bluetooth", device.description or "Bluetooth", device.codec.upper()
        return "Bluetooth", device.description or "Bluetooth", "Lowers sound quality"
    if device.bus == "usb" or ".usb-" in name:
        return "USB", device.nick or device.description or "USB audio", ""
    if "hdmi" in name.lower():
        return "HDMI", device.description or "HDMI", ""
    return ("Output" if sink else "Input"), device.description or name, ""


def _level(device: audio.Device) -> tuple[int, bool]:
    return (device.volume.percent, device.volume.muted) if device.volume is not None else (0, False)


def build(output: audio.Audio) -> tuple[list[Section], list[Control]]:
    """The flyout's sections and sliders for the devices as they are now."""
    devices = list(output.devices.values())
    outputs = [d for d in devices if d.media_class == audio.SINK]
    inputs = [d for d in devices if d.media_class == audio.SOURCE]
    out_default, in_default = output.default(audio.SINK), output.default(audio.SOURCE)

    def chooser(device: audio.Device) -> Action:
        return lambda: output.set_default(device.id)

    def section(
        title: str, headers: dict[str, str], group: list[audio.Device], default: audio.Device | None, empty: str
    ) -> Section:
        part = Section(title, headers)
        default_name = default.name if default is not None else None
        for device in sorted(group, key=lambda d: (d.name != default_name, describe(d)[1].lower())):
            kind, label, detail = describe(device)
            percent, muted = _level(device)
            cells = {
                "type": kind,
                "name": label,
                "detail": detail,
                "volume": f"{percent}%",
                "status": "Muted" if muted else "",
            }
            part.items.append(
                Item(cells, chooser(device), device.name == default_name, {"volume": percent}, key=device.name)
            )
        if not group:
            part.headers = None
            part.items.append(Item({"label": empty}))
        return part

    sections = [
        section("OUTPUT", OUT_HEADERS, outputs, out_default, "No outputs found"),
        section("INPUT", IN_HEADERS, inputs, in_default, "No microphones found"),
    ]
    actions, controls = Section("ACTIONS"), []
    for default, noun in ((out_default, "output"), (in_default, "microphone")):
        if default is None:
            continue
        percent, muted = _level(default)
        actions.items.append(
            Item(
                {"label": f"{'Unmute' if muted else 'Mute'} {noun}"},
                _muter(output, default.id, mute=not muted),
                key=f"mute-{noun}",
            )
        )
        controls.append(
            Control("Output" if noun == "output" else "Microphone", percent, _volume_setter(output, default.id))
        )
    sections.append(actions)
    return sections, controls


def _muter(output: audio.Audio, device: int, *, mute: bool) -> Action:
    return lambda: output.set_muted(device, muted=mute)


def _volume_setter(output: audio.Audio, device: int) -> Callable[[int], object]:
    return lambda percent: output.set_volume(device, percent)


class SoundFlyout:
    """The sound flyout, following the devices while it is open."""

    def __init__(self, output: audio.Audio, anchor: Anchor | None) -> None:
        """The flyout for ``output``'s devices, hanging from ``anchor``."""
        self.output = output
        sections, controls = build(output)
        spec = MenuSpec(TITLE, PLACEHOLDER, COLUMNS, sections, controls=controls, controls_title="VOLUME")
        self.menu = Menu(NAME, anchor, spec)
        self.menu.flyout.on_close = self._closed

    def open(self) -> None:
        """Show it, and start following the devices."""
        self.output.listeners.append(self._changed)
        self.menu.open()

    def _changed(self) -> None:
        sections, controls = build(self.output)
        self.menu.update(sections, [control.value for control in controls])

    def _closed(self, action: Action | None) -> None:
        if self._changed in self.output.listeners:
            self.output.listeners.remove(self._changed)
        if action is not None:
            action()
