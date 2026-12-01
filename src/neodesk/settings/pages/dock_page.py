"""Settings, Dock page: pinned apps, the wake key and approach; wake distance, sizes, spacing, speed, monitor."""

import time
from collections.abc import Callable, Sequence

from neodesk import config, desktop_entries
from neodesk.compositor.base import Backend, CompositorError
from neodesk.compositor.hyprland_settings import Bind
from neodesk.compositor.hyprland_settings import Store as HyprStore
from neodesk.dock import layout, pins
from neodesk.settings import controls as c
from neodesk.settings.context import Desktop

APPS_TTL_S = 5.0
WAKE_BIND = Bind("SUPER + SUPER_L", "neodesk dock toggle", release=True)
WAKE_COMMANDS = ("neodesk dock wake", WAKE_BIND.command)  # earlier versions bound the tap to only wake the orb


def apply_wake_key(hypr: HyprStore, key: str) -> bool:
    """Make Hyprland's key bindings match the ``[dock] wake_key`` setting; returns whether they changed.

    The setting is the source of truth: the warm host calls this when it starts (so the default "super-tap"
    works without ever opening Settings), and Settings calls it when the setting changes. Hyprland reloads its
    configuration when the bindings change, so the tap works at once.
    """
    others = [b for b in hypr.settings.binds if b.command not in WAKE_COMMANDS]
    wanted = [*others, WAKE_BIND] if key == "super-tap" else others
    if wanted == hypr.settings.binds:
        return False
    hypr.set_binds(wanted)
    hypr.reload()
    return True


class DockPage:
    """The page's settings and their backends."""

    def __init__(
        self,
        desktop: Desktop,
        hypr: HyprStore | None,
        compositor: Backend | None,
        installed: Callable[[], Sequence[desktop_entries.App]] = desktop_entries.installed,
    ) -> None:
        """Bind the page to its backends."""
        self.desktop, self.hypr, self.compositor, self._installed = desktop, hypr, compositor, installed
        self._apps: Sequence[desktop_entries.App] = ()
        self._apps_read = -APPS_TTL_S

    def installed(self) -> Sequence[desktop_entries.App]:
        """Installed apps, read at most every APPS_TTL_S (one refresh describes every pin)."""
        now = time.monotonic()
        if now - self._apps_read >= APPS_TTL_S:
            self._apps, self._apps_read = self._installed(), now
        return self._apps

    def dock(self) -> config.DockConfig:
        """The [dock] settings."""
        return self.desktop.load().dock

    def describe(self, entry: str) -> str:
        """A pin as the user sees it."""
        resolved = pins.resolve([entry], self.installed())
        name = resolved[0].name if resolved else "not installed"
        return f"{name} (default {entry[1:].replace('-', ' ')})" if entry.startswith("@") else name

    def set_pins(self, entries: Sequence[str]) -> None:
        """Save the pin list (at most MAX_PINS)."""
        if len(entries) > layout.MAX_PINS:
            msg = f"at most {layout.MAX_PINS} apps fit on the dock"
            raise c.SettingError(msg)
        self.desktop.set_config("dock", "pinned", tuple(entries))

    def pin_choices(self) -> list[tuple[str, str]]:
        """Installed apps that are not pinned yet."""
        pinned = self.dock().pinned
        apps = self.installed()
        return [("", "—")] + [(a.id, a.name) for a in apps if not pins.is_pinned(pinned, a.id, apps)]

    def add_pin(self, app_id: str) -> None:
        """Pin one more app."""
        if app_id:
            self.set_pins(pins.pin(self.dock().pinned, app_id, self.installed()))

    def set_wake_key(self, key: str) -> None:
        """Bind (or unbind) the dock key in the compositor."""
        if self.hypr is None:
            msg = "the wake key needs Hyprland"
            raise c.SettingError(msg)
        try:
            apply_wake_key(self.hypr, key)
        except CompositorError as err:
            raise c.SettingError(str(err)) from err
        self.desktop.set_config("dock", "wake_key", key)

    def monitors(self) -> list[tuple[str, str]]:
        """Outputs the dock can be on."""
        names = [("", "Chosen by the compositor")]
        if self.compositor is not None:
            try:
                names += [(m.name, f"{m.name} — {m.description}") for m in self.compositor.monitors() if m.enabled]
            except CompositorError:
                return names
        return names

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Pinned apps",
                [
                    c.Items(
                        "Pinned apps, left to right",
                        lambda: self.dock().pinned,
                        self.set_pins,
                        describe=self.describe,
                        reorderable=True,
                    ),
                    c.Choice("Pin an app", self.pin_choices, lambda: "", self.add_pin),
                ],
            ),
            c.Section(
                "Magnification",
                [
                    c.Toggle(
                        "Magnify on hover",
                        lambda: self.dock().magnify,
                        self.desktop.setter("dock", "magnify"),
                        "The tile under the pointer grows while the dock is open, its neighbours a little less",
                    ),
                    c.Slider(
                        "Size",
                        1.0,
                        2.0,
                        0.1,
                        lambda: self.dock().magnification,
                        lambda v: self.desktop.set_config("dock", "magnification", float(v)),
                        unit="x",
                        description="How much the tile under the pointer grows",
                    ),
                ],
            ),
            c.Section(
                "Waking the orb",
                [
                    c.Choice(
                        "Wake key",
                        lambda: [("super-tap", "Tap Super"), ("none", "None")],
                        lambda: self.dock().wake_key,
                        self.set_wake_key,
                        "Tapping Super alone opens the dock; Super used in a shortcut does not",
                    ),
                    c.Toggle(
                        "Wake when the pointer comes near",
                        lambda: self.dock().wake_on_approach,
                        self.desktop.setter("dock", "wake_on_approach"),
                    ),
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "Orb and burst",
                [
                    c.Slider(
                        "Wake distance",
                        40,
                        400,
                        10,
                        lambda: self.dock().wake_distance,
                        lambda v: self.desktop.set_config("dock", "wake_distance", int(v)),
                        unit=" px",
                    ),
                    c.Slider(
                        "Orb size",
                        48,
                        128,
                        4,
                        lambda: self.dock().orb_size,
                        lambda v: self.desktop.set_config("dock", "orb_size", int(v)),
                        unit=" px",
                    ),
                    c.Slider(
                        "Tile size",
                        40,
                        72,
                        2,
                        lambda: self.dock().tile_size,
                        lambda v: self.desktop.set_config("dock", "tile_size", int(v)),
                        unit=" px",
                        description="Glass, icon and badge together; with many apps the tiles still shrink to fit",
                    ),
                    c.Slider(
                        "Arc spacing",
                        0.6,
                        1.6,
                        0.1,
                        lambda: self.dock().arc_spacing,
                        lambda v: self.desktop.set_config("dock", "arc_spacing", float(v)),
                        unit="x",
                    ),
                    c.Slider(
                        "Animation speed",
                        0.25,
                        4.0,
                        0.25,
                        lambda: self.dock().animation_speed,
                        lambda v: self.desktop.set_config("dock", "animation_speed", float(v)),
                        unit="x",
                    ),
                ],
            ),
            c.Section(
                "Placement",
                [
                    c.Choice(
                        "Monitor", self.monitors, lambda: self.dock().monitor, self.desktop.setter("dock", "monitor")
                    ),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("dock", "Dock", "view-app-grid-symbolic", self.basic, self.advanced)
