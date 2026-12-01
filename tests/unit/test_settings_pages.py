"""AC-APPEARANCE/DOCKSET/WALLPAPER/PRIVACY/ABOUT: each control changes its real setting through its backend."""

import dataclasses
from collections.abc import Sequence
from pathlib import Path
from typing import Any, override

import pytest
from gi.repository import Gio

from neodesk import config, paths
from neodesk.compositor.base import CompositorError
from neodesk.compositor.hyprland_settings import Bind, HyprSettings, Store
from neodesk.desktop_entries import App
from neodesk.helper import client
from neodesk.indexer import service
from neodesk.launcher import ranking
from neodesk.settings import controls as c
from neodesk.settings.backends import wallpaper as wp
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import about, appearance, dock_page, privacy, wallpaper_page
from neodesk.theme import model
from neodesk.theme.render import neodesk_css
from tests.settings_fakes import keyfile_interface

PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 16


class FakeHypr:
    def __init__(self) -> None:
        self.settings = HyprSettings()
        self.env: dict[str, str] = {}
        self.reloads = 0

    def set_env(self, name: str, value: str) -> None:
        self.env[name] = value

    def set_binds(self, binds: Sequence[Bind]) -> None:
        self.settings.binds = list(binds)

    def reload(self) -> None:
        self.reloads += 1


def controls(spec: c.PageSpec) -> dict[str, Any]:  # each test knows which kind of control it reads
    found = {}
    for section in [*spec.basic(), *spec.advanced()]:
        for control in section.controls:
            found[control.label] = control
    return found


@pytest.fixture
def desktop(xdg_env: paths.XdgDirs) -> Desktop:
    return Desktop(xdg_env)


@pytest.fixture
def interface() -> Interface:
    return Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))


def test_appearance_controls(desktop: Desktop, interface: Interface) -> None:
    restyled: list[tuple[str, float]] = []
    applied: list[tuple[str, str]] = []
    hypr = FakeHypr()
    page = appearance.Appearance(
        desktop,
        interface,
        hypr,  # type: ignore[arg-type]  # a stand-in with the two methods the page uses
        lambda t, look: restyled.append((t.key, look.glass_opacity)),
        lambda t, previous: applied.append((t.key, previous.key)),
    )
    ctl = controls(page.spec())
    ctl["Theme"].set("slate")
    assert desktop.load().appearance.theme == "slate"
    assert restyled[-1] == ("slate", 0.88)
    assert applied == [("slate", "rose-gold")], "the other programs are themed from the old colours"
    ctl["Animations"].set("off")
    assert desktop.load().appearance.animations == "off"
    assert interface.get_bool("enable-animations") is False
    ctl["Glass opacity"].set(0.95)
    assert desktop.load().appearance.glass_opacity == 0.95
    with pytest.raises(c.SettingError, match=r"from 0\.88"):
        ctl["Glass opacity"].set(0.5)
    ctl["Text size"].set("1.3")
    assert interface.get_number("text-scaling-factor") == 1.3
    assert ctl["Text size"].get() == "1.3"
    ctl["Cursor size"].set("48")
    assert interface.get_int("cursor-size") == 48
    assert hypr.env["XCURSOR_SIZE"] == "48"
    ctl["Interface font"].set("Inter 12")
    assert interface.get("font-name") == "Inter 12"
    ctl["Programs NeoDesk themes"].set(["waybar", "gtk"])
    ctl["Add a program back"].set("mako")
    assert desktop.load().appearance.themed_surfaces == ("waybar", "gtk", "mako")


def test_dock_controls(desktop: Desktop) -> None:
    apps = [App(f"a{i}.desktop", f"App {i}", "", "", (), f"a{i}", (), f"/a{i}.desktop", None) for i in range(20)]
    hypr = FakeHypr()
    page = dock_page.DockPage(desktop, hypr, None, installed=lambda: apps)  # type: ignore[arg-type]
    ctl = controls(page.spec())
    ctl["Pinned apps, left to right"].set(["a1.desktop", "a2.desktop"])
    ctl["Pin an app"].set("a3.desktop")
    assert desktop.load().dock.pinned == ("a1.desktop", "a2.desktop", "a3.desktop")
    with pytest.raises(c.SettingError, match="at most 16"):
        ctl["Pinned apps, left to right"].set([a.id for a in apps])
    assert page.describe("a2.desktop") == "App 2"
    assert page.describe("@terminal") == "not installed (default terminal)"
    ctl["Wake key"].set("super-tap")
    assert hypr.settings.binds == [dock_page.WAKE_BIND]
    assert hypr.reloads == 1, "a new binding takes effect at once"
    ctl["Wake key"].set("super-tap")
    assert hypr.reloads == 1, "an unchanged binding does not reload Hyprland"
    ctl["Wake key"].set("none")
    assert hypr.settings.binds == []
    assert desktop.load().dock.wake_key == "none"
    ctl["Orb size"].set(96.0)
    assert desktop.load().dock.orb_size == 96
    ctl["Arc spacing"].set(1.3)
    assert ctl["Magnify on hover"].get() is True, "on by default, as the owner asked"
    assert ctl["Size"].get() == 1.5
    ctl["Magnify on hover"].set(False)
    assert desktop.load().dock.magnify is False
    ctl["Magnify on hover"].set(True)
    ctl["Size"].set(1.8)
    assert (desktop.load().dock.arc_spacing, desktop.load().dock.magnification) == (1.3, 1.8)
    for label, rejected in (("Arc spacing", 0.5), ("Arc spacing", 1.7), ("Size", 0.9), ("Size", 2.1)):
        with pytest.raises(c.SettingError, match=rf"expected a value from .* got {rejected}"):
            ctl[label].set(rejected)
    assert (desktop.load().dock.arc_spacing, desktop.load().dock.magnification) == (1.3, 1.8), "nothing changed"
    desktop.set_config("dock", "magnification", 1.2)  # changed elsewhere (the config file, another Settings)
    assert (ctl["Arc spacing"].get(), ctl["Size"].get()) == (1.3, 1.2), "the page shows the saved values"
    assert ctl["Monitor"].options() == [("", "Chosen by the compositor")]
    # Tile size (owner, 2026-11-30): the whole tile, whole pixels, 40 to 72, by default today's 56.
    assert ctl["Tile size"].get() == 56
    ctl["Tile size"].set(64.9)
    assert desktop.load().dock.tile_size == 64
    for rejected in (39.0, 73.0):
        with pytest.raises(c.SettingError, match=rf"expected a value from 40 to 72, got {int(rejected)}"):
            ctl["Tile size"].set(rejected)
    assert desktop.load().dock.tile_size == 64, "nothing changed"


def test_dock_wake_key_needs_hyprland(desktop: Desktop) -> None:
    page = dock_page.DockPage(desktop, None, None, installed=list)
    with pytest.raises(c.SettingError, match="needs Hyprland"):
        page.set_wake_key("super-tap")


def test_privacy_controls(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    (xdg_env.home / "Projects").mkdir()
    page = privacy.Privacy(desktop)
    ctl = controls(page.spec())
    ctl["Web suggestions"].set(False)
    assert desktop.load().search.web_suggestions is False
    ctl["Add an indexed folder"].set("~/Projects")
    assert desktop.load().search.indexed_folders == ("~", "~/Projects")
    with pytest.raises(c.SettingError, match="not a folder"):
        ctl["Leave a folder out"].set("~/Missing")
    ctl["Browsers read"].set(["chromium"])
    assert desktop.load().search.browsers == ("chromium",)
    ranking.Usage(xdg_env.state_dir / ranking.USAGE_FILE).record("app:x")
    assert ctl["Clear usage history"].run() == "Usage history cleared"
    assert not (xdg_env.state_dir / ranking.USAGE_FILE).exists()
    with pytest.raises(c.SettingError, match="not running"):
        ctl["Rebuild the index"].run()


def test_wallpaper_controls(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    (xdg_env.home / "w.png").write_bytes(PNG)
    lock = xdg_env.config_home / "hypr" / "hyprlock.conf"
    lock.parent.mkdir(parents=True)
    lock.write_text("background {\n    path = /old.png\n}\n")
    page = wallpaper_page.Wallpaper(desktop)
    ctl = controls(page.spec())
    ctl["Image"].set("~/w.png")
    assert (desktop.load().wallpaper.mode, desktop.load().wallpaper.image) == ("image", "~/w.png")
    with pytest.raises(c.SettingError):
        ctl["Colour"].set("blue")
    ctl["Add a monitor image"].set("HDMI-A-1=~/w.png")
    assert desktop.load().wallpaper.per_monitor == ("HDMI-A-1=~/w.png",)
    with pytest.raises(c.SettingError, match="OUTPUT=path"):
        ctl["Add a monitor image"].set("~/w.png")
    ctl["Lock screen image"].set("~/w.png")
    assert f"path = {xdg_env.home / 'w.png'}" in lock.read_text()
    assert (lock.parent / "hyprlock.conf.before-neodesk").read_text() == "background {\n    path = /old.png\n}\n"
    assert ctl["Lock screen image"].get() == str(xdg_env.home / "w.png")


def test_lock_image_goes_through_an_adopted_template(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    (xdg_env.home / "w.png").write_bytes(PNG)
    template = xdg_env.config_home / "neodesk" / "templates" / "hyprlock"
    template.parent.mkdir(parents=True)
    template.write_text("background {\n    color = rgba({{bg}}ff)\n}\n")
    (xdg_env.config_home / "hypr").mkdir(parents=True)
    wallpaper_page.Wallpaper(desktop).set_lock_image("~/w.png")
    rendered = (xdg_env.config_home / "hypr" / "hyprlock.conf").read_text()
    assert f"rgba({model.builtin('rose-gold').bg.bare}ff)" in rendered
    assert f"path = {xdg_env.home / 'w.png'}" in rendered
    assert "{{" in template.read_text()


def test_about_lists_facts(desktop: Desktop) -> None:
    class Name:
        value = "my-laptop"

        def get(self) -> str:
            return self.value

        def set(self, name: str) -> None:
            self.value = name

    ctl = controls(about.About(desktop, Name()).spec())  # type: ignore[arg-type]
    assert ctl["Device name"].get() == "my-laptop"
    for label in ("Model", "Processor", "Memory", "Operating system", "Kernel", "NeoDesk", "System", "Home"):
        assert ctl[label].get()


def test_config_has_documented_defaults_for_the_new_sections() -> None:
    assert config.DEFAULT.wallpaper.mode == "colour"
    assert config.DEFAULT.dock.wake_key == "super-tap"
    assert config.DEFAULT.search.browsers == config.BROWSERS
    assert config.DEFAULT.network.open_login_pages is True
    assert Path(config.render(config.DEFAULT)).name


def test_wallpaper_slideshow_and_login_image(
    desktop: Desktop, xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch
) -> None:
    (xdg_env.home / "shows").mkdir()
    (xdg_env.home / "shows" / "a.png").write_bytes(PNG)
    (xdg_env.home / "empty").mkdir()
    page = wallpaper_page.Wallpaper(desktop)
    page.set_slideshow("~/shows")
    assert desktop.load().wallpaper.slideshow_folder == "~/shows"
    with pytest.raises(c.SettingError, match="no PNG"):
        page.set_slideshow("~/empty")
    page.set_slideshow("")
    assert desktop.load().wallpaper.slideshow_folder == ""
    calls: list[list[str]] = []

    def fake_run(argv: Sequence[str]) -> tuple[int, str]:
        calls.append(list(argv))
        return (0, "") if len(calls) == 1 else (126, "")

    monkeypatch.setattr(client, "run_status", fake_run)
    assert "next login" in page.set_login_image("~/shows/a.png")
    image = str(xdg_env.home / "shows/a.png")
    assert calls[0] == [client.PKEXEC, str(client.HELPER), "sddm-background", image]
    with pytest.raises(c.SettingError, match="administrator password was not given"):
        page.set_login_image("~/shows/a.png")
    with pytest.raises(c.SettingError, match="does not exist"):
        page.set_lock_image("~/shows/a.png")


def test_dock_page_lists_monitors(desktop: Desktop) -> None:
    from neodesk.compositor import hyprland  # noqa: PLC0415

    fixture = (Path(__file__).parents[1] / "fixtures" / "hyprland" / "monitors-laptop.json").read_text()
    backend = hyprland.Hyprland(lambda _args: fixture)
    page = dock_page.DockPage(desktop, None, backend, installed=list)
    assert page.monitors()[1][0] == "eDP-1"

    def broken(_args: Sequence[str]) -> str:
        msg = "not running"
        raise CompositorError(msg)

    offline = dock_page.DockPage(desktop, None, hyprland.Hyprland(broken), installed=list)
    assert offline.monitors() == [("", "Chosen by the compositor")]


def test_the_configured_dock_key_is_applied_and_replaces_the_old_wake_binding() -> None:
    # The warm host applies the setting when it starts: the default "super-tap" must work without Settings
    # ever being opened, and a binding from an earlier version (the tap only woke the orb) is replaced.
    hypr = FakeHypr()
    old = Bind("SUPER + SUPER_L", "neodesk dock wake", release=True)
    other = Bind("SUPER + B", "firefox")
    hypr.settings.binds = [other, old]
    assert dock_page.apply_wake_key(hypr, "super-tap")  # type: ignore[arg-type]
    assert hypr.settings.binds == [other, dock_page.WAKE_BIND]
    assert dock_page.WAKE_BIND.command == "neodesk dock toggle"
    assert not dock_page.apply_wake_key(hypr, "super-tap")  # type: ignore[arg-type]
    assert hypr.reloads == 1
    assert dock_page.apply_wake_key(hypr, "none")  # type: ignore[arg-type]
    assert hypr.settings.binds == [other]


# The gaps in the Settings criteria (PLAN.md assessment 2026-11-20): each control through its page.


def install_theme(xdg_env: paths.XdgDirs, name: str, *, cursors: bool = False) -> None:
    """An icon theme (an index.theme listing its folders) or a cursor theme (a cursors/ folder) in ~/.local/share."""
    folder = xdg_env.data_home / "icons" / name
    if cursors:
        (folder / "cursors").mkdir(parents=True)
    else:
        folder.mkdir(parents=True)
        (folder / "index.theme").write_text(f"[Icon Theme]\nName={name}\nDirectories=48x48/apps\n", encoding="utf-8")


def appearance_page(
    desktop: Desktop,
    interface: Interface,
    hypr: Store | None = None,
    restyled: list[config.AppearanceConfig] | None = None,
) -> dict[str, Any]:
    looks = restyled if restyled is not None else []
    page = appearance.Appearance(
        desktop, interface, hypr, lambda _theme, look: looks.append(look), lambda _theme, _previous: None
    )
    return controls(page.spec())


def test_icon_theme_is_set_followed_and_checked(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    """AC-APPEARANCE-1: Icons sets GTK's icon theme, shows one set elsewhere, and refuses one not installed."""
    install_theme(xdg_env, "Fancy")
    install_theme(xdg_env, "Plain")
    install_theme(xdg_env, "Pointer", cursors=True)  # a cursor theme is not an icon theme
    backend = Gio.memory_settings_backend_new()
    elsewhere = Gio.Settings.new_with_backend(SCHEMA, backend)  # another program: gsettings, a GNOME tool
    ctl = appearance_page(desktop, Interface(Gio.Settings.new_with_backend(SCHEMA, backend)))
    names = [value for value, _ in ctl["Icons"].options()]
    assert {"Fancy", "Plain"} <= set(names)
    assert "Pointer" not in names
    ctl["Icons"].set("Fancy")
    assert elsewhere.get_string("icon-theme") == "Fancy"
    elsewhere.set_string("icon-theme", "Plain")
    assert ctl["Icons"].get() == "Plain", "the page shows the theme set elsewhere"
    for missing in ("Missing", "Pointer", ""):
        with pytest.raises(c.SettingError, match="not an installed icon theme"):
            ctl["Icons"].set(missing)
    assert elsewhere.get_string("icon-theme") == "Plain", "nothing changed"


def test_font_text_size_and_animations_survive_a_restart(
    desktop: Desktop, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    """AC-APPEARANCE-1: font, text size and animations are kept on disk and read back after a restart."""
    store = tmp_path / "gsettings.ini"
    ctl = appearance_page(desktop, keyfile_interface(store))
    ctl["Interface font"].set("  Inter 12 ")
    ctl["Text size"].set("1.3")
    ctl["Animations"].set("reduced")
    for label, bad, why in (
        ("Interface font", "   ", "font family and size"),
        ("Text size", "2.0", "not a text size"),
        ("Text size", "large", "not a text size"),
        ("Animations", "slow", "expected one of"),
    ):
        with pytest.raises(c.SettingError, match=why):
            ctl[label].set(bad)
    restarted_interface = keyfile_interface(store)  # a new process reading what the first one saved
    restarted = appearance_page(Desktop(paths.resolve()), restarted_interface)
    assert (restarted["Interface font"].get(), restarted["Text size"].get(), restarted["Animations"].get()) == (
        "Inter 12",
        "1.3",
        "reduced",
    )
    assert restarted_interface.get_number("text-scaling-factor") == 1.3
    assert restarted_interface.get_bool("enable-animations") is False, "GTK apps animate no more after the restart"
    assert config.load(xdg_env.config_file).appearance.animations == "reduced", "NeoDesk's surfaces read this file"


def test_blur_and_corner_radius_restyle_the_glass(desktop: Desktop, interface: Interface) -> None:
    """AC-APPEARANCE-2: Blur and Corner radius are saved and restyle NeoDesk; out-of-range values change nothing."""
    restyled: list[config.AppearanceConfig] = []
    ctl = appearance_page(desktop, interface, restyled=restyled)
    ctl["Blur"].set(30.0)
    ctl["Corner radius"].set(12.0)
    look = desktop.load().appearance
    assert (look.glass_blur, look.corner_radius) == (30, 12)
    assert (restyled[-1].glass_blur, restyled[-1].corner_radius) == (30, 12), "the surfaces are restyled at once"
    css = neodesk_css.render(model.builtin(look.theme), look.glass_opacity, look.glass_blur, look.corner_radius)
    assert "backdrop-filter: blur(30px);" in css
    assert ".neodesk-sheet { border-radius: 12px; }" in css
    ctl["Blur"].set(float(config.GLASS_BLUR_MIN))  # the lowest: glass is always frosted
    assert restyled[-1].glass_blur == config.GLASS_BLUR_MIN
    count = len(restyled)
    below = float(config.GLASS_BLUR_MIN - 1)  # clear glass
    for label, bad in (
        ("Blur", 49.0),
        ("Blur", below),
        ("Blur", -1.0),
        ("Corner radius", 5.0),
        ("Corner radius", 37.0),
    ):
        with pytest.raises(c.SettingError, match=rf"expected a value from \d+ to \d+, got {int(bad)}"):
            ctl[label].set(bad)
    assert (desktop.load().appearance.glass_blur, desktop.load().appearance.corner_radius) == (
        config.GLASS_BLUR_MIN,
        12,
    )
    assert len(restyled) == count, "a rejected value restyles nothing"
    desktop.set_config("appearance", "corner_radius", 20)  # changed elsewhere (the config file)
    assert ctl["Corner radius"].get() == 20


def test_cursor_theme_reaches_gtk_and_hyprland(desktop: Desktop, xdg_env: paths.XdgDirs, interface: Interface) -> None:
    """AC-APPEARANCE-2: Cursor theme sets GTK's and Hyprland's cursor (now and next session); others are refused."""
    install_theme(xdg_env, "Pointer", cursors=True)
    install_theme(xdg_env, "Fancy")  # icons only, no cursors
    hypr_lua = xdg_env.config_home / "hypr" / "hyprland.lua"
    hypr_lua.parent.mkdir(parents=True)
    hypr_lua.write_text("-- mine\n", encoding="utf-8")
    applied: list[str] = []
    store = Store(xdg_env, applied.append)
    ctl = appearance_page(desktop, interface, store)
    assert "Pointer" in [value for value, _ in ctl["Cursor theme"].options()]
    ctl["Cursor theme"].set("Pointer")
    assert interface.get("cursor-theme") == "Pointer"
    assert 'hl.env("XCURSOR_THEME", "Pointer")' in applied, "Hyprland is told at once"
    assert Store(xdg_env, applied.append).settings.env["XCURSOR_THEME"] == "Pointer", "and keeps it for next time"
    assert ctl["Cursor theme"].get() == "Pointer"
    count = len(applied)
    for label, bad, why in (
        ("Cursor theme", "Fancy", "not an installed cursor theme"),
        ("Cursor theme", "Missing", "not an installed cursor theme"),
        ("Cursor size", "20", "one of 16, 24, 32, 48, 64"),
        ("Cursor size", "big", "one of 16"),
    ):
        with pytest.raises(c.SettingError, match=why):
            ctl[label].set(bad)
    assert (interface.get("cursor-theme"), len(applied)) == ("Pointer", count), "nothing changed"
    assert store.settings.env["XCURSOR_THEME"] == "Pointer"


def test_wake_on_approach_is_saved_followed_and_kept(desktop: Desktop) -> None:
    """AC-DOCKSET-1: the approach switch is saved for the dock, shows a change made elsewhere, survives a restart."""
    ctl = controls(dock_page.DockPage(desktop, None, None, installed=list).spec())
    seen: list[bool] = []
    desktop.on_config_changed.append(lambda cfg: seen.append(cfg.dock.wake_on_approach))
    assert ctl["Wake when the pointer comes near"].get() is True
    ctl["Wake when the pointer comes near"].set(False)
    assert seen == [False], "the running dock is told"
    restarted = controls(dock_page.DockPage(Desktop(paths.resolve()), None, None, installed=list).spec())
    assert restarted["Wake when the pointer comes near"].get() is False
    with pytest.raises(c.SettingError, match="true or false"):
        ctl["Wake when the pointer comes near"].set("yes")
    assert desktop.load().dock.wake_on_approach is False
    desktop.set_config("dock", "wake_on_approach", True)  # changed elsewhere
    assert ctl["Wake when the pointer comes near"].get() is True


def test_wake_distance_and_animation_speed(desktop: Desktop) -> None:
    """AC-DOCKSET-2: Wake distance and Animation speed are saved; values outside their ranges change nothing."""
    ctl = controls(dock_page.DockPage(desktop, None, None, installed=list).spec())
    ctl["Wake distance"].set(250.0)
    ctl["Animation speed"].set(2.5)
    dock = Desktop(paths.resolve()).load().dock
    assert (dock.wake_distance, dock.animation_speed) == (250, 2.5)
    for label, bad in (
        ("Wake distance", 30.0),
        ("Wake distance", 410.0),
        ("Animation speed", 0.2),
        ("Animation speed", 4.5),
    ):
        with pytest.raises(c.SettingError, match=r"expected a value from"):
            ctl[label].set(bad)
    assert (ctl["Wake distance"].get(), ctl["Animation speed"].get()) == (250, 2.5), "nothing changed"
    desktop.set_config("dock", "animation_speed", 0.5)  # changed elsewhere
    assert ctl["Animation speed"].get() == 0.5


def test_wallpaper_show_colour_and_fit_reach_the_background(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    """AC-WALLPAPER-1: Show, Colour and Fit decide what the wallpaper surface draws; bad values change nothing."""
    (xdg_env.home / "w.png").write_bytes(PNG)
    ctl = controls(wallpaper_page.Wallpaper(desktop).spec())

    def drawn() -> wp.Background:  # what the wallpaper surface draws on a monitor, from the saved settings
        return wp.background(config.load(xdg_env.config_file).wallpaper, "eDP-1", xdg_env.home)

    ctl["Colour"].set(" #A1B2C3 ")
    assert ctl["Colour"].get() == "#a1b2c3"
    assert drawn() == wp.Background(None, "#a1b2c3", "fill")
    ctl["Image"].set("~/w.png")
    ctl["Fit"].set("centre")
    assert drawn() == wp.Background(xdg_env.home / "w.png", "#a1b2c3", "centre")
    ctl["Show"].set("colour")
    assert drawn() == wp.Background(None, "#a1b2c3", "centre"), "the image is kept but not shown"
    for label, bad, why in (
        ("Colour", "#12345", "not a colour"),
        ("Colour", "#a1b2c3ff", "not a colour"),
        ("Fit", "tile", "expected one of"),
        ("Show", "video", "expected one of"),
    ):
        with pytest.raises(c.SettingError, match=why):
            ctl[label].set(bad)
    restarted = controls(wallpaper_page.Wallpaper(Desktop(paths.resolve())).spec())
    shown = (restarted["Show"].get(), restarted["Colour"].get(), restarted["Fit"].get())
    assert shown == ("colour", "#a1b2c3", "centre"), "nothing changed, and it is all kept"
    desktop.set_config("wallpaper", "mode", "image")  # changed elsewhere
    assert ctl["Show"].get() == "image"


def test_slideshow_interval(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    """AC-WALLPAPER-2: Change every sets how long each slideshow image stays; values out of range change nothing."""
    (xdg_env.home / "shows").mkdir()
    for name in ("a.png", "b.png", "c.png"):
        (xdg_env.home / "shows" / name).write_bytes(PNG)
    ctl = controls(wallpaper_page.Wallpaper(desktop).spec())
    ctl["Image"].set("~/shows/a.png")
    ctl["Slideshow folder"].set("~/shows")
    ctl["Change every"].set(45.0)
    assert ctl["Change every"].get() == 45
    settings = config.load(xdg_env.config_file).wallpaper
    shown = [wp.background(settings, "eDP-1", xdg_env.home, now=minute * 60.0).image for minute in (0, 44, 45, 90)]
    assert [p.name for p in shown if p] == ["a.png", "a.png", "b.png", "c.png"], "a new image every 45 minutes"
    for bad in (0.0, 1441.0):
        with pytest.raises(c.SettingError, match=r"from 1 to 1440"):
            ctl["Change every"].set(bad)
    assert config.load(xdg_env.config_file).wallpaper.slideshow_minutes == 45, "nothing changed"


def test_browser_history_switch(desktop: Desktop) -> None:
    """AC-PRIVACY-1: the browser-history switch is saved, follows a change made elsewhere and survives a restart."""
    ctl = controls(privacy.Privacy(desktop).spec())
    assert ctl["Websites from browser history"].get() is True
    ctl["Websites from browser history"].set(False)
    restarted = controls(privacy.Privacy(Desktop(paths.resolve())).spec())
    assert restarted["Websites from browser history"].get() is False, "the launcher reads it from the same file"
    with pytest.raises(c.SettingError, match="true or false"):
        ctl["Websites from browser history"].set("no")
    assert desktop.load().search.browser_history is False
    desktop.set_config("search", "browser_history", True)  # changed elsewhere
    assert ctl["Websites from browser history"].get() is True


def test_adding_an_exclusion(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    """AC-PRIVACY-2: Leave a folder out adds it once to what the index skips; a path that is not a folder is refused."""
    (xdg_env.home / "Private").mkdir()
    (xdg_env.home / "notes.txt").write_text("x", encoding="utf-8")
    ctl = controls(privacy.Privacy(desktop).spec())
    ctl["Leave a folder out"].set(" ~/Private ")
    ctl["Leave a folder out"].set("~/Private")  # twice: listed once
    assert ctl["Left out"].get() == ("~/Private",)
    rules = service.rules_from(desktop.load(), xdg_env.home)
    assert rules.is_excluded(str(xdg_env.home / "Private" / "tax.pdf"))
    assert not rules.is_excluded(str(xdg_env.home / "Public"))
    for bad in ("Private", "~/notes.txt", "~/Gone"):
        with pytest.raises(c.SettingError, match="not a folder"):
            ctl["Leave a folder out"].set(bad)
    assert desktop.load().search.excluded_folders == ("~/Private",), "nothing changed"
    ctl["Left out"].set([])
    assert desktop.load().search.excluded_folders == ()


# Failures the pages once let through as exceptions (found porting them to Rust): each is now the page's message.


def test_hyprland_refusing_the_cursor_is_the_pages_message(desktop: Desktop, interface: Interface) -> None:
    class Refusing(FakeHypr):
        @override
        def set_env(self, name: str, value: str) -> None:
            msg = "Hyprland is not running"
            raise CompositorError(msg)

    ctl = appearance_page(desktop, interface, Refusing())  # type: ignore[arg-type]
    with pytest.raises(c.SettingError, match=r"^Hyprland is not running$"):
        ctl["Cursor size"].set("32")


def test_privacy_failures_are_the_pages_messages(desktop: Desktop, xdg_env: paths.XdgDirs) -> None:
    page = privacy.Privacy(desktop)
    with pytest.raises(c.SettingError, match=r"^~nobody is not a folder$"):
        page.add_folder("excluded_folders", "~nobody")
    (xdg_env.state_dir / ranking.USAGE_FILE).mkdir(parents=True)
    with pytest.raises(c.SettingError, match=r"^\[Errno 21\] Is a directory: "):
        page.clear_usage()
    no_runtime = privacy.Privacy(Desktop(dataclasses.replace(xdg_env, runtime_dir=None)))
    with pytest.raises(c.SettingError, match=r"^XDG_RUNTIME_DIR is not set"):
        no_runtime.rebuild()
