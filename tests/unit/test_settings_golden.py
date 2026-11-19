"""Every Settings page's structure (sections, labels, descriptions, ranges, options) against a reviewed golden file.

UI text and limits are part of the contract: a change must show up in review. Regenerate after an intended change
with NEODESK_UPDATE_GOLDEN=1 and review the diff before committing.
"""

import os
from collections.abc import Callable
from pathlib import Path

import pytest
from gi.repository import Gio

from neodesk import app_overrides, paths
from neodesk.compositor.base import Mode, Monitor
from neodesk.compositor.hyprland_settings import Store as HyprStore
from neodesk.desktop_entries import App
from neodesk.settings import controls as c
from neodesk.settings.backends import display as dsp
from neodesk.settings.backends import idle as idl
from neodesk.settings.backends import keyboard as kb
from neodesk.settings.backends import notifications as nt
from neodesk.settings.backends import packages
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends.backlight import Backlight
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import (
    about,
    appearance,
    bluetooth,
    datetime_page,
    default_apps,
    display,
    dock_page,
    installed_apps,
    lock,
    network,
    notifications,
    power,
    privacy,
    sound,
    wallpaper_page,
)
from neodesk.settings.pages import keyboard as keyboard_page
from tests.settings_fakes import FakeBluetooth, FakeFingerprints, FakeNetwork, FakePower, Recorder
from tests.unit.keyboard_data import LST, USER_LUA
from tests.unit.test_settings_m9_pages import FakeDateTime
from tests.unit.test_settings_m10_pages import FakeDefaults
from tests.unit.test_settings_pages import FakeHypr

GOLDEN = Path(__file__).parents[1] / "golden" / "settings"
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"
# Their options are whatever this machine has installed (themes, apps); GIO caches the app list per process.
MACHINE_OPTIONS = {"Icons", "Cursor theme", "Interface font", "Pin an app", "Date format and first day of the week"}
PANEL = Monitor(
    "eDP-1",
    "Built-in panel",
    Mode(2560, 1600, 60.0),
    (Mode(2560, 1600, 60.0), Mode(1280, 800, 60.0)),
    0,
    0,
    2.0,
    0,
    True,
    True,
    False,
    None,
)


def describe(control: c.Control, indent: str = "  ") -> list[str]:  # noqa: PLR0911 - one line per control kind
    head = f"{indent}{type(control).__name__} {control.label!r}"
    if getattr(control, "description", ""):
        head += f" — {control.description}"  # type: ignore[union-attr]
    match control:
        case c.Slider():
            return [f"{head} [{control.minimum:g}..{control.maximum:g} step {control.step:g}{control.unit}]"]
        case c.Choice() if control.label not in MACHINE_OPTIONS:
            return [head, *(f"{indent}  · {value!r}: {label}" for value, label in control.options())]
        case c.Text():
            return [f"{head} placeholder={control.placeholder!r}"]
        case c.Items():
            return [f"{head} add={control.add_label!r} reorderable={control.reorderable}"]
        case c.Rows():
            lines = [f"{head} empty={control.empty!r}"]
            for row in control.rows():
                actions = ", ".join(
                    f"{a.label}{' (secret)' if a.secret else ''}{' (danger)' if a.destructive else ''}"
                    + (f" [{a.text_hint}]" if a.text_hint else "")
                    for a in row.actions
                )
                lines.append(f"{indent}  · {row.title} | {row.detail} | {row.icon} | {actions}")
            return lines
        case c.Group():
            return [
                f"{head} empty={control.empty!r}",
                *(line for child in control.controls() for line in describe(child, indent + "    ")),
            ]
        case c.Action():
            return [f"{head} destructive={control.destructive}"]
        case _:
            return [head]


def render(spec: c.PageSpec) -> str:
    lines = [f"{spec.id} — {spec.title} ({spec.icon})"]
    for part, sections in (("BASIC", spec.basic()), ("ADVANCED", spec.advanced())):
        lines.append(part)
        for section in sections:
            lines.append(f" {section.title}")
            for control in section.controls:
                lines += describe(control)
    return "\n".join(lines) + "\n"


def keyboard_backend(xdg: paths.XdgDirs, tmp: Path) -> kb.Keyboard:
    (xdg.config_home / "hypr").mkdir(parents=True, exist_ok=True)
    (xdg.config_home / "hypr" / "hyprland.lua").write_text(USER_LUA, encoding="utf-8")
    (tmp / "evdev.lst").write_text(LST, encoding="utf-8")
    store = HyprStore(xdg, lambda _code: None)
    return kb.Keyboard(store, lambda _name: None, xdg.config_home / "hypr" / "hyprland.lua", tmp / "evdev.lst")


def installed_apps_page(xdg: paths.XdgDirs, tmp: Path) -> installed_apps.InstalledAppsPage:
    apps = [App("viewer.desktop", "Viewer", "", "", (), "x", (), "/v", None)]
    info = {"/v": packages.PackageInfo(packages.Source.REPOSITORY, "viewer", 2_000_000, system=False)}
    return installed_apps.InstalledAppsPage(app_overrides.Overrides(xdg, [tmp]), lambda: apps, lambda _f: info)


def pages(xdg: paths.XdgDirs, tmp: Path) -> dict[str, Callable[[], c.PageSpec]]:
    desktop = Desktop(xdg)
    interface = Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))
    alerts = Interface(Gio.Settings.new_with_backend(sound.SOUND_SCHEMA, Gio.memory_settings_backend_new()))
    audio = sound.SoundPage(snd.Sound(tmp, Recorder()), alerts)
    hypr = FakeHypr()
    idle = idl.Idle(tmp, lambda _a: "")
    screens = dsp.Display(lambda: [PANEL], lambda _n, _f: None, backlight=tmp / "no-backlight")
    return {
        "appearance": appearance.Appearance(desktop, interface, hypr, lambda _t, _l: None, lambda _t, _p: None).spec,  # type: ignore[arg-type]
        "dock": dock_page.DockPage(desktop, hypr, None).spec,  # type: ignore[arg-type]
        "network": network.NetworkPage(FakeNetwork()).spec,  # type: ignore[arg-type]
        "network-missing": network.NetworkPage(None).spec,
        "bluetooth": bluetooth.BluetoothPage(FakeBluetooth(), audio).spec,  # type: ignore[arg-type]
        "bluetooth-missing": bluetooth.BluetoothPage(None).spec,
        "sound": audio.spec,
        "display": display.DisplayPage(screens, dsp.Sunset(tmp, lambda _a: ""), lambda _q: None, lambda _q: None).spec,
        "power": power.PowerPage(FakePower(), idle).spec,  # type: ignore[arg-type]
        "lock": lock.LockPage(
            lock.Sources(
                desktop,
                idle,
                FakeFingerprints(),  # type: ignore[arg-type]
                wallpaper_page.Wallpaper(desktop),
                lambda _t: None,
                lock.SystemFiles(tmp / "faillock", tmp / "themes"),
            )
        ).spec,
        "notifications": notifications.NotificationsPage(
            desktop, nt.Notifications(tmp / "mako", tmp / "template", lambda: None, lambda _a: "[]")
        ).spec,
        "keyboard": keyboard_page.KeyboardPage(keyboard_backend(xdg, tmp), Backlight("leds", tmp / "no-leds")).spec,
        "datetime": datetime_page.DateTimePage(FakeDateTime()).spec,  # type: ignore[arg-type]
        "installed-apps": installed_apps_page(xdg, tmp).spec,
        "default-apps": default_apps.DefaultAppsPage(FakeDefaults()).spec,  # type: ignore[arg-type]
        "wallpaper": wallpaper_page.Wallpaper(desktop).spec,
        "privacy": privacy.Privacy(desktop).spec,
        "about": about.About(desktop).spec,
    }


NAMES = (
    "appearance",
    "dock",
    "network",
    "network-missing",
    "bluetooth",
    "bluetooth-missing",
    "sound",
    "display",
    "power",
    "lock",
    "notifications",
    "keyboard",
    "datetime",
    "installed-apps",
    "default-apps",
    "wallpaper",
    "privacy",
    "about",
)


@pytest.mark.parametrize("name", NAMES)
def test_page_structure_matches_golden(name: str, xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    text = render(pages(xdg_env, tmp_path)[name]())
    golden = GOLDEN / f"{name}.txt"
    if UPDATE:
        golden.write_text(text, encoding="utf-8")
    assert golden.read_text(encoding="utf-8") == text


def test_every_page_has_a_golden_file(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    assert set(pages(xdg_env, tmp_path)) == set(NAMES)
    assert {p.stem for p in GOLDEN.glob("*.txt")} == set(NAMES)
