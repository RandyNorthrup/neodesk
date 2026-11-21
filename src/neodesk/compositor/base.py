"""What NeoDesk needs from a compositor, independent of which one runs."""

import abc
from dataclasses import dataclass


class CompositorError(RuntimeError):
    """The compositor is not running, refused a request or answered something unexpected."""


@dataclass(frozen=True)
class Mode:
    """A video mode."""

    width: int
    height: int
    refresh_hz: float


@dataclass(frozen=True)
class Monitor:
    """One output as the compositor reports it."""

    name: str
    description: str
    mode: Mode
    available_modes: tuple[Mode, ...]
    x: int
    y: int
    scale: float
    transform: int  # 0-7, wl_output transform
    focused: bool
    enabled: bool
    vrr: bool
    mirror_of: str | None

    @property
    def logical_size(self) -> tuple[int, int]:
        """Size in logical pixels (after scale and rotation)."""
        width, height = round(self.mode.width / self.scale), round(self.mode.height / self.scale)
        return (height, width) if self.transform % 2 else (width, height)


class Backend(abc.ABC):
    """Compositor operations used by the dock, overlays and Settings."""

    @abc.abstractmethod
    def monitors(self) -> list[Monitor]:
        """Every output, enabled or not."""

    @abc.abstractmethod
    def exit_session(self) -> None:
        """End the graphical session (the compositor quits); CompositorError when it refuses."""

    def focused_monitor(self) -> Monitor:
        """The output with keyboard focus (the first enabled one if none reports focus)."""
        enabled = [m for m in self.monitors() if m.enabled]
        if not enabled:
            msg = "the compositor reports no enabled output"
            raise CompositorError(msg)
        return next((m for m in enabled if m.focused), enabled[0])
