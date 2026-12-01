"""Write the conformance cases of Settings' personal pages from the Python implementation (the reference).

Each case is an input and what the reference made of it: mimeapps.list edits and the terminal list (Default apps);
theme, glass, text size, cursor and themed programs, with the config file after each save (Appearance); pin
descriptions and validation, the wake key and the sliders (Dock); the list's filters, sorts and rows, Uninstall and
the override files Modify writes (Installed apps); folders and browsers (Search & privacy); the wallpaper helpers;
About's facts. The native pages must give the same for every case
(crates/neodesk-shell/tests/settings_personal_conformance.rs). Paths under a case's temporary home are written as
``<home>``.
Run: packaging/test-scope.sh .venv/bin/python tests/conformance/make_settings_personal_cases.py
"""

import json
import os
import sys
import tempfile
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from functools import partial
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from gi.repository import Gio

from neodesk import app_overrides, paths
from neodesk.compositor.hyprland_settings import Bind, HyprSettings
from neodesk.desktop_entries import App
from neodesk.settings import controls as c
from neodesk.settings.backends import about, packages
from neodesk.settings.backends import default_apps as da
from neodesk.settings.backends import wallpaper as wp
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import appearance, dock_page, installed_apps, privacy, wallpaper_page

OUT = Path(__file__).with_name("settings_personal_cases.json")
PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 16


class FakeHypr:
    """NeoDesk's Hyprland settings without Hyprland: what the pages set."""

    def __init__(self, binds: list[Bind] | None = None) -> None:
        self.settings = HyprSettings(binds=list(binds or []))
        self.reloads = 0

    def set_env(self, name: str, value: str) -> None:
        self.settings.env[name] = value

    def set_binds(self, binds: list[Bind]) -> None:
        self.settings.binds = list(binds)

    def reload(self) -> None:
        self.reloads += 1


@contextmanager
def home() -> Iterator[tuple[Path, paths.XdgDirs]]:
    """A fresh home (HOME pointing at it, as Path.home() reads it) and its XDG folders."""
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        dirs = paths.XdgDirs(
            root, root / ".config", root / ".cache", root / ".local/state", root / ".local/share", root / "run"
        )
        before = os.environ.get("HOME")
        os.environ["HOME"] = str(root)
        try:
            yield root, dirs
        finally:
            if before is not None:
                os.environ["HOME"] = before


def plain(text: str, root: Path) -> str:
    return text.replace(str(root), "<home>")


def attempt(action: Callable[[], object], root: Path) -> str | None:
    """None when it worked, else the message the page shows."""
    try:
        action()
    except (c.SettingError, app_overrides.OverrideError) as err:
        return plain(str(err), root)
    return None


def outcome(action: Callable[[], object], root: Path) -> dict[str, object]:
    """What it gave, or the message the page shows."""
    try:
        return {"value": action(), "error": None}
    except (c.SettingError, app_overrides.OverrideError) as err:
        return {"value": None, "error": plain(str(err), root)}


def menu(sections: list[c.Section], label: str) -> list[tuple[str, str]]:
    """The options of the menu ``label``."""
    found = next(control for section in sections for control in section.controls if control.label == label)
    if not isinstance(found, c.Choice):
        msg = f"{label} is not a menu"
        raise TypeError(msg)
    return list(found.options())


def read_name(store: app_overrides.Overrides, app_id: str) -> str:
    return store.read(app_id).name


def config_text(dirs: paths.XdgDirs) -> str:
    return dirs.config_file.read_text(encoding="utf-8") if dirs.config_file.exists() else ""


# Default apps ---------------------------------------------------------------------------------------------------

MIMEAPPS = """# my defaults
[Default Applications]
x-scheme-handler/steam=steam.desktop
image/png = viewer-one.desktop
application/x-foo=foo.desktop;

[Added Associations]
image/png=viewer-two.desktop;viewer-one.desktop;
text/plain=editor.desktop;

[Removed Associations]
image/jpeg=viewer-two.desktop;
"""
TEXTS = [
    "",
    "\n",
    MIMEAPPS,
    MIMEAPPS.rstrip("\n"),
    "[Added Associations]\nimage/png=v.desktop;",
    "[Default Applications]\nimage/png=a.desktop\nimage/png=b.desktop\n",
    "[Default Applications]\n# comment\nimage/png=a.desktop\n\n\n[Other]\nx=y\n",
    "[Default Applications]\nimage/png=a.desktop\n[Other]\n[Default Applications]\ntext/plain=t.desktop\nimage/png=c\n",
    "  [Default Applications]  \n  image/png  =  spaced.desktop  \n#image/png=commented\n=novalue\nnoequals\n",
    "[Default Applications]\r\nimage/png=crlf.desktop\r\ntext/plain=t.desktop",
    "[Default Applications]\x0cimage/png=ff.desktop\x0c",
    "[]\nimage/png=x\n[Default Applications]\n",
    "[\nimage/png=x\n",
    "only a comment line",
    "[Default Applications]\ntext/plain=t.desktop",
]
CHOICES: list[dict[str, str | None]] = [
    {"image/png": "viewer-two.desktop"},
    {"text/plain": "editor.desktop"},
    {"image/png": None},
    {"image/png": None, "text/plain": None, "audio/flac": None},
    {"audio/flac": None},
    {"image/png": "new.desktop", "text/plain": None, "video/mp4": "mpv.desktop"},
    {"x-scheme-handler/steam": "steam.desktop"},
    {"image/png": "p.desktop", "image/jpeg": "j.desktop"},
]


def with_defaults_cases() -> list[dict[str, object]]:
    return [
        {"text": text, "choices": list(choices.items()), "result": da.with_defaults(text, choices)}
        for text in TEXTS
        for choices in CHOICES
    ]


TERMINAL_LISTS = [
    None,
    "",
    "kitty.desktop\n",
    "foot.desktop\nkitty.desktop\n",
    "# preferred\n\n  foot.desktop  \nkitty.desktop\nkitty.desktop\n",
    "#kitty.desktop\nalacritty.desktop",
    "\n\n",
    "foot.desktop\r\nwezterm.desktop\r",
    "foot.desktop\x0cwezterm.desktop",
]


def terminal_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for text in TERMINAL_LISTS:
        with tempfile.TemporaryDirectory() as scratch:
            folder = Path(scratch)
            if text is not None:
                (folder / "xdg-terminals.list").write_bytes(text.encode())
            backend = da.DefaultApps(folder)
            preferred = backend.terminal()
            with mock.patch.object(backend, "role_apps", return_value=[("kitty.desktop", "kitty")]):
                backend.set_terminal("kitty.desktop")
            rewritten = (folder / "xdg-terminals.list").read_text(encoding="utf-8")
        found.append({"text": text, "terminal": preferred, "rewritten": rewritten})
    return found


DECODE = [
    b"\xff",
    b"ok\x80",
    b"ab\xe2\x82",
    b"\xe2\x41",
    b"\xe2\x82\x41x",
    b"\xf0\x9f\x98",
    b"\xed\xa0\x80",
    b"\xc0\xaf",
]


def decode_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    for data in DECODE:
        try:
            data.decode("utf-8")
        except UnicodeDecodeError as err:
            found.append({"bytes": list(data), "message": str(err)})
    return found


# Appearance ---------------------------------------------------------------------------------------------------

APPEARANCE_STEPS: list[list[tuple[str, object]]] = [
    [("theme", "slate")],
    [("theme", "sand"), ("theme", "forest-green")],
    [("animations", "reduced")],
    [("animations", "off"), ("animations", "slow")],
    [("look", ("glass_opacity", 0.951))],
    [("look", ("glass_opacity", 0.945))],
    [("look", ("glass_opacity", 0.5))],
    [("look", ("glass_opacity", 1.0))],
    [("look", ("glass_blur", 30.9))],
    [("look", ("glass_blur", -1.0))],
    [("look", ("glass_blur", 9.0))],  # below the lowest blur that frosts: refused
    [("look", ("glass_blur", 10.0))],
    [("look", ("glass_blur", 49.0))],
    [("look", ("corner_radius", 12.0))],
    [("look", ("corner_radius", 5.99))],
    [("text_scale", "1.3")],
    [("text_scale", "0.9"), ("text_scale", "2.0")],
    [("text_scale", "large")],
    [("text_scale", "1")],
    [("scale_factor", 1.15)],
    [("scale_factor", 1.2)],
    [("scale_factor", 1.0)],
    [("font", "  Inter 12 ")],
    [("font", "   ")],
    [("cursor_size", "48")],
    [("cursor_size", "20")],
    [("cursor_size", "big")],
    [("cursor_size", "016")],
    [("cursor_theme", "Pointer")],
    [("cursor_theme", "Missing")],
    [("cursor_theme", "Fancy")],
    [("icon_theme", "Fancy")],
    [("icon_theme", "Pointer")],
    [("icon_theme", "")],
    [("themed", ["waybar", "gtk"]), ("add_themed", "mako")],
    [("themed", []), ("add_themed", "")],
    [("themed", ["kitty"]), ("add_themed", "sddm"), ("add_themed", "kitty")],
    [("themed", ["firefox"])],
    [("themed", ["gtk", "gtk"])],
]


def appearance_case(steps: list[tuple[str, object]]) -> dict[str, object]:
    with home() as (root, dirs):
        for name, cursors in (("Pointer", True), ("Fancy", False)):
            folder = dirs.data_home / "icons" / name
            (folder / "cursors").mkdir(parents=True) if cursors else folder.mkdir(parents=True)
            if not cursors:
                (folder / "index.theme").write_text("[Icon Theme]\nDirectories=48x48/apps\n", encoding="utf-8")
        desktop = Desktop(dirs)
        interface = Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))
        hypr = FakeHypr()
        restyled: list[list[object]] = []
        applied: list[list[str]] = []
        page = appearance.Appearance(
            desktop,
            interface,
            hypr,  # type: ignore[arg-type]
            lambda t, look: restyled.append([t.key, look.glass_opacity, look.glass_blur, look.corner_radius]),
            lambda t, previous: applied.append([t.key, previous.key]),
        )
        actions: dict[str, Callable[[object], object]] = {
            "theme": lambda v: page.set_theme(str(v)),
            "animations": lambda v: page.set_animations(str(v)),
            "look": lambda v: page.set_look(*v),  # type: ignore[misc]
            "text_scale": lambda v: page.set_text_scale(str(v)),
            "scale_factor": lambda v: interface.set_number("text-scaling-factor", float(v)),  # type: ignore[arg-type]
            "font": lambda v: page.set_font(str(v)),
            "cursor_size": lambda v: page.set_cursor_size(str(v)),
            "cursor_theme": lambda v: page.set_cursor(theme=str(v)),
            "icon_theme": lambda v: page.set_icon_theme(str(v)),
            "themed": page.set_themed,  # type: ignore[dict-item]
            "add_themed": lambda v: page.add_themed(str(v)),
        }
        errors = [attempt(partial(actions[name], value), root) for name, value in steps]
        return {
            "steps": [[name, list(value) if isinstance(value, tuple) else value] for name, value in steps],
            "errors": errors,
            "config": config_text(dirs),
            "restyled": restyled,
            "applied": applied,
            "text_scale": page.text_scale(),
            "font": interface.get("font-name"),
            "animations": interface.get_bool("enable-animations"),
            "cursor": [interface.get("cursor-theme"), interface.get_int("cursor-size")],
            "icon_theme": interface.get("icon-theme"),
            "env": hypr.settings.env,
            "add_back": menu(page.advanced(), "Add a program back"),
        }


# Dock -----------------------------------------------------------------------------------------------------------


def app(app_id: str, name: str, categories: tuple[str, ...] = (), filename: str = "") -> App:
    return App(app_id, name, "", "", (), app_id.removesuffix(".desktop"), categories, filename or f"/{app_id}", None)


DOCK_APPS = [
    app("kitty.desktop", "kitty", ("System", "TerminalEmulator")),
    app("foot.desktop", "Foot", ("TerminalEmulator",)),
    app("calculator.desktop", "Calculator"),
    app("gimp.desktop", "GIMP"),
    *[app(f"a{i}.desktop", f"App {i}") for i in range(14)],
]
DESCRIBED = ["kitty.desktop", "gone.desktop", "@terminal", "@made-up", "@text-editor-x", "calculator.desktop", ""]
PIN_LISTS = [
    [],
    ["kitty.desktop", "@terminal"],
    ["calculator.desktop", "@terminal", "foot.desktop"],
    [a.id for a in DOCK_APPS[:16]],
    [a.id for a in DOCK_APPS[:17]],
    ["gone.desktop", "@made-up"],
]
DOCK_STEPS: list[list[tuple[str, object]]] = [
    [("pins", ["a1.desktop", "a2.desktop"]), ("add_pin", "a3.desktop"), ("add_pin", "a1.desktop"), ("add_pin", "")],
    [("pins", [a.id for a in DOCK_APPS[:16]]), ("add_pin", "gimp.desktop")],
    [("pins", ["x"] * 17)],
    [("wake_key", "super-tap")],
    [("wake_key", "none")],
    [("wake_key", "bogus")],
    [("wake_key", "super-tap"), ("wake_key", "super-tap")],
    [("wake_distance", 250.7), ("wake_distance", 30.0), ("wake_distance", 410.0)],
    [("orb_size", 96.9), ("orb_size", 47.0)],
    [("tile_size", 64.9), ("tile_size", 39.0), ("tile_size", 73.0)],
    [("arc_spacing", 1.3), ("arc_spacing", 0.5), ("arc_spacing", 1.7)],
    [("magnification", 1.8), ("magnification", 2.1)],
    [("animation_speed", 2.5), ("animation_speed", 0.2)],
    [("magnify", False), ("wake_on_approach", False)],
    [("monitor", "eDP-1"), ("monitor", "")],
]
OLD_WAKE = Bind("SUPER + SUPER_L", "neodesk dock wake", release=True)
OTHER_BIND = Bind("SUPER + B", "firefox")


def dock_case(terminals: str | None) -> dict[str, object]:
    with home() as (_root, dirs):
        if terminals is not None:
            dirs.config_home.mkdir(parents=True, exist_ok=True)
            (dirs.config_home / "xdg-terminals.list").write_text(terminals, encoding="utf-8")
        with mock.patch("neodesk.paths.resolve", return_value=SimpleNamespace(config_home=dirs.config_home)):
            page = dock_page.DockPage(Desktop(dirs), FakeHypr(), None, installed=lambda: DOCK_APPS)  # type: ignore[arg-type]
            described = [page.describe(e) for e in DESCRIBED]
            choices = []
            for pinned in PIN_LISTS:
                Desktop(dirs).set_config("dock", "pinned", tuple(pinned))
                choices.append([value for value, _ in page.pin_choices()])
        return {"terminals": terminals, "described": described, "choices": choices}


def dock_step_case(steps: list[tuple[str, object]]) -> dict[str, object]:
    with home() as (root, dirs):
        hypr = FakeHypr([OTHER_BIND, OLD_WAKE])
        desktop = Desktop(dirs)
        page = dock_page.DockPage(desktop, hypr, None, installed=lambda: DOCK_APPS)  # type: ignore[arg-type]
        sliders = {
            "wake_distance": lambda v: desktop.set_config("dock", "wake_distance", int(v)),
            "orb_size": lambda v: desktop.set_config("dock", "orb_size", int(v)),
            "tile_size": lambda v: desktop.set_config("dock", "tile_size", int(v)),
            "arc_spacing": lambda v: desktop.set_config("dock", "arc_spacing", float(v)),
            "magnification": lambda v: desktop.set_config("dock", "magnification", float(v)),
            "animation_speed": lambda v: desktop.set_config("dock", "animation_speed", float(v)),
        }
        actions: dict[str, Callable[[object], object]] = {
            "pins": page.set_pins,  # type: ignore[dict-item]
            "add_pin": lambda v: page.add_pin(str(v)),
            "wake_key": lambda v: page.set_wake_key(str(v)),
            "magnify": lambda v: desktop.set_config("dock", "magnify", v),  # type: ignore[arg-type]
            "wake_on_approach": lambda v: desktop.set_config("dock", "wake_on_approach", v),  # type: ignore[arg-type]
            "monitor": lambda v: desktop.set_config("dock", "monitor", v),  # type: ignore[arg-type]
            **sliders,
        }
        errors = [attempt(partial(actions[name], value), root) for name, value in steps]
        return {
            "steps": [list(step) for step in steps],
            "errors": errors,
            "config": config_text(dirs),
            "binds": [[b.keys, b.command, b.release] for b in hypr.settings.binds],
            "reloads": hypr.reloads,
        }


# Installed apps -------------------------------------------------------------------------------------------------

LISTED = [
    app("viewer.desktop", "Viewer", filename="/v"),
    App("tool.desktop", "tool", "", "", ("hammer", "Fix"), "x", (), "/t", None),
    app("big.desktop", "Big Game", filename="/b"),
    app("aur.desktop", "Áur Thing", filename="/a"),
    app("loose.desktop", "loose script", filename="/l"),
    app("wine-Programs-Notepad++.desktop", "Notepad++", filename="/w"),
    app("zero.desktop", "Zero", filename="/z"),
    app("half.desktop", "Half", filename="/h"),
]
INFOS = {
    "/v": packages.PackageInfo(packages.Source.REPOSITORY, "viewer", 2_000_000, system=False),
    "/t": packages.PackageInfo(packages.Source.REPOSITORY, "coreutils", 1_000, system=True),
    "/b": packages.PackageInfo(packages.Source.FLATPAK, "com.big.Game", 900_000_000, system=False),
    "/a": packages.PackageInfo(packages.Source.FOREIGN, "aur-thing", 2_500_000, system=False),
    "/z": packages.PackageInfo(packages.Source.REPOSITORY, "zero", 0, system=False),
    "/h": packages.PackageInfo(packages.Source.FOREIGN, None, 1_500_000, system=False),
}
QUERIES = ["", "photo", "VIEW", "hammer fix", "á", "game big", "nothing", "  ", "++"]
SIZES = [None, 0, 1, 499_999, 500_000, 1_500_000, 2_500_000, 3_500_000, 999_999_999, 12_345_678_901]


def installed_page(dirs: paths.XdgDirs, root: Path, removed: list[str]) -> installed_apps.InstalledAppsPage:
    system = root / "system"
    (system / "applications").mkdir(parents=True, exist_ok=True)
    (system / "applications" / "viewer.desktop").write_text(ENTRY, encoding="utf-8")

    def uninstall(info: packages.PackageInfo) -> None:
        if info.package == "com.big.Game":
            msg = "com.big.Game was not removed: busy"
            raise packages.UninstallError(msg)
        removed.append(str(info.package))

    return installed_apps.InstalledAppsPage(
        app_overrides.Overrides(dirs, [system]), lambda: LISTED, lambda _files: INFOS, uninstall
    )


def installed_cases() -> dict[str, object]:
    with home() as (root, dirs):
        removed: list[str] = []
        page = installed_page(dirs, root, removed)
        page.overrides.write(
            "viewer.desktop", app_overrides.with_value(page.overrides.read("viewer.desktop"), "hidden", True)
        )
        lists = []
        for query in QUERIES:
            for sort in installed_apps.SORTS:
                for shown in installed_apps.FILTERS:
                    page.query, page.sort, page.filter = query, sort, shown
                    rows = page.rows()
                    lists.append(
                        {
                            "query": query,
                            "sort": sort,
                            "filter": shown,
                            "rows": [[r.title, r.detail, r.app_icon, [a.label for a in r.actions]] for r in rows],
                        }
                    )
        page.query, page.sort, page.filter = "", "name", "all"
        removals = []
        for app_id in (
            "viewer.desktop",
            "viewer.desktop",
            "big.desktop",
            "big.desktop",
            "gone.desktop",
            "half.desktop",
        ):
            try:
                removals.append({"app": app_id, "message": page.remove(app_id), "error": None})
            except c.SettingError as err:
                removals.append({"app": app_id, "message": None, "error": str(err)})
        sizes = [
            {
                "size": size,
                "text": installed_apps.size_text(
                    packages.PackageInfo(packages.Source.REPOSITORY, "p", size, system=False)
                ),
            }
            for size in SIZES
        ]
        return {"lists": lists, "removals": removals, "removed": removed, "sizes": sizes}


# App overrides --------------------------------------------------------------------------------------------------

ENTRY = """[Desktop Entry]
Type=Application
Name=Viewer
Name[de]=Betrachter
GenericName=Image viewer
Comment=Look at pictures
Comment[fr]=Regarder
# the icon
Icon=viewer
Icon[de]=betrachter
Keywords=photo;
Keywords[de]=Foto;
Exec=viewer %f
Path=/srv
Categories=Graphics;

[Desktop Action new]
Name=New window
Exec=viewer --new
"""
CHANGES: list[list[tuple[str, object]]] = [
    [("name", "Photos")],
    [("name", "  Photos  ")],
    [("name", "Viewer")],
    [("icon", "photos")],
    [("icon", "   ")],
    [("command", "viewer --private %u")],
    [("command", 'viewer \'two words\' "x\\"y"')],
    [("working_folder", "")],
    [("working_folder", "/")],
    [("working_folder", "relative")],
    [("working_folder", "/does/not/exist")],
    [("environment", ("A=1", "B=two words", "C=it's", "D=a;b", "E=back\\slash", "F="))],
    [("environment", ("=1",))],
    [("environment", ("1A=2",))],
    [("environment", ("NOEQUALS",))],
    [("terminal", True)],
    [("categories", ("Graphics", "Viewer"))],
    [("categories", ())],
    [("keywords", ("photo", "picture", "  spaced"))],
    [("keywords", ("a;b",))],
    [("keywords", ("a\nb",))],
    [("hidden", True)],
    [("autostart", True)],
    [("autostart", True), ("autostart", False)],
    [("name", "  ")],
    [("command", "")],
    [("command", "a\nb")],
    [("command", "'open")],
    [("command", 'say "hi')],
    [("command", "end\\")],
    [("command", 'q "a\\')],
    [("command", "fine \\'quoted\\'")],
    [("hidden", "yes")],
    [("nothing", "x")],
    [("name", "Photos"), ("hidden", True), ("environment", ("A=1",)), ("autostart", True), ("reset", None)],
    [("autostart", "mine"), ("autostart", True)],
]


def override_case(steps: list[tuple[str, object]]) -> dict[str, object]:
    with home() as (root, dirs):
        system = root / "system" / "applications"
        system.mkdir(parents=True)
        (system / "viewer.desktop").write_text(ENTRY, encoding="utf-8")
        store = app_overrides.Overrides(dirs, [root / "system"])
        auto = dirs.config_home / "autostart" / "viewer.desktop"

        def step(name: str, value: object) -> None:
            if name == "reset":
                store.reset("viewer.desktop")
            elif value == "mine":
                auto.parent.mkdir(parents=True, exist_ok=True)
                auto.write_text("[Desktop Entry]\nName=mine\n", encoding="utf-8")
            else:
                changed = app_overrides.with_value(store.read("viewer.desktop"), name, value)  # type: ignore[arg-type]
                store.write("viewer.desktop", changed)

        errors = [attempt(partial(step, name, value), root) for name, value in steps]
        override = dirs.data_home / "applications" / "viewer.desktop"
        props = store.read("viewer.desktop")
        return {
            "steps": [[name, list(value) if isinstance(value, tuple) else value] for name, value in steps],
            "errors": errors,
            "override": override.read_text(encoding="utf-8") if override.exists() else None,
            "autostart": auto.read_text(encoding="utf-8") if auto.exists() else None,
            "modified": store.modified("viewer.desktop"),
            "props": [
                props.name,
                props.icon,
                props.command,
                props.working_folder,
                list(props.environment),
                props.terminal,
                list(props.categories),
                list(props.keywords),
                props.hidden,
                props.autostart,
            ],
        }


IDS = (
    "kde-editor.desktop",
    "../x.desktop",
    "viewer",
    "a b.desktop",
    ".desktop",
    "missing.desktop",
    "wine-Programs-Notepad++.desktop",
)


def override_id_cases() -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    with home() as (root, dirs):
        (root / "system" / "applications" / "kde").mkdir(parents=True)
        (root / "system" / "applications" / "kde" / "editor.desktop").write_text(ENTRY, encoding="utf-8")
        store = app_overrides.Overrides(dirs, [root / "nothing", root / "system"])
        found.extend(
            {
                "id": app_id,
                "read": outcome(partial(read_name, store, app_id), root),
                "modified": outcome(partial(store.modified, app_id), root),
                "paths": app_overrides._id_paths(app_id),
            }
            for app_id in IDS
        )
    return found


# Search & privacy -----------------------------------------------------------------------------------------------

FOLDERS = [
    "",
    "   ",
    "~/Projects",
    " ~/Projects ",
    "~",
    "/",
    "Projects",
    "~/notes.txt",
    "~/Gone",
    "~nobody",
    "/nope",
    "~/Projects/",
]
BROWSER_STEPS: list[list[tuple[str, object]]] = [
    [("set", ["chromium"])],
    [("set", [])],
    [("set", ["firefox"])],
    [("set", ["brave", "brave"])],
    [("set", ["vivaldi"]), ("add", "chromium"), ("add", "")],
    [("set", ["vivaldi"]), ("add", "vivaldi")],
    [("toggle", ("web_suggestions", False)), ("toggle", ("browser_history", False))],
    [("list", ("indexed_folders", ["~/a", "/b"])), ("list", ("excluded_folders", ["~/a", "~/a"]))],
]


def folder_case(key: str, value: str) -> dict[str, object]:
    with home() as (root, dirs):
        (root / "Projects").mkdir()
        (root / "notes.txt").write_text("x", encoding="utf-8")
        page = privacy.Privacy(Desktop(dirs))
        errors = [attempt(lambda: page.add_folder(key, value), root) for _ in range(2)]
        return {"key": key, "value": value, "errors": errors, "config": config_text(dirs)}


def browser_case(steps: list[tuple[str, object]]) -> dict[str, object]:
    with home() as (root, dirs):
        desktop = Desktop(dirs)
        page = privacy.Privacy(desktop)

        def run(name: str, value: object) -> None:
            if name == "set":
                page.set_browsers(value)
            elif name == "add":
                if value:
                    page.set_browsers((*page.search().browsers, value))
            elif name == "toggle":
                desktop.set_config("search", *value)  # type: ignore[misc]
            else:
                desktop.set_config("search", value[0], tuple(value[1]))  # type: ignore[index]

        errors = [attempt(partial(run, name, value), root) for name, value in steps]
        return {
            "steps": [[n, list(v) if isinstance(v, tuple) else v] for n, v in steps],
            "errors": errors,
            "config": config_text(dirs),
            "choices": menu(page.advanced(), "Read another browser"),
        }


def privacy_cases() -> dict[str, object]:
    folders = [folder_case(key, value) for key in ("indexed_folders", "excluded_folders") for value in FOLDERS]
    browsers = [browser_case(steps) for steps in BROWSER_STEPS]
    with home() as (root, dirs):
        page = privacy.Privacy(Desktop(dirs))
        actions_run = {"cleared": page.clear_usage(), "rebuild": attempt(page.rebuild, root)}
    return {"folders": folders, "browsers": browsers, "actions": actions_run}


# Wallpaper and About --------------------------------------------------------------------------------------------

IMAGES = [
    "~/a.png",
    "~/b.JPG",
    "~/c.jpeg",
    "~/d.webp",
    "~/e.gif",
    "~/notes.txt",
    "~/dir.png",
    "~/missing.png",
    "rel.png",
    "~",
    "/",
    "~/.png",
    "~/x.tar.PNG",
    " ~/a.png",
    "~/a.png ",
]
COLOURS = ["#0d0809", " #A1B2C3 ", "#12345", "#a1b2c3ff", "0d0809", "#GGGGGG", "", "#abcdef\n"]
LOCK_CONFS = [
    "",
    "general {\n}\n",
    "general {\n}\n\n",
    "background {\n    color = rgb(0,0,0)\n}\n",
    "general {\n}\nbackground {\n    monitor =\n    path = /old.png\n    blur_passes = 2\n}\n",
    "background {\n  path=/a.png\n  path = /b.png\n}\nbackground {\n    path = /c.png\n}\n",
    "  background   {\npath   =   /spaced.png   \n  }\n",
    "background {\n}\n",
    "label {\n    path = /not-bg.png\n}\n",
]
MONITOR_ENTRIES = [
    ["HDMI-A-1=~/a.png"],
    ["HDMI-A-1=~/a.png", "HDMI-A-1=~/b.JPG", "eDP-1 = ~/c.jpeg "],
    ["=~/a.png"],
    ["HDMI-A-1="],
    ["no-equals"],
    ["DP-1=~/notes.txt"],
    ["DP-1=~/a.png=x"],
]
MEMINFO = [
    "MemTotal:        7975612 kB\nMemFree: 1 kB\n",
    "MemFree: 1 kB\nMemTotal: 16384000 kB\n",
    "MemFree: 1\n",
    "MemTotal: 1 kB\n",
    "MemTotal: 1073741824 kB\n",
    "MemTotal:\t\t52428 kB",
]
DMI = [
    ("Apple Inc.\n", "MacBookAir8,2\n"),
    ("LENOVO", "LENOVO"),
    (None, "Box\n"),
    ("  ", "  "),
    (None, None),
    ("Vendor", None),
]
OS_RELEASE: list[list[str | None]] = [
    ['NAME=Arch\nPRETTY_NAME="Arch Linux"\n'],
    [None, "PRETTY_NAME=Fedora Linux 41 (Workstation Edition)\n"],
    ["NAME=x\n", 'PRETTY_NAME="Second"\n'],
    ["PRETTY_NAME=  'quoted'  \n"],
    ['PRETTY_NAME=""\n', "PRETTY_NAME=Next\n"],
    ["ID=arch\nPRETTY_NAME=a=b\n"],
]
NAMES = [
    "  Randy's Mac Air! ",
    "---",
    "",
    "MacBook",
    "Ünïcödé Mac",
    "ΣΊΣΥΦΟΣ",
    "İstanbul",
    "a__b",
    "x²y",
    "日本語 PC",
    "   tab\tname  ",
]


def monitor_case(root: Path, dirs: paths.XdgDirs, entries: list[str]) -> dict[str, object]:
    page = wallpaper_page.Wallpaper(Desktop(dirs))
    Desktop(dirs).set_config("wallpaper", "per_monitor", ("eDP-1=~/d.webp",))
    errors = [attempt(partial(page.add_monitor_image, e), root) for e in entries]
    return {"entries": entries, "errors": errors, "config": config_text(dirs)}


def wallpaper_cases() -> dict[str, object]:
    with home() as (root, dirs):
        for name in ("a.png", "b.JPG", "c.jpeg", "d.webp", "e.gif", ".png", "x.tar.PNG"):
            (root / name).write_bytes(PNG)
        (root / "notes.txt").write_text("x", encoding="utf-8")
        (root / "dir.png").mkdir()
        images = []
        for value in IMAGES:
            try:
                images.append({"value": value, "path": plain(str(wp.check_image(value, root)), root), "error": None})
            except c.SettingError as err:
                images.append({"value": value, "path": None, "error": plain(str(err), root)})
        monitors = [monitor_case(root, dirs, entries) for entries in MONITOR_ENTRIES]
    colours = []
    for value in COLOURS:
        try:
            colours.append({"value": value, "colour": wp.check_colour(value), "error": None})
        except c.SettingError as err:
            colours.append({"value": value, "colour": None, "error": str(err)})
    image = Path("/home/u/lock.png")
    locks = [
        {"conf": conf, "with": wp.with_lock_image(conf, image), "image": wp.lock_image(conf)} for conf in LOCK_CONFS
    ]
    return {"images": images, "colours": colours, "locks": locks, "monitors": monitors}


def about_cases() -> dict[str, list[dict[str, object]]]:
    found: dict[str, list[dict[str, object]]] = {"memory": [], "model": [], "os": [], "static": []}
    with tempfile.TemporaryDirectory() as scratch:
        folder = Path(scratch)
        for i, text in enumerate(MEMINFO):
            path = folder / f"meminfo{i}"
            path.write_text(text, encoding="utf-8")
            found["memory"].append({"text": text, "memory": about.memory(path)})
        found["memory"].append({"text": None, "memory": about.memory(folder / "none")})
        for i, (vendor, product) in enumerate(DMI):
            dmi = folder / f"dmi{i}"
            dmi.mkdir()
            for name, value in (("sys_vendor", vendor), ("product_name", product)):
                if value is not None:
                    (dmi / name).write_text(value, encoding="utf-8")
            found["model"].append({"vendor": vendor, "product": product, "model": about.model_name(dmi)})
        for i, texts in enumerate(OS_RELEASE):
            files = []
            for j, content in enumerate(texts):
                path = folder / f"os{i}-{j}"
                if content is not None:
                    path.write_text(content, encoding="utf-8")
                files.append(path)
            found["os"].append({"files": texts, "os": about.os_name(tuple(files))})
    found["static"] = [{"name": name, "static": about.static_name(name)} for name in NAMES]
    return found


def main() -> int:
    cases = {
        "with_defaults": with_defaults_cases(),
        "terminals": terminal_cases(),
        "decode": decode_cases(),
        "appearance": [appearance_case(steps) for steps in APPEARANCE_STEPS],
        "dock": [dock_case(text) for text in (None, "foot.desktop\n", "gone.desktop\n# x\n")],
        "dock_steps": [dock_step_case(steps) for steps in DOCK_STEPS],
        "installed": installed_cases(),
        "overrides": [override_case(steps) for steps in CHANGES],
        "override_ids": override_id_cases(),
        "privacy": privacy_cases(),
        "wallpaper": wallpaper_cases(),
        "about": about_cases(),
    }
    text = json.dumps(cases, ensure_ascii=False, indent=1)
    OUT.write_text(text + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
