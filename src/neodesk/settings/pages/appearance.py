"""Settings, Appearance page: theme, icons, text, animations; glass, cursor and which programs are themed."""

import threading
from collections.abc import Callable, Sequence

from neodesk import config
from neodesk.compositor.base import CompositorError
from neodesk.compositor.hyprland_settings import Store as HyprStore
from neodesk.settings import controls as c
from neodesk.settings.backends.interface import Interface, cursor_themes, icon_themes
from neodesk.settings.context import Desktop
from neodesk.theme import apply, model

TEXT_SCALES = [("0.9", "Small"), ("1.0", "Default"), ("1.15", "Large"), ("1.3", "Larger"), ("1.5", "Largest")]
CURSOR_SIZES = (16, 24, 32, 48, 64)
CURSOR_SIZE_HINT = f"the cursor size is one of {', '.join(map(str, CURSOR_SIZES))} px"
SURFACE_LABELS = {
    "waybar": "Waybar (the top bar)",
    "gtk": "GTK 3 apps",
    "icons": "Folder icons",
    "hyprland": "Window borders",
    "mako": "Notifications",
    "kitty": "kitty terminal",
    "hyprlock": "Lock screen",
    "hyprtoolkit": "Hyprland apps",
    "sddm": "Login screen (asks for the administrator password)",
}

type Restyle = Callable[[model.Theme, config.AppearanceConfig], None]
type ApplyTheme = Callable[[model.Theme, model.Theme], None]


def apply_in_background(desktop: Desktop) -> ApplyTheme:
    """Theme every enabled program without blocking Settings (SDDM may wait for the admin password)."""

    def run(theme: model.Theme, previous: model.Theme) -> None:
        def work() -> None:
            ctx = apply.Context(desktop.dirs, state=apply.load_state(desktop.dirs))
            apply.apply_theme(theme, desktop.load().appearance.themed_surfaces, ctx, previous)

        threading.Thread(target=work, daemon=True).start()

    return run


class Appearance:
    """The page's settings and their backends."""

    def __init__(
        self, desktop: Desktop, interface: Interface, hypr: HyprStore | None, restyle: Restyle, apply_theme: ApplyTheme
    ) -> None:
        """Bind the page to its backends."""
        self.desktop, self.interface, self.hypr = desktop, interface, hypr
        self.restyle, self.apply_theme = restyle, apply_theme

    def appearance(self) -> config.AppearanceConfig:
        """The [appearance] settings."""
        return self.desktop.load().appearance

    def set_theme(self, key: str) -> None:
        """Switch the desktop theme: NeoDesk at once, the other programs in the background."""
        theme = model.builtin(key)
        previous = model.builtin(self.appearance().theme)
        self.desktop.set_config("appearance", "theme", key)
        self.restyle(theme, self.appearance())
        self.apply_theme(theme, previous)

    def set_animations(self, level: str) -> None:
        """Animation level for NeoDesk and GTK apps."""
        self.desktop.set_config("appearance", "animations", level)
        self.interface.set_bool("enable-animations", level == "full")

    def set_look(self, key: str, value: float) -> None:
        """Glass opacity, blur or corner radius."""
        self.desktop.set_config("appearance", key, round(value, 2) if key == "glass_opacity" else int(value))
        look = self.appearance()
        self.restyle(model.builtin(look.theme), look)

    def set_icon_theme(self, name: str) -> None:
        """Icon theme for GTK apps (only an installed one)."""
        if name not in icon_themes(self.desktop.dirs.data_home):
            msg = f"{name!r} is not an installed icon theme"
            raise c.SettingError(msg)
        self.interface.set("icon-theme", name)

    def set_font(self, value: str) -> None:
        """Interface font for GTK apps, as family and size (e.g. Inter 11)."""
        if not value.strip():
            msg = "type a font family and size, e.g. Inter 11"
            raise c.SettingError(msg)
        self.interface.set("font-name", value.strip())

    def set_text_scale(self, value: str) -> None:
        """Text size for GTK apps (one of TEXT_SCALES)."""
        if value not in dict(TEXT_SCALES):
            msg = f"{value!r} is not a text size here"
            raise c.SettingError(msg)
        self.interface.set_number("text-scaling-factor", float(value))

    def set_cursor(self, theme: str | None = None, size: int | None = None) -> None:
        """Cursor theme and size for GTK apps and Hyprland (new windows use it)."""
        if theme is not None and theme not in cursor_themes(self.desktop.dirs.data_home):
            msg = f"{theme!r} is not an installed cursor theme"
            raise c.SettingError(msg)
        if size is not None and size not in CURSOR_SIZES:
            raise c.SettingError(CURSOR_SIZE_HINT)
        name = theme if theme is not None else self.interface.get("cursor-theme")
        px = size if size is not None else self.interface.get_int("cursor-size")
        self.interface.set("cursor-theme", name)
        self.interface.set_int("cursor-size", px)
        if self.hypr is not None:
            try:
                self.hypr.set_env("XCURSOR_THEME", name)
                self.hypr.set_env("XCURSOR_SIZE", str(px))
            except (CompositorError, OSError) as err:  # Hyprland refused, or its settings could not be saved
                raise c.SettingError(str(err)) from err

    def set_cursor_size(self, value: str) -> None:
        """Cursor size as the menu gives it (pixels, as text)."""
        if value not in {str(px) for px in CURSOR_SIZES}:
            raise c.SettingError(CURSOR_SIZE_HINT)
        self.set_cursor(size=int(value))

    def text_scale(self) -> str:
        """The text size option nearest the current scale."""
        current = f"{self.interface.get_number('text-scaling-factor'):g}"
        return current if current in dict(TEXT_SCALES) else "1.0"

    def themed(self) -> list[str]:
        """Programs NeoDesk themes."""
        return list(self.appearance().themed_surfaces)

    def set_themed(self, values: Sequence[str]) -> None:
        """Change which programs NeoDesk themes."""
        self.desktop.set_config("appearance", "themed_surfaces", tuple(values))

    def add_themed(self, value: str) -> None:
        """Theme one more program."""
        if value:
            self.set_themed([*self.themed(), value])

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        data = self.desktop.dirs.data_home
        interface = self.interface
        return [
            c.Section(
                "Theme",
                [
                    c.Choice(
                        "Theme",
                        lambda: [(t.key, t.name) for t in model.all_builtin()],
                        lambda: self.appearance().theme,
                        self.set_theme,
                        "Recolours the whole desktop: NeoDesk, the bar, apps, borders, lock and login",
                    ),
                    c.Choice(
                        "Icons",
                        lambda: [(n, n) for n in icon_themes(data)],
                        lambda: interface.get("icon-theme"),
                        self.set_icon_theme,
                    ),
                ],
            ),
            c.Section(
                "Text",
                [
                    c.Text(
                        "Interface font",
                        lambda: interface.get("font-name"),
                        self.set_font,
                        placeholder="Sans 11",
                        description="Font family and size, e.g. Inter 11",
                    ),
                    c.Choice(
                        "Text size",
                        lambda: TEXT_SCALES,
                        self.text_scale,
                        self.set_text_scale,
                    ),
                ],
            ),
            c.Section(
                "Motion",
                [
                    c.Choice(
                        "Animations",
                        lambda: [("full", "Full"), ("reduced", "Reduced"), ("off", "Off")],
                        lambda: self.appearance().animations,
                        self.set_animations,
                        "Reduced and Off also turn animations off in GTK apps",
                    ),
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        data = self.desktop.dirs.data_home
        return [
            c.Section(
                "Glass",
                [
                    c.Slider(
                        "Glass opacity",
                        0.88,
                        1.0,
                        0.01,
                        lambda: self.appearance().glass_opacity,
                        lambda v: self.set_look("glass_opacity", v),
                        description="Can only go up from the level that keeps text readable",
                    ),
                    c.Slider(
                        "Blur",
                        config.GLASS_BLUR_MIN,
                        config.GLASS_BLUR_MAX,
                        1,
                        lambda: self.appearance().glass_blur,
                        lambda v: self.set_look("glass_blur", v),
                        unit=" px",
                    ),
                    c.Slider(
                        "Corner radius",
                        6,
                        36,
                        1,
                        lambda: self.appearance().corner_radius,
                        lambda v: self.set_look("corner_radius", v),
                        unit=" px",
                    ),
                ],
            ),
            c.Section(
                "Cursor",
                [
                    c.Choice(
                        "Cursor theme",
                        lambda: [(n, n) for n in cursor_themes(data)],
                        lambda: self.interface.get("cursor-theme"),
                        lambda v: self.set_cursor(theme=v),
                    ),
                    c.Choice(
                        "Cursor size",
                        lambda: [(str(s), f"{s} px") for s in CURSOR_SIZES],
                        lambda: str(self.interface.get_int("cursor-size")),
                        self.set_cursor_size,
                    ),
                ],
            ),
            c.Section(
                "Themed programs",
                [
                    c.Items(
                        "Programs NeoDesk themes",
                        self.themed,
                        self.set_themed,
                        describe=lambda s: SURFACE_LABELS.get(s, s),
                        description="Remove a program to keep its colours",
                    ),
                    c.Choice(
                        "Add a program back",
                        lambda: [
                            ("", "—"),
                            *[(s, SURFACE_LABELS[s]) for s in config.THEMED_SURFACES if s not in self.themed()],
                        ],
                        lambda: "",
                        self.add_themed,
                    ),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec(
            "appearance", "Appearance", "preferences-desktop-appearance-symbolic", self.basic, self.advanced
        )
