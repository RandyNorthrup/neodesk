"""Settings, Bluetooth page: on/off, devices (pair, connect, disconnect, forget), battery; visibility, name, trust."""

from neodesk.settings import controls as c
from neodesk.settings.backends import bluetooth as bt
from neodesk.settings.pages.sound import SoundPage

SERVICE_MISSING = "Bluetooth is not available (systemctl start bluetooth)"


class BluetoothPage:
    """The page's settings and their backend."""

    def __init__(self, backend: bt.Bluetooth | None, audio: SoundPage | None = None) -> None:
        """Bind the page; ``audio`` (the Sound page) supplies the audio quality of connected headphones."""
        self.backend = backend
        self.audio = audio

    def device_rows(self) -> list[c.Row]:
        """Paired and nearby devices with what can be done with each."""
        rows = []
        for device in self.service.devices():
            battery = f" · battery {device.battery}%" if device.battery is not None else ""
            if device.connected:
                detail = f"Connected{battery}"
                actions = [
                    c.RowAction("Disconnect", c.ignoring_text(self.service.disconnect, device.path)),
                    c.RowAction("Forget", c.ignoring_text(self.service.forget, device.path), destructive=True),
                ]
            elif device.paired:
                detail = f"Paired{battery}"
                actions = [
                    c.RowAction("Connect", c.ignoring_text(self.service.connect, device.path)),
                    c.RowAction("Forget", c.ignoring_text(self.service.forget, device.path), destructive=True),
                ]
            else:
                detail, actions = "Nearby", [c.RowAction("Pair", c.ignoring_text(self.service.pair, device.path))]
            rows.append(c.Row(device.name, detail, actions, f"{device.icon}-symbolic"))
        return rows

    def trust_rows(self) -> list[c.Row]:
        """Paired devices and whether they reconnect on their own."""
        return [
            c.Row(
                d.name,
                "Connects automatically" if d.trusted else "Asks first",
                [
                    c.RowAction(
                        "Don't trust" if d.trusted else "Trust",
                        c.ignoring_text(_set_trust, self.service, d.path, not d.trusted),
                    )
                ],
            )
            for d in self.service.devices()
            if d.paired
        ]

    def audio_controls(self) -> list[c.Control]:
        """Profile (codec or headset mode) of each connected Bluetooth audio device."""
        return self.audio.profile_controls(bluetooth=True) if self.audio is not None else []

    def toggle_scan(self) -> str:
        """Start or stop looking for devices."""
        scanning = self.service.scanning()
        self.service.scan(not scanning)
        return "Stopped looking" if scanning else "Looking for devices… put the device in pairing mode"

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Bluetooth",
                [
                    c.Toggle("Bluetooth", self.service.powered, self.service.set_powered),
                    c.Rows("Devices", self.device_rows, "No devices; look for devices below"),
                    c.Action("Look for devices", self.toggle_scan, "Press again to stop"),
                ],
            )
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "This computer",
                [
                    c.Toggle("Visible to other devices", self.service.discoverable, self.service.set_discoverable),
                    c.Text("Bluetooth name", self.service.name, self.service.set_name),
                ],
            ),
            c.Section(
                "Audio",
                [
                    c.Group(
                        "Audio quality",
                        self.audio_controls,
                        "Connect headphones or a speaker to choose its codec or headset mode",
                        "Higher quality codecs, or headset mode to use the device's microphone",
                    )
                ],
            ),
            c.Section(
                "Trust",
                [
                    c.Rows(
                        "Paired devices",
                        self.trust_rows,
                        "No paired devices",
                        "Trusted devices connect without asking and reconnect on their own",
                    )
                ],
            ),
        ]

    @property
    def service(self) -> bt.Bluetooth:
        """The backend (the page only uses it when it exists)."""
        if self.backend is None:
            raise c.SettingError(SERVICE_MISSING)
        return self.backend

    def unavailable(self) -> list[c.Section]:
        """What the page shows when the service is not running."""
        return [c.Section("Not available", [c.Info("Status", lambda: SERVICE_MISSING)])]

    def spec(self) -> c.PageSpec:
        """The page (a notice when Bluetooth is not available)."""
        icon = "bluetooth-symbolic"
        if self.backend is None:
            return c.PageSpec("bluetooth", "Bluetooth", icon, self.unavailable)
        return c.PageSpec("bluetooth", "Bluetooth", icon, self.basic, self.advanced)


def _set_trust(backend: bt.Bluetooth, path: str, on: bool) -> str:  # noqa: FBT001
    backend.set_trusted(path, on)
    return "Trusted" if on else "No longer trusted"
