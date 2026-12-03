"""NeoDesk's config file: one TOML file with a typed, validated schema and documented defaults.

Each table is a frozen dataclass; each key carries its documentation and valid range in field metadata, so the
schema, the validation and the commented default file come from one definition. Unknown keys and invalid values
are rejected with the file, line, key and expected value, and nothing runs on an invalid config.

A key whose minimum was raised (``glass_blur``: glass is always frosted) reads a value below it as the minimum, with
a warning naming the file, line and key, so a file written before keeps the bar and the desktop running; a strict
reading (``neodesk config check``) rejects it like any value out of range.
"""

import dataclasses
import logging
import tomllib
import typing
from dataclasses import dataclass, field
from pathlib import Path

import tomli_w

from neodesk import paths

if typing.TYPE_CHECKING:
    from collections.abc import Mapping, Sequence

log = logging.getLogger(__name__)

DOC = "doc"
MIN = "min"
MAX = "max"
CHOICES = "choices"
SETTLES = "settles"  # a value below the minimum is read as the minimum (with a warning) unless reading strictly

THEME_NAMES = ("rose-gold", "slate", "powder-blue", "forest-green", "sand")
ANIMATION_LEVELS = ("full", "reduced", "off")
BROWSERS = ("google-chrome", "chromium", "brave", "vivaldi", "microsoft-edge")
THEMED_SURFACES = ("waybar", "gtk", "icons", "hyprland", "mako", "kitty", "hyprlock", "hyprtoolkit", "sddm")

# The lowest glass blur proven to frost (tests/ui/test_glass.py, GTK 4.24.1 on Hyprland 0.57.1): 9 px and below show
# clear glass, 10 px and above frost alike, whatever Hyprland's own blur size. Owner, 2026-11-23: "minimum blur, not
# 0".
GLASS_BLUR_MIN = 10
GLASS_BLUR_MAX = 48

type Scalar = bool | int | float | str
type Value = Scalar | tuple[str, ...]


class ConfigError(ValueError):
    """The config file is unreadable, unknown or out of range; the message names file, line and key."""


def _setting[T](default: T, doc: str, **limits: object) -> T:
    return field(default=default, metadata={DOC: doc, **limits})


@dataclass(frozen=True)
class AppearanceConfig:
    """``[appearance]``: how the desktop looks."""

    theme: str = _setting("rose-gold", "Desktop theme", choices=THEME_NAMES)
    animations: str = _setting(
        "full", "Animation level; 'reduced' and 'off' turn NeoDesk's animations off", choices=ANIMATION_LEVELS
    )
    glass_opacity: float = _setting(
        0.88, "Glass opacity (the minimum keeps text readable over a white wallpaper)", min=0.88, max=1.0
    )
    glass_blur: int = _setting(
        22,
        "Blur behind glass panels in pixels; glass is always frosted",
        min=GLASS_BLUR_MIN,
        max=GLASS_BLUR_MAX,
        settles=True,
    )
    corner_radius: int = _setting(24, "Corner radius of NeoDesk panels in pixels", min=6, max=36)
    themed_surfaces: tuple[str, ...] = _setting(
        THEMED_SURFACES, "Programs NeoDesk themes ('sddm' asks for the administrator password)", choices=THEMED_SURFACES
    )


@dataclass(frozen=True)
class SearchConfig:
    """``[search]``: what the launcher searches and what leaves the machine."""

    indexed_folders: tuple[str, ...] = _setting(("~",), "Folders the file index covers (~ is your home folder)")
    excluded_folders: tuple[str, ...] = _setting((), "Folders the file index leaves out, with everything inside")
    web_suggestions: bool = _setting(True, "Live search suggestions; what you type is sent to Google")  # noqa: FBT003
    browser_history: bool = _setting(True, "Show websites from Chromium-family browsers' history and bookmarks")  # noqa: FBT003
    browsers: tuple[str, ...] = _setting(BROWSERS, "Browsers whose history and bookmarks are read", choices=BROWSERS)


DEFAULT_PINS = ("@file-manager", "@web-browser", "@terminal", "@text-editor")
WAKE_KEYS = ("super-tap", "none")


@dataclass(frozen=True)
class DockConfig:
    """``[dock]``: the Arc Burst dock."""

    pinned: tuple[str, ...] = _setting(
        DEFAULT_PINS,
        "Pinned apps, left to right: desktop file ids, or @file-manager @web-browser @terminal @text-editor",
    )
    wake_key: str = _setting("super-tap", "Key that opens the dock (tap Super)", choices=WAKE_KEYS)
    wake_on_approach: bool = _setting(True, "Wake the orb when the pointer comes near")  # noqa: FBT003
    wake_distance: int = _setting(
        90, "How near (logical pixels) the pointer must come to the resting orb to wake it", min=40, max=400
    )
    orb_size: int = _setting(72, "Diameter of the awake orb in logical pixels", min=48, max=128)
    tile_size: int = _setting(
        56, "Size of a dock tile in logical pixels: its glass, icon and badge scale together", min=40, max=72
    )
    arc_spacing: float = _setting(
        1.0, "Gap between the tiles on the arc (1 = the dock's own spacing, 1.5 = half as wide again)", min=0.6, max=1.6
    )
    magnify: bool = _setting(True, "Magnify the tiles under the pointer while the dock is open, as the macOS dock")  # noqa: FBT003
    magnification: float = _setting(
        1.5,
        "How much the tile under the pointer grows when magnify is on (none with reduced animations)",
        min=1.0,
        max=2.0,
    )
    animation_speed: float = _setting(1.0, "Burst animation speed (2 = twice as fast)", min=0.25, max=4.0)
    monitor: str = _setting("", "Output that shows the dock, e.g. eDP-1 (empty: the compositor chooses)")


WALLPAPER_MODES = ("image", "colour")
WALLPAPER_FITS = ("fill", "fit", "centre", "stretch")


@dataclass(frozen=True)
class WallpaperConfig:
    """``[wallpaper]``: the desktop background, drawn by NeoDesk."""

    mode: str = _setting("colour", "Show an image or a plain colour", choices=WALLPAPER_MODES)
    image: str = _setting("", "Image file for every monitor (absolute path or ~/...)")
    colour: str = _setting("#0d0809", "Background colour (#rrggbb)")
    fit: str = _setting("fill", "How the image fits the screen", choices=WALLPAPER_FITS)
    per_monitor: tuple[str, ...] = _setting((), "Different images per monitor, as OUTPUT=path (e.g. HDMI-A-1=~/b.png)")
    slideshow_folder: str = _setting("", "Folder to cycle through instead of one image (empty: off)")
    slideshow_minutes: int = _setting(30, "Minutes each slideshow image stays", min=1, max=1440)


NOTIFICATION_POSITIONS = ("", "top-right", "top-center", "top-left", "bottom-right", "bottom-center", "bottom-left")


@dataclass(frozen=True)
class NotificationsConfig:
    """``[notifications]``: how mako shows notifications (empty or -1: keep mako's own setting)."""

    position: str = _setting("", "Where notifications appear", choices=NOTIFICATION_POSITIONS)
    timeout_seconds: int = _setting(-1, "Seconds before a notification goes away (0: stays)", min=-1, max=600)
    history: int = _setting(-1, "Notifications kept in the history", min=-1, max=500)
    muted: tuple[str, ...] = _setting((), "Apps whose notifications are not shown (their app name)")


@dataclass(frozen=True)
class NetworkConfig:
    """``[network]``: behaviour NeoDesk adds to NetworkManager."""

    open_login_pages: bool = _setting(True, "Open a network's sign-in page when it needs one (hotel, cafe Wi-Fi)")  # noqa: FBT003
    default_wifi_interface: str = _setting(
        "", "Default Wi-Fi interface when more than one is present (empty: automatic)"
    )


PREVIEW_FITS = ("fill", "fit", "center", "stretch")  # waybar-workspace-preview's "wallpaper-fit"


@dataclass(frozen=True)
class BarConfig:
    """``[bar]``: NeoDesk's bar, the owner's Waybar recreated (off until enabled here).

    The click commands run through ``sh -c``, like Waybar's ``on-click``; left empty, the clock, volume, battery,
    Bluetooth and network items open their built-in flyouts.
    """

    enabled: bool = _setting(False, "Show NeoDesk's bar (in place of Waybar)")  # noqa: FBT003
    clock_click: str = _setting("", "Command run when the clock is clicked")
    bluetooth_click: str = _setting("", "Command run when the Bluetooth item is clicked")
    bluetooth_right_click: str = _setting("", "Command run when the Bluetooth item is right-clicked")
    network_click: str = _setting("", "Command run when the network item is clicked")
    network_right_click: str = _setting("", "Command run when the network item is right-clicked")
    volume_click: str = _setting("", "Command run when the volume item is clicked")
    battery_click: str = _setting("", "Command run when the battery item is clicked")
    preview_width: int = _setting(320, "Width of a workspace's hover thumbnail in logical pixels", min=80, max=1280)
    preview_wallpaper: str = _setting("", "Image drawn behind the windows in thumbnails (empty: none)")
    preview_wallpaper_fit: str = _setting("fill", "How that image fills a thumbnail", choices=PREVIEW_FITS)
    preview_background: str = _setting("#00000000", "Colour behind the windows in thumbnails (#rrggbb or #rrggbbaa)")


SCREENSHOT_SOUNDS = ("none", "system", "microphone", "both")


@dataclass(frozen=True)
class ScreenshotsConfig:
    """``[screenshots]``: screenshots and screen recording (the toolbar remembers its choices here)."""

    sound: str = _setting("none", "Sound a screen recording takes", choices=SCREENSHOT_SOUNDS)


EXPLORER_THEMES = ("default", "light", "dark")
EXPLORER_DATE_FORMATS = ("application", "system", "universal")
EXPLORER_STARTUPS = ("new-tab", "continue", "pages")
EXPLORER_BACKDROPS = ("solid", "acrylic", "thin-acrylic", "mica", "mica-alt")
EXPLORER_LAYOUTS = ("details", "grid")
EXPLORER_SORTS = ("name", "date-modified", "date-created", "size", "type")
EXPLORER_SORT_PRIORITIES = ("folders-first", "files-first", "together")
EXPLORER_SINGLE_CLICKS = ("never", "touch", "mouse", "always")
EXPLORER_DELETE_CONFIRMATIONS = ("always", "permanent-only", "never")
EXPLORER_SIZE_FORMATS = ("binary", "decimal")
ITEM_COUNT_FORMATS = ("total", "files_and_folders")  # Files' StatusBarItemCountFormat
EXPLORER_DETAILS_SIZES = ("compact", "small", "medium", "large", "extra-large")  # Files' DetailsViewSizeKind
EXPLORER_STATUS_CENTER_VISIBILITIES = ("always", "during-operations")  # Files' StatusCenterVisibility
EXPLORER_COLUMNS = ("name", "path", "original_path", "date_deleted", "date_modified", "type", "size")  # Details'
EXPLORER_GRID_SIZES = (  # Files' GridViewSizeKind, smallest first
    "small",
    "medium",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "large",
    "nine",
    "ten",
    "eleven",
    "extra-large",
)


@dataclass(frozen=True)
class ExplorerConfig:
    """``[explorer]``: File Explorer (it remembers the choices made in it here)."""

    theme: str = _setting(
        "dark", "File Explorer's palette (default: the desktop's colour scheme)", choices=EXPLORER_THEMES
    )
    show_hidden_items: bool = _setting(False, "Show items with the Hidden attribute in File Explorer")  # noqa: FBT003
    show_dot_files: bool = _setting(False, "Show files whose name starts with a dot in File Explorer")  # noqa: FBT003
    date_format: str = _setting("application", "How File Explorer says dates", choices=EXPLORER_DATE_FORMATS)
    startup: str = _setting(
        "continue", "What a File Explorer window opened with nothing given shows", choices=EXPLORER_STARTUPS
    )
    startup_pages: tuple[str, ...] = _setting((), "The pages it shows then, when startup is 'pages' (folders, or Home)")
    show_quick_access_widget: bool = _setting(True, "Show Quick access on File Explorer's Home")  # noqa: FBT003
    show_drives_widget: bool = _setting(True, "Show Drives on File Explorer's Home")  # noqa: FBT003
    show_favorites_widget: bool = _setting(True, "Show Favorites on File Explorer's Home")  # noqa: FBT003
    backdrop: str = _setting("mica-alt", "File Explorer's window backdrop", choices=EXPLORER_BACKDROPS)
    show_status_bar: bool = _setting(True, "Show File Explorer's status bar")  # noqa: FBT003
    default_layout: str = _setting("details", "The layout File Explorer opens folders in", choices=EXPLORER_LAYOUTS)
    default_sort: str = _setting("name", "What File Explorer sorts items by", choices=EXPLORER_SORTS)
    default_sort_descending: bool = _setting(False, "Sort in descending order")  # noqa: FBT003
    default_sort_priority: str = _setting(
        "folders-first", "Where folders go among files", choices=EXPLORER_SORT_PRIORITIES
    )
    details_auto_size_columns: bool = _setting(False, "Fit Details' columns to their content")  # noqa: FBT003
    show_size_column: bool = _setting(True, "Show Details' Size column")  # noqa: FBT003
    show_type_column: bool = _setting(True, "Show Details' Type column")  # noqa: FBT003
    show_date_column: bool = _setting(True, "Show Details' Date modified column")  # noqa: FBT003
    show_date_deleted_column: bool = _setting(default=True, doc="Show Details' Date deleted column (the Recycle Bin)")
    show_original_path_column: bool = _setting(default=True, doc="Show Details' Original path column (the Recycle Bin)")
    show_path_column: bool = _setting(default=True, doc="Show Details' Path column (search results)")
    name_column_width: int = _setting(240, "Width of Details' Name column", min=50, max=1000)
    date_modified_column_width: int = _setting(200, "Width of Details' Date modified column", min=50, max=800)
    type_column_width: int = _setting(140, "Width of Details' Type column", min=50, max=800)
    size_column_width: int = _setting(100, "Width of Details' Size column", min=50, max=800)
    date_deleted_column_width: int = _setting(200, "Width of Details' Date deleted column", min=50, max=800)
    original_path_column_width: int = _setting(200, "Width of Details' Original path column", min=50, max=500)
    path_column_width: int = _setting(200, "Width of Details' Path column", min=50, max=500)
    column_order: tuple[str, ...] = _setting(
        (), "The order of Details' columns (empty: Files' order)", choices=EXPLORER_COLUMNS
    )
    show_file_extensions: bool = _setting(True, "Show extensions for known file types")  # noqa: FBT003
    show_thumbnails: bool = _setting(True, "Show thumbnails in File Explorer")  # noqa: FBT003
    open_files_with_single_click: str = _setting("touch", "When one click opens a file", choices=EXPLORER_SINGLE_CLICKS)
    open_folders_with_single_click: str = _setting(
        "touch", "When one click opens a folder", choices=EXPLORER_SINGLE_CLICKS
    )
    delete_confirmation: str = _setting("always", "When deleting asks first", choices=EXPLORER_DELETE_CONFIRMATIONS)
    show_file_extension_warning: bool = _setting(True, "Warn before a file's extension is changed")  # noqa: FBT003
    size_format: str = _setting("binary", "Sizes in binary or decimal units", choices=EXPLORER_SIZE_FORMATS)
    show_pinned_section: bool = _setting(default=True, doc="Show the Pinned section in File Explorer's sidebar")
    show_favorites_section: bool = _setting(default=True, doc="Show the Favorites section in File Explorer's sidebar")
    show_drives_section: bool = _setting(default=True, doc="Show the Drives section in File Explorer's sidebar")
    pinned_section_expanded: bool = _setting(default=True, doc="The Pinned section is open in File Explorer's sidebar")
    favorites_section_expanded: bool = _setting(
        default=True, doc="The Favorites section is open in File Explorer's sidebar"
    )
    drives_section_expanded: bool = _setting(default=True, doc="The Drives section is open in File Explorer's sidebar")
    sidebar_expanded: bool = _setting(
        default=True, doc="File Explorer's sidebar shows names; false: only icons (Files' compact sidebar)"
    )
    status_bar_item_count: str = _setting(
        "total",
        "What File Explorer's status bar counts: all items, or files and folders",
        choices=ITEM_COUNT_FORMATS,
    )
    status_center_visibility: str = _setting(
        "always",
        "When File Explorer shows its status center button: always, or while the status center lists operations",
        choices=EXPLORER_STATUS_CENTER_VISIBILITIES,
    )
    open_tab_in_existing_window: bool = _setting(
        default=True, doc="A folder opened from elsewhere is a new tab in File Explorer's window, not a new window"
    )
    details_view_size: str = _setting(
        "small", "The size of File Explorer's Details layout", choices=EXPLORER_DETAILS_SIZES
    )
    grid_view_size: str = _setting("large", "The size of File Explorer's Grid layout", choices=EXPLORER_GRID_SIZES)
    sync_folder_preferences: bool = _setting(
        default=False, doc="Every folder has the same layout and sort in File Explorer, not its own"
    )
    quick_access_widget_expanded: bool = _setting(default=True, doc="Quick access is open on File Explorer's Home")
    drives_widget_expanded: bool = _setting(default=True, doc="Drives is open on File Explorer's Home")
    favorites_widget_expanded: bool = _setting(default=True, doc="Favorites is open on File Explorer's Home")


@dataclass(frozen=True)
class Config:
    """The whole config file."""

    appearance: AppearanceConfig = field(default_factory=AppearanceConfig)
    search: SearchConfig = field(default_factory=SearchConfig)
    dock: DockConfig = field(default_factory=DockConfig)
    wallpaper: WallpaperConfig = field(default_factory=WallpaperConfig)
    network: NetworkConfig = field(default_factory=NetworkConfig)
    notifications: NotificationsConfig = field(default_factory=NotificationsConfig)
    bar: BarConfig = field(default_factory=BarConfig)
    screenshots: ScreenshotsConfig = field(default_factory=ScreenshotsConfig)
    explorer: ExplorerConfig = field(default_factory=ExplorerConfig)


def expand_home(value: str, home: Path) -> Path:
    """A configured folder: ``~`` and ``~/…`` are relative to ``home``; other values must be absolute."""
    if value == "~":
        return home
    if value.startswith("~/"):
        return home / value[2:]
    path = Path(value)
    if not path.is_absolute():
        msg = f"folder {value!r} must be absolute or start with ~"
        raise ConfigError(msg)
    return path


DEFAULT = Config()


def _sections(config_type: type[Config] = Config) -> dict[str, type[object]]:
    hints = typing.get_type_hints(config_type)
    return {f.name: hints[f.name] for f in dataclasses.fields(config_type)}


def _line_of(text: str, section: str, key: str | None) -> int | None:
    """1-based line of ``key`` in ``[section]`` (or of the section header when ``key`` is None)."""
    current = None
    for number, raw in enumerate(text.splitlines(), start=1):
        line = raw.strip()
        if line.startswith("[") and line.endswith("]"):
            current = line.strip("[]").strip()
            if key is None and current == section:
                return number
        elif current == section and key is not None and line.split("=", 1)[0].strip() == key:
            return number
    return None


def _where(path: Path, text: str, section: str, key: str | None = None) -> str:
    line = _line_of(text, section, key)
    name = f"[{section}]" if key is None else f"{section}.{key}"
    return f"{path}:{line}: {name}" if line else f"{path}: {name}"


def _check_bool(value: object, _expected: object, _meta: Mapping[str, object]) -> Value:
    if not isinstance(value, bool):
        msg = f"expected true or false, got {value!r}"
        raise ConfigError(msg)
    return value


def _check_number(value: object, expected: object, meta: Mapping[str, object]) -> Value:
    wrong_kind = isinstance(value, bool) or not isinstance(value, (int, float))
    if wrong_kind or (expected is int and isinstance(value, float)):
        msg = f"expected {'an integer' if expected is int else 'a number'}, got {value!r}"
        raise ConfigError(msg)
    number = typing.cast("float", value)
    low, high = meta.get(MIN), meta.get(MAX)
    if (isinstance(low, (int, float)) and number < low) or (isinstance(high, (int, float)) and number > high):
        msg = f"expected a value from {low} to {high}, got {value!r}"
        raise ConfigError(msg)
    return float(number) if expected is float else typing.cast("int", value)


def _check_str(value: object, _expected: object, meta: Mapping[str, object]) -> Value:
    if not isinstance(value, str):
        msg = f"expected a string, got {value!r}"
        raise ConfigError(msg)
    choices = meta.get(CHOICES)
    if isinstance(choices, tuple) and value not in choices:
        msg = f"expected one of {', '.join(map(repr, choices))}, got {value!r}"
        raise ConfigError(msg)
    return value


def _check_str_list(value: object, _expected: object, meta: Mapping[str, object]) -> Value:
    if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
        msg = f"expected a list of strings, got {value!r}"
        raise ConfigError(msg)
    items = tuple(typing.cast("list[str]", value))
    choices = meta.get(CHOICES)
    unknown = [item for item in items if isinstance(choices, tuple) and item not in choices]
    if unknown:
        msg = (
            f"unknown values {unknown}; expected any of {', '.join(map(repr, typing.cast('tuple[str, ...]', choices)))}"
        )
        raise ConfigError(msg)
    if len(set(items)) != len(items):
        msg = f"duplicate values in {list(items)}"
        raise ConfigError(msg)
    return items


_CHECKERS = {bool: _check_bool, int: _check_number, float: _check_number, str: _check_str, tuple: _check_str_list}


def _check(value: object, expected: object, meta: Mapping[str, object]) -> Value:
    """``value`` converted to the field type, or ConfigError explaining what was expected."""
    kind = typing.get_origin(expected) or expected
    checker = _CHECKERS.get(typing.cast("type", kind))
    if checker is None:
        msg = f"unsupported config type {expected!r}"
        raise TypeError(msg)
    return checker(value, expected, meta)


@dataclass(frozen=True)
class Parsed:
    """A config file as read: the settings, and the values read as their minimum (one warning each)."""

    config: Config
    warnings: tuple[str, ...] = ()


def _settled(value: object, meta: Mapping[str, object]) -> int | None:
    """The minimum, for a whole number below a key's raised minimum (None: the value is checked as it is)."""
    low = meta.get(MIN)
    whole = isinstance(value, int) and not isinstance(value, bool)
    return low if meta.get(SETTLES) and whole and isinstance(low, int) and typing.cast("int", value) < low else None


def parse(text: str, path: Path, *, strict: bool = False) -> Config:
    """Build a Config from TOML ``text``; ConfigError names the problem and where it is.

    A value below a raised minimum is read as the minimum and logged as a warning; ``strict`` rejects it instead.
    """
    parsed = read(text, path, strict=strict)
    for warning in parsed.warnings:
        log.warning("%s", warning)
    return parsed.config


def read(text: str, path: Path, *, strict: bool = False) -> Parsed:
    """``parse``, with the warnings returned instead of logged."""
    try:
        raw = tomllib.loads(text)
    except tomllib.TOMLDecodeError as err:
        msg = f"{path}: not valid TOML: {err}"
        raise ConfigError(msg) from err
    sections = _sections()
    unknown_sections = sorted(set(raw) - set(sections))
    if unknown_sections:
        msg = f"{_where(path, text, unknown_sections[0])}: unknown section (known: {', '.join(sections)})"
        raise ConfigError(msg)
    built: dict[str, object] = {}
    warnings: list[str] = []
    for name, section_type in sections.items():
        table = raw.get(name, {})
        if not isinstance(table, dict):
            msg = f"{path}: [{name}] must be a table"
            raise ConfigError(msg)
        section_fields = {f.name: f for f in dataclasses.fields(typing.cast("type[AppearanceConfig]", section_type))}
        hints = typing.get_type_hints(section_type)
        unknown = sorted(set(table) - set(section_fields))
        if unknown:
            msg = f"{_where(path, text, name, unknown[0])}: unknown key (known: {', '.join(section_fields)})"
            raise ConfigError(msg)
        values: dict[str, Value] = {}
        for key, value in table.items():
            meta = section_fields[key].metadata
            settled = None if strict else _settled(value, meta)
            if settled is not None:
                warnings.append(f"{_where(path, text, name, key)}: {value!r} is below the minimum; {settled} is used")
            try:
                values[key] = _check(value if settled is None else settled, hints[key], meta)
            except ConfigError as err:
                msg = f"{_where(path, text, name, key)}: {err}"
                raise ConfigError(msg) from err
        built[name] = section_type(**values)
    return Parsed(Config(**typing.cast("dict[str, typing.Any]", built)), tuple(warnings))


def _describe(meta: Mapping[str, object]) -> str:
    choices, low, high = meta.get(CHOICES), meta.get(MIN), meta.get(MAX)
    if isinstance(choices, tuple):
        return f" ({' | '.join(map(str, choices))})"
    if low is not None or high is not None:
        return f" ({low} to {high})"
    return ""


def render(config: Config) -> str:
    """The config as TOML with each key's documentation and valid values as comments."""
    lines = ["# NeoDesk configuration. NeoDesk Settings rewrites this file; values you edit are kept.", ""]
    for name in _sections():
        section = getattr(config, name)
        lines.append(f"[{name}]")
        for item in dataclasses.fields(section):
            lines.append(f"# {item.metadata[DOC]}{_describe(item.metadata)}")
            lines.append(tomli_w.dumps({item.name: getattr(section, item.name)}).strip())
        lines.append("")
    return "\n".join(lines)


def write(config: Config, path: Path) -> None:
    """Atomically replace ``path`` with the rendered config (parent folders created as needed)."""
    paths.write_atomic(path, render(config))


def load(path: Path, *, strict: bool = False) -> Config:
    """The config at ``path``; a missing file is created with the documented defaults (``strict``: see ``parse``)."""
    try:
        text = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        write(DEFAULT, path)
        return DEFAULT
    except OSError as err:
        msg = f"{path}: cannot read config: {err.strerror}"
        raise ConfigError(msg) from err
    return parse(text, path, strict=strict)


def with_value(config: Config, section: str, key: str, value: Value) -> Config:
    """A copy of ``config`` with one value changed, validated like the file."""
    sections = _sections()
    if section not in sections:
        msg = f"unknown section {section!r}"
        raise ConfigError(msg)
    current = getattr(config, section)
    section_fields = {f.name: f for f in dataclasses.fields(current)}
    if key not in section_fields:
        msg = f"unknown key {section}.{key}"
        raise ConfigError(msg)
    raw: object = list(value) if isinstance(value, tuple) else value
    checked = _check(raw, typing.get_type_hints(sections[section])[key], section_fields[key].metadata)
    return dataclasses.replace(config, **{section: dataclasses.replace(current, **{key: checked})})


def entries(config: Config = DEFAULT) -> Sequence[tuple[str, str, Value]]:
    """Every (section, key, value), in file order."""
    return [
        (name, item.name, getattr(getattr(config, name), item.name))
        for name in _sections()
        for item in dataclasses.fields(getattr(config, name))
    ]
