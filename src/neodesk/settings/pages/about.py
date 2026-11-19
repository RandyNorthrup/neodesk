"""Settings, About page: what this computer is."""

from pathlib import Path

from neodesk.settings import controls as c
from neodesk.settings.backends import about
from neodesk.settings.context import Desktop

ROOT = Path("/")


class About:
    """Facts about the computer (only the device name can be changed)."""

    def __init__(self, desktop: Desktop, hostname: about.Hostname | None = None) -> None:
        """Bind the page."""
        self.desktop = desktop
        self.hostname = hostname or about.Hostname()

    def basic(self) -> list[c.Section]:
        """The facts."""
        return [
            c.Section(
                "Device",
                [
                    c.Text(
                        "Device name",
                        self.hostname.get,
                        self.hostname.set,
                        description="How this computer appears on networks (asks for the admin password)",
                    ),
                    c.Info("Model", about.model_name),
                    c.Info("Processor", about.cpu),
                    c.Info("Memory", about.memory),
                ],
            ),
            c.Section(
                "Software",
                [
                    c.Info("Operating system", about.os_name),
                    c.Info("Kernel", about.kernel),
                    c.Info("NeoDesk", about.version),
                ],
            ),
            c.Section(
                "Storage",
                [
                    c.Info("System", lambda: about.storage(ROOT)),
                    c.Info("Home", lambda: about.storage(self.desktop.dirs.home)),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("about", "About", "help-about-symbolic", self.basic)
