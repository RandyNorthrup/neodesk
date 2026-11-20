"""AC-MIG-1: migrating archives the prototypes NeoDesk recreates and points Hyprland at NeoDesk.

The Waybar flyouts stay exactly as they are: their service and scripts keep running, and Waybar's configuration is
never touched (pointing the bar at Settings pages instead was wrong).

Rolling back restores every file byte-identical.
"""

from collections.abc import Sequence
from pathlib import Path
from typing import override

import pytest

from neodesk import config, migrate

START = "systemctl --user start hyprpolkitagent captive-portal desktop-menus password-agent desktop-osd"
HYPRLAND = f"""hl.on("hyprland.start", function()
    hl.exec_cmd("dbus-update-activation-environment --systemd WAYLAND_DISPLAY && {START}")
end)
hl.exec_cmd("swaybg -c 1a0f12 -i /home/someone/Pictures/rose.png -m fit")
hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("/home/someone/.local/bin/launcher"))  -- launcher
hl.bind("XF86LaunchA", hl.dsp.exec_cmd("/home/someone/.local/bin/window-switcher"))
"""
WAYBAR = """{
  "clock": { "on-click": "~/.local/bin/clock-menu" },
  "bluetooth": { "on-click": "~/.local/bin/bt-menu", "on-click-right": "kitty -e bluetui" },
  "network": { "on-click": "~/.local/bin/wifi-menu" },
  "pulseaudio": { "on-click": "~/.local/bin/audio-menu" },
  "battery": { "on-click": "~/.local/bin/battery-menu" },
  "custom/power": { "on-click": "~/.local/bin/power-menu" }
}
"""


class Systemd:
    """Remembers enabled and active units like systemctl --user."""

    def __init__(self) -> None:
        self.enabled = {"file-index"}
        self.active = {"desktop-menus", "password-agent", "captive-portal", "file-index", "desktop-osd"}
        self.calls: list[list[str]] = []

    def __call__(self, args: Sequence[str]) -> int:
        self.calls.append(list(args))
        verb, unit = args[0], args[-1].removesuffix(".service")
        if verb == "is-enabled":
            return 0 if unit in self.enabled else 1
        if verb == "is-active":
            return 0 if unit in self.active else 3
        changes = {
            "stop": (self.active.discard,),
            "start": (self.active.add,),
            "disable": (self.enabled.discard,),
            "enable": (self.enabled.add,),
        }
        for change in changes.get(verb, ()):
            change(unit)
        if "--now" in args:
            (self.active.add if verb == "enable" else self.active.discard)(unit)
        return 0


@pytest.fixture
def layout(tmp_path: Path) -> migrate.Layout:
    lay = migrate.Layout(tmp_path / "home", tmp_path / "config", tmp_path / "state")
    lay.hyprland_lua.parent.mkdir(parents=True)
    lay.hyprland_lua.write_text(HYPRLAND, encoding="utf-8")
    waybar(lay).parent.mkdir(parents=True)
    waybar(lay).write_text(WAYBAR, encoding="utf-8")
    lay.units.mkdir(parents=True)
    for unit in ("desktop-menus", "password-agent", "captive-portal", "file-index", "desktop-osd"):
        (lay.units / f"{unit}.service").write_text(f"[Service]\nExecStart=/x/{unit}\n", encoding="utf-8")
    lay.scripts.mkdir(parents=True)
    for script in ("launcher", "clock-menu", "wifi-menu", "osd", "window-switcher"):
        (lay.scripts / script).write_text(f"#!/bin/sh\necho {script}\n", encoding="utf-8")
    return lay


def waybar(lay: migrate.Layout) -> Path:
    return lay.config_home / "waybar" / "config.jsonc"


def snapshot(root: Path) -> dict[str, bytes]:
    return {str(p.relative_to(root)): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}


def test_migrate_then_roll_back_byte_identical(layout: migrate.Layout, tmp_path: Path) -> None:
    before = snapshot(tmp_path)
    systemd = Systemd()
    done = migrate.Migration(layout, systemd).run()
    assert "stopped password-agent" in done
    assert not any("desktop-menus" in step for step in done), "the flyouts' service is left alone"
    assert "started neodesk-warm" in done
    hypr = layout.hyprland_lua.read_text(encoding="utf-8")
    assert "systemctl --user start hyprpolkitagent desktop-menus desktop-osd neodesk-warm neodesk-indexer" in hypr
    assert 'hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("neodesk launcher"))  -- launcher' in hypr
    assert "window-switcher" in hypr  # v0.2.0 replaces it; it stays
    assert "swaybg" not in hypr  # NeoDesk draws the wallpaper
    wallpaper = config.load(layout.config_file).wallpaper
    assert (wallpaper.mode, wallpaper.image, wallpaper.fit, wallpaper.colour) == (
        "image",
        "/home/someone/Pictures/rose.png",
        "fit",
        "#1a0f12",
    )
    assert waybar(layout).read_text(encoding="utf-8") == WAYBAR, "Waybar's configuration is never touched"
    assert not waybar(layout).with_name("config.jsonc.before-neodesk").exists()
    assert (layout.units / "desktop-menus.service").exists(), "the flyouts' service stays"
    assert (layout.scripts / "clock-menu").exists(), "and so do the flyouts"
    assert (layout.scripts / "wifi-menu").exists()
    assert not (layout.units / "password-agent.service").exists()
    assert (layout.units / "password-agent.service.before-neodesk").exists()
    assert (layout.units / "desktop-osd.service").exists()
    assert not (layout.scripts / "launcher").exists()
    assert (layout.scripts / "osd").exists()
    assert systemd.active == {"desktop-menus", "desktop-osd", "neodesk-warm", "neodesk-indexer"}
    assert systemd.enabled == {"neodesk-warm", "neodesk-indexer"}
    with pytest.raises(migrate.MigrationError, match="already migrated"):
        migrate.Migration(layout, systemd).run()
    restored = migrate.Migration(layout, systemd).rollback()
    assert "restored hyprland.lua" in restored
    assert snapshot(tmp_path) == before
    assert systemd.active == {"desktop-menus", "password-agent", "captive-portal", "file-index", "desktop-osd"}
    assert systemd.enabled == {"file-index"}
    with pytest.raises(migrate.MigrationError, match="nothing to roll back"):
        migrate.Migration(layout, systemd).rollback()


def test_migration_refuses_to_overwrite_a_backup(layout: migrate.Layout, tmp_path: Path) -> None:
    (layout.hyprland_lua.parent / "hyprland.lua.before-neodesk").write_text("older", encoding="utf-8")
    before = snapshot(tmp_path)
    with pytest.raises(migrate.MigrationError, match="already exists"):
        migrate.Migration(layout, Systemd()).run()
    assert snapshot(tmp_path) == before


def test_rollback_stops_when_a_backup_changed(layout: migrate.Layout) -> None:
    systemd = Systemd()
    migrate.Migration(layout, systemd).run()
    (layout.units / "password-agent.service.before-neodesk").write_text("tampered", encoding="utf-8")
    hyprland_after = layout.hyprland_lua.read_text(encoding="utf-8")
    with pytest.raises(migrate.MigrationError, match="nothing was rolled back"):
        migrate.Migration(layout, systemd).rollback()
    assert layout.manifest.exists()  # nothing is lost: the manifest stays for a manual restore
    assert layout.hyprland_lua.read_text(encoding="utf-8") == hyprland_after  # and nothing was half-restored


def test_migration_needs_neodesk_installed(layout: migrate.Layout, tmp_path: Path) -> None:
    class NotInstalled(Systemd):
        @override
        def __call__(self, args: Sequence[str]) -> int:
            return 1 if args[0] == "cat" else super().__call__(args)

    before = snapshot(tmp_path)
    with pytest.raises(migrate.MigrationError, match="install the neodesk package first"):
        migrate.Migration(layout, NotInstalled()).run()
    assert snapshot(tmp_path) == before


def test_an_existing_config_keeps_its_other_settings(layout: migrate.Layout, tmp_path: Path) -> None:
    layout.config_file.parent.mkdir(parents=True)
    layout.config_file.write_text('[appearance]\ntheme = "slate"\n', encoding="utf-8")
    before = snapshot(tmp_path)
    systemd = Systemd()
    migrate.Migration(layout, systemd).run()
    migrated = config.load(layout.config_file)
    assert (migrated.appearance.theme, migrated.wallpaper.mode) == ("slate", "image")
    migrate.Migration(layout, systemd).rollback()
    assert snapshot(tmp_path) == before
