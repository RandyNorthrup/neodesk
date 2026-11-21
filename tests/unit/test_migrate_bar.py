"""``neodesk migrate --bar``: NeoDesk's bar takes over from Waybar with Waybar's settings, and gives it back."""

import json
from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path

import pytest

from neodesk import config, migrate

WAYBAR = """{
  "layer": "top",
  // Hovering a workspace button shows a thumbnail of it (github.com/RandyNorthrup/waybar-workspace-preview).
  "cffi/workspace-preview": {
    "module_path": "/home/someone/.local/lib/waybar/waybar-workspace-preview.so",
    "wallpaper": "~/Pictures/Wallpapers/arch-rose.png",
    "wallpaper-fit": "fit",
    "background": "#000000",
    "windows": false
  },
  "clock": {"format": "{:%a %b %d  %I:%M %p}", "on-click": "~/.local/bin/clock-menu"},
  "bluetooth": {"on-click": "~/.local/bin/bt-menu", "on-click-right": "kitty -e bluetui"},
  "network": {"on-click": "~/.local/bin/wifi-menu", "on-click-right": "kitty -e nmtui", /* inline */ },
  "pulseaudio": {"format": "Vol {volume}%", "on-click": "pavucontrol --tab=3"},
  "battery": {"on-click": "~/.local/bin/battery-menu"},
}
"""
HYPRLAND = """hl.on("hyprland.start", function()
    hl.exec_cmd("systemctl --user start neodesk-warm")
    hl.exec_cmd("waybar")
    hl.exec_cmd("mako")
end)
"""


@dataclass
class Session:
    """systemctl --user and the running Waybar, recorded."""

    units: set[str] = field(default_factory=lambda: {"neodesk-bar.service"})
    calls: list[tuple[str, ...]] = field(default_factory=list)
    waybar: bool = True

    def systemctl(self, args: Sequence[str]) -> int:
        self.calls.append(tuple(args))
        return 0 if args[0] != "cat" or args[1] in self.units else 1

    def stop(self) -> None:
        self.waybar = False
        self.calls.append(("stop waybar",))

    def start(self) -> None:
        self.waybar = True
        self.calls.append(("start waybar",))


@pytest.fixture
def layout(tmp_path: Path) -> migrate.BarLayout:
    lay = migrate.BarLayout(tmp_path / "config", tmp_path / "state")
    lay.waybar_config.parent.mkdir(parents=True)
    lay.waybar_config.write_text(WAYBAR, encoding="utf-8")
    lay.hyprland_lua.parent.mkdir(parents=True)
    lay.hyprland_lua.write_text(HYPRLAND, encoding="utf-8")
    lay.config_file.parent.mkdir(parents=True)
    config.write(config.with_value(config.DEFAULT, "dock", "orb_size", 80), lay.config_file)
    return lay


def switch(layout: migrate.BarLayout, session: Session) -> migrate.BarSwitch:
    return migrate.BarSwitch(layout, session.systemctl, lambda: session.waybar, session.stop, session.start)


def snapshot(root: Path) -> dict[str, bytes]:
    return {str(p.relative_to(root)): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}


def test_waybar_settings_become_bar_settings() -> None:
    found = migrate.bar_settings(json.loads(migrate.strip_jsonc(WAYBAR)))
    assert found == {
        "clock_click": "",  # desktop-menus' flyouts are built into the bar
        "bluetooth_click": "",
        "bluetooth_right_click": "kitty -e bluetui",
        "network_click": "",
        "network_right_click": "kitty -e nmtui",
        "volume_click": "pavucontrol --tab=3",  # anything else runs as before
        "battery_click": "",
        "preview_wallpaper": "~/Pictures/Wallpapers/arch-rose.png",
        "preview_wallpaper_fit": "fit",
        "preview_background": "#000000",
    }


def test_jsonc_strings_keep_their_slashes() -> None:
    assert (
        migrate.strip_jsonc('{"a": "http://x//y", // note\n "b": [1, 2,],}') == '{"a": "http://x//y", \n "b": [1, 2]}'
    )


def test_the_bar_takes_over_and_gives_waybar_back_byte_identical(layout: migrate.BarLayout, tmp_path: Path) -> None:
    before = snapshot(tmp_path)
    session = Session()
    done = switch(layout, session).run()
    settings = config.load(layout.config_file)
    assert settings.bar.enabled
    assert settings.bar.network_right_click == "kitty -e nmtui"
    assert settings.dock.orb_size == 80
    assert 'hl.exec_cmd("waybar")' not in layout.hyprland_lua.read_text(encoding="utf-8")
    assert 'hl.exec_cmd("mako")' in layout.hyprland_lua.read_text(encoding="utf-8")
    assert session.calls[-2:] == [("stop waybar",), ("enable", "--now", "neodesk-bar.service")]
    assert done[-2:] == ["stopped Waybar", "started neodesk-bar"]
    with pytest.raises(migrate.MigrationError, match="already taken over"):
        switch(layout, session).run()
    switch(layout, session).rollback()
    assert snapshot(tmp_path) == before
    assert session.waybar
    assert ("disable", "--now", "neodesk-bar.service") in session.calls


def test_it_needs_the_bar_installed(layout: migrate.BarLayout, tmp_path: Path) -> None:
    before = snapshot(tmp_path)
    with pytest.raises(migrate.MigrationError, match="install the neodesk package"):
        switch(layout, Session(units=set())).run()
    assert snapshot(tmp_path) == before


def test_it_never_overwrites_a_backup(layout: migrate.BarLayout) -> None:
    layout.hyprland_lua.with_name("hyprland.lua.before-neodesk-bar").write_text("mine", encoding="utf-8")
    with pytest.raises(migrate.MigrationError, match="already exists"):
        switch(layout, Session()).run()
    assert not layout.manifest.exists()


def test_rollback_keeps_later_changes_and_stops_when_its_own_lines_changed(layout: migrate.BarLayout) -> None:
    session = Session()
    switch(layout, session).run()
    later = layout.hyprland_lua.read_text(encoding="utf-8") + 'hl.bind("SUPER + B", hl.dsp.exec_cmd("firefox"))\n'
    layout.hyprland_lua.write_text(later, encoding="utf-8")
    text = layout.config_file.read_text(encoding="utf-8")
    layout.config_file.write_text(text.replace("enabled = true", "enabled = false"), encoding="utf-8")
    with pytest.raises(migrate.MigrationError, match="no longer has the lines"):
        switch(layout, session).rollback()
    assert layout.manifest.exists()  # nothing was touched
    layout.config_file.write_text(text, encoding="utf-8")
    switch(layout, session).rollback()
    restored = layout.hyprland_lua.read_text(encoding="utf-8")
    assert 'hl.exec_cmd("waybar")' in restored
    assert 'hl.bind("SUPER + B"' in restored  # the later edit stays
    assert layout.hyprland_lua.with_name("hyprland.lua.before-neodesk-bar").exists()  # kept: the file differs from it
    assert not layout.config_file.with_name("config.toml.before-neodesk-bar").exists()  # back as it was: dropped


def test_without_waybar_running_or_configured(tmp_path: Path) -> None:
    lay = migrate.BarLayout(tmp_path / "config", tmp_path / "state")
    session = Session(waybar=False)
    done = switch(lay, session).run()
    assert config.load(lay.config_file).bar.enabled
    assert "stopped Waybar" not in done
    switch(lay, session).rollback()
    assert not lay.config_file.exists()  # created by the switch, removed by the rollback
    assert not session.waybar
    with pytest.raises(migrate.MigrationError, match="nothing to roll back"):
        switch(lay, session).rollback()


def test_an_unreadable_waybar_config_changes_nothing(layout: migrate.BarLayout, tmp_path: Path) -> None:
    layout.waybar_config.write_text("{ broken", encoding="utf-8")
    before = snapshot(tmp_path)
    with pytest.raises(migrate.MigrationError, match="could not be read"):
        switch(layout, Session()).run()
    assert snapshot(tmp_path) == before


def test_waybar_does_not_come_back_while_the_prototypes_are_retired(layout: migrate.BarLayout) -> None:
    session = Session()
    switch(layout, session).run()
    (layout.state_dir / migrate.DESKTOP_MANIFEST).write_text("{}", encoding="utf-8")
    with pytest.raises(migrate.MigrationError, match="--desktop --rollback first"):
        switch(layout, session).rollback()
    assert layout.manifest.is_file(), "nothing was rolled back"
