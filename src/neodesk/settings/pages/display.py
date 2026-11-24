"""Settings, Display page: resolution, scale, brightness, night light; refresh, layout, rotation, mirroring, VRR.

Every monitor change is applied at once and must be kept within REVERT_S seconds, or it is undone: a mode the
screen cannot show must never leave the user stuck.
"""

import dataclasses
from collections.abc import Callable

from gi.repository import GLib

from neodesk.compositor.base import Monitor
from neodesk.compositor.hyprland_settings import LuaValue
from neodesk.settings import controls as c
from neodesk.settings.backends import display as dsp
from neodesk.ui import prompt

KELVIN_STEP = 100
MS_PER_S = 1000


def resolutions(monitor: Monitor) -> list[tuple[str, str]]:
    """Distinct sizes, largest first (each at its fastest refresh rate)."""
    best: dict[tuple[int, int], float] = {}
    for mode in monitor.available_modes:
        best[mode.width, mode.height] = max(best.get((mode.width, mode.height), 0), mode.refresh_hz)
    ordered = sorted(best.items(), key=lambda item: (-item[0][0] * item[0][1], -item[0][0]))
    return [(dsp.mode_text(w, h, hz), f"{w} x {h}") for (w, h), hz in ordered]


def resolution(monitor: Monitor) -> str:
    """The Resolution option matching the current size."""
    size = (monitor.mode.width, monitor.mode.height)
    return next((value for value, _ in resolutions(monitor) if value.startswith(f"{size[0]}x{size[1]}@")), "")


def rates(monitor: Monitor) -> list[tuple[str, str]]:
    """Refresh rates offered at the current size."""
    found = sorted(
        {
            m.refresh_hz
            for m in monitor.available_modes
            if (m.width, m.height) == (monitor.mode.width, monitor.mode.height)
        },
        reverse=True,
    )
    return [(dsp.mode_text(monitor.mode.width, monitor.mode.height, hz), f"{hz:.2f} Hz") for hz in found]


class DisplayPage:
    """The page's settings, its backends and the keep-or-revert question."""

    def __init__(
        self,
        display: dsp.Display,
        sunset: dsp.Sunset,
        ask: Callable[[prompt.Question], None],
        withdraw: Callable[[prompt.Question], None],
    ) -> None:
        """``ask``/``withdraw`` show and drop the keep-or-revert question."""
        self.display, self.sunset, self.ask, self.withdraw = display, sunset, ask, withdraw
        self.selected = ""
        self.pending: dsp.Change | None = None
        self.question: prompt.Question | None = None
        self.timer: int | None = None

    def screen(self) -> Monitor:
        """The output being changed (the first one until another is chosen)."""
        monitors = self.display.monitors()
        if not monitors:
            msg = "no screen is connected"
            raise c.SettingError(msg)
        return next((m for m in monitors if m.name == self.selected), monitors[0])

    def select(self, name: str) -> None:
        """Change another output."""
        self.selected = name

    # Keep or revert -------------------------------------------------------------------------------------------

    def change(self, **fields: LuaValue) -> None:
        """Apply a change to the chosen output, then ask whether to keep it."""
        change = self.display.change(self.screen().name, **fields)
        if self.pending is not None and self.pending.output == change.output:
            change = self.pending  # keep the last known-good settings as what a revert goes back to
        self._close_question()
        self.pending = change
        self.question = prompt.Question(
            "Keep these display settings?",
            f"They are undone in {dsp.REVERT_S} seconds unless you keep them.",
            confirm_label="Keep",
            on_answer=self._answered,
        )
        self.timer = GLib.timeout_add(round(dsp.REVERT_S * MS_PER_S), self._expired)
        self.ask(self.question)

    def _close_question(self) -> None:
        if self.timer is not None:
            GLib.source_remove(self.timer)
            self.timer = None
        if self.question is not None:
            self.withdraw(self.question)
            self.question = None

    def _answered(self, answer: prompt.Answer | None) -> None:
        self.question = None
        if self.timer is not None:
            GLib.source_remove(self.timer)
            self.timer = None
        if answer is None:
            self._revert()
        self.pending = None

    def _expired(self) -> bool:
        self.timer = None
        self._close_question()
        self._revert()
        self.pending = None
        return False

    def _revert(self) -> None:
        if self.pending is not None:
            self.display.revert(self.pending)

    # Night light ----------------------------------------------------------------------------------------------

    def night(self, change: Callable[[dsp.NightLight], dsp.NightLight]) -> None:
        """Change part of the night light settings."""
        self.sunset.write(change(self.sunset.read()))

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Screen",
                [
                    c.Choice(
                        "Screen",
                        lambda: [(m.name, m.description or m.name) for m in self.display.monitors()],
                        lambda: self.screen().name,
                        self.select,
                        "Which screen the settings below change",
                    ),
                    c.Choice(
                        "Resolution",
                        lambda: resolutions(self.screen()),
                        lambda: resolution(self.screen()),
                        lambda v: self.change(mode=v),
                    ),
                    c.Choice(
                        "Scale",
                        lambda: [(f"{s:g}", f"{s * 100:g} %") for s in dsp.SCALES],
                        lambda: f"{self.screen().scale:g}",
                        lambda v: self.change(scale=float(v)),
                    ),
                    c.Slider(
                        "Brightness",
                        1,
                        100,
                        1,
                        lambda: self.display.brightness() or 100,
                        self.display.set_brightness,
                        unit=" %",
                        # under "the screen the settings below change": only for the screen whose light it is
                        shown=lambda: self.display.backlit_screen() == self.screen().name,
                    ),
                ],
            ),
            c.Section(
                "Night light",
                [
                    c.Toggle(
                        "Night light",
                        lambda: self.sunset.read().enabled,
                        lambda v: self.night(lambda n: dataclasses.replace(n, enabled=v)),
                        "Warmer colours in the evening",
                    ),
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "Screen",
                [
                    c.Choice(
                        "Refresh rate",
                        lambda: rates(self.screen()),
                        lambda: dsp.mode_text(
                            self.screen().mode.width, self.screen().mode.height, self.screen().mode.refresh_hz
                        ),
                        lambda v: self.change(mode=v),
                    ),
                    c.Arrangement(
                        "Arrangement",
                        self.arrangement,
                        self.move,
                        "Drag the screens to match where they stand on your desk",
                    ),
                    c.Choice(
                        "Rotation",
                        lambda: [(str(k), v) for k, v in dsp.TRANSFORMS.items()],
                        lambda: str(self.screen().transform),
                        lambda v: self.change(transform=int(v)),
                    ),
                    c.Choice(
                        "Mirror",
                        self.mirror_options,
                        lambda: self.screen().mirror_of or "",
                        lambda v: self.change(mirror=v),
                    ),
                    c.Toggle(
                        "Variable refresh rate",
                        lambda: self.screen().vrr,
                        lambda v: self.change(vrr=1 if v else 0),
                        "Smoother games and video on screens that support it",
                    ),
                    c.Toggle(
                        "Use this screen",
                        lambda: self.screen().enabled,
                        lambda v: self.change(**({} if v else {"disabled": True})),
                    ),
                ],
            ),
            c.Section(
                "Night light",
                [
                    c.Text(
                        "Starts at",
                        lambda: self.sunset.read().start,
                        lambda v: self.night(lambda n: dataclasses.replace(n, start=v.strip())),
                        placeholder="20:00",
                    ),
                    c.Text(
                        "Ends at",
                        lambda: self.sunset.read().end,
                        lambda v: self.night(lambda n: dataclasses.replace(n, end=v.strip())),
                        placeholder="07:00",
                    ),
                    c.Slider(
                        "Colour temperature",
                        dsp.MIN_KELVIN,
                        dsp.MAX_KELVIN,
                        KELVIN_STEP,
                        lambda: self.sunset.read().temperature,
                        lambda v: self.night(lambda n: dataclasses.replace(n, temperature=int(v))),
                        unit=" K",
                        description="Lower is warmer",
                    ),
                ],
            ),
        ]

    def mirror_options(self) -> list[tuple[str, str]]:
        """Show its own picture, or copy another screen."""
        name = self.screen().name
        return [
            ("", "Off"),
            *(
                (m.name, f"Copy {m.description or m.name}")
                for m in self.display.monitors()
                if m.name != name and m.enabled
            ),
        ]

    def arrangement(self) -> list[c.Screen]:
        """Enabled screens in logical pixels."""
        return [c.Screen(m.name, m.x, m.y, *m.logical_size) for m in self.display.monitors() if m.enabled]

    def move(self, name: str, x: int, y: int) -> None:
        """Place a screen (from the arrangement)."""
        self.select(name)
        self.change(position=f"{x}x{y}")

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("display", "Display", "video-display-symbolic", self.basic, self.advanced)
