"""AC-APPEARANCE/DOCKSET/WALLPAPER/PRIVACY/ABOUT: each control changes its real setting through its backend."""

from collections.abc import Sequence
from pathlib import Path
from typing import Any

import pytest
from gi.repository import Gio

from neodesk import config, paths
from neodesk.compositor.hyprland_settings import Bind, HyprSettings
from neodesk.desktop_entries import App
from neodesk.helper import client
from neodesk.launcher import ranking
from neodesk.settings import controls as c
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import about, appearance, dock_page, privacy, wallpaper_page
from neodesk.theme import model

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
    ctl["Magnification"].set(1.8)
    assert (desktop.load().dock.arc_spacing, desktop.load().dock.magnification) == (1.3, 1.8)
    for label, rejected in (("Arc spacing", 0.5), ("Arc spacing", 1.7), ("Magnification", 0.9), ("Magnification", 2.1)):
        with pytest.raises(c.SettingError, match=rf"expected a value from .* got {rejected}"):
            ctl[label].set(rejected)
    assert (desktop.load().dock.arc_spacing, desktop.load().dock.magnification) == (1.3, 1.8), "nothing changed"
    desktop.set_config("dock", "magnification", 1.2)  # changed elsewhere (the config file, another Settings)
    assert (ctl["Arc spacing"].get(), ctl["Magnification"].get()) == (1.3, 1.2), "the page shows the saved values"
    assert ctl["Monitor"].options() == [("", "Chosen by the compositor")]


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
    from neodesk.compositor.base import CompositorError  # noqa: PLC0415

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
