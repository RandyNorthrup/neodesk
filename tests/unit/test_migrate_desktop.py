"""``neodesk migrate --desktop``: NeoDesk's power menu, switcher, key OSD and viewer take over from the prototypes."""

import json
from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path

import pytest

from neodesk import migrate

HYPRLAND = """hl.on("hyprland.start", function()
    hl.exec_cmd("systemctl --user start hyprpolkitagent desktop-osd desktop-menus neodesk-warm neodesk-indexer")
end)
-- Top-row keys: ~/.local/bin/osd makes the change and shows a card top right (desktop-osd.service).
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("/home/someone/.local/bin/osd volume-up"), { repeating = true })
hl.bind("XF86AudioMute", hl.dsp.exec_cmd("~/.local/bin/osd mute"), { locked = true })
hl.bind("XF86LaunchA", hl.dsp.exec_cmd("/home/someone/.local/bin/window-switcher"))
hl.bind("SUPER + TAB", hl.dsp.exec_cmd("/home/someone/.local/bin/window-switcher --view list"))
hl.bind("XF86LaunchB", hl.dsp.exec_cmd("neodesk launcher"))
hl.bind("XF86PowerOff", hl.dsp.exec_cmd("/home/someone/.local/bin/power-menu"))
hl.bind("SUPER + O", hl.dsp.exec_cmd("/home/someone/.local/bin/osdtool"))
"""
MIMEAPPS = """# my defaults
[Default Applications]
image/png=local.ImageViewer.desktop
image/jpeg=local.ImageViewer.desktop
text/plain=org.gnome.TextEditor.desktop

[Added Associations]
image/png=local.ImageViewer.desktop;gimp.desktop;
"""


@dataclass
class Session:
    """systemctl --user, recorded; the prototypes' units run and are static (started by hyprland.lua)."""

    units: set[str] = field(default_factory=lambda: {"neodesk-warm.service"})
    active: set[str] = field(default_factory=lambda: {"desktop-osd.service", "desktop-menus.service"})
    calls: list[tuple[str, ...]] = field(default_factory=list)

    def systemctl(self, args: Sequence[str]) -> int:
        self.calls.append(tuple(args))
        if args[0] == "cat":
            return 0 if args[1] in self.units else 1
        if args[0] == "is-active":
            return 0 if args[-1] in self.active else 3
        if args[0] == "is-enabled":
            return 1  # static
        return 0


@pytest.fixture
def layout(tmp_path: Path) -> migrate.DesktopLayout:
    lay = migrate.DesktopLayout(
        tmp_path / "home", tmp_path / "config", tmp_path / "data", tmp_path / "state" / "neodesk"
    )
    lay.hyprland_lua.parent.mkdir(parents=True)
    lay.hyprland_lua.write_text(HYPRLAND, encoding="utf-8")
    lay.mimeapps.write_text(MIMEAPPS, encoding="utf-8")
    lay.units.mkdir(parents=True)
    for unit in migrate.PROTOTYPE_UNITS:
        (lay.units / f"{unit}.service").write_text(f"[Unit]\nDescription={unit}\n", encoding="utf-8")
    lay.scripts.mkdir(parents=True)
    for script in migrate.PROTOTYPE_SCRIPTS:
        (lay.scripts / script).write_text(f"#!/bin/sh\n# {script}\n", encoding="utf-8")
    (lay.scripts / "osdtool").write_text("#!/bin/sh\n", encoding="utf-8")  # not a prototype: stays
    lay.viewer_entry.parent.mkdir(parents=True)
    lay.viewer_entry.write_text("[Desktop Entry]\nName=Image Viewer\n", encoding="utf-8")
    old_view, _new = lay.switcher_view
    old_view.parent.mkdir(parents=True)
    old_view.write_text("gallery", encoding="utf-8")
    lay.bar_manifest.parent.mkdir(parents=True, exist_ok=True)
    lay.bar_manifest.write_text("{}", encoding="utf-8")  # the bar has taken over
    return lay


def switch(layout: migrate.DesktopLayout, session: Session, *, viewer: bool = True) -> migrate.DesktopSwitch:
    return migrate.DesktopSwitch(layout, session.systemctl, lambda app_id: viewer and app_id == migrate.NEODESK_VIEWER)


def snapshot(root: Path) -> dict[str, bytes]:
    return {str(p.relative_to(root)): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}


def test_the_keys_go_to_neodesk_and_the_prototypes_services_are_no_longer_started() -> None:
    edited = migrate.edit_desktop_keys(HYPRLAND)
    assert "systemctl --user start hyprpolkitagent neodesk-warm neodesk-indexer" in edited
    assert 'hl.dsp.exec_cmd("neodesk osd volume-up"), { repeating = true }' in edited
    assert 'hl.dsp.exec_cmd("neodesk osd mute")' in edited
    assert 'hl.bind("XF86LaunchA", hl.dsp.exec_cmd("neodesk switcher"))' in edited
    assert 'hl.dsp.exec_cmd("neodesk switcher --view list")' in edited, "the switcher's options are kept"
    assert 'hl.dsp.exec_cmd("neodesk power-menu")' in edited
    assert "-- Top-row keys: neodesk osd makes the change and shows a card top right (NeoDesk's warm host)." in edited
    assert 'hl.dsp.exec_cmd("/home/someone/.local/bin/osdtool")' in edited, "another script is not a prototype"
    assert ".local/bin/osd " not in edited
    assert migrate.edit_desktop_keys(edited) == edited


def test_the_image_default_moves_to_neodesks_viewer_and_nothing_else_changes() -> None:
    edited = migrate.edit_image_default(MIMEAPPS)
    assert edited == MIMEAPPS.replace(migrate.PROTOTYPE_VIEWER, migrate.NEODESK_VIEWER)
    assert "image/png=org.neodesk.ImageViewer.desktop;gimp.desktop;" in edited
    assert "text/plain=org.gnome.TextEditor.desktop" in edited


def test_run_retires_the_prototypes_and_rollback_brings_them_back(layout: migrate.DesktopLayout) -> None:
    root = layout.home.parent
    before = snapshot(root)
    session = Session()
    done = switch(layout, session).run()
    assert "stopped desktop-osd" in done
    assert "stopped desktop-menus" in done
    assert ("stop", "desktop-osd.service") in session.calls
    assert ("disable", "desktop-osd.service") not in session.calls, "static units are not disabled"
    assert 'exec_cmd("neodesk power-menu")' in layout.hyprland_lua.read_text(encoding="utf-8")
    assert migrate.PROTOTYPE_VIEWER not in layout.mimeapps.read_text(encoding="utf-8")
    for unit in migrate.PROTOTYPE_UNITS:
        assert not (layout.units / f"{unit}.service").exists()
        assert (layout.units / f"{unit}.service{migrate.DESKTOP_BACKUP}").is_file()
    for script in migrate.PROTOTYPE_SCRIPTS:
        assert not (layout.scripts / script).exists()
    assert (layout.scripts / "osdtool").is_file()
    assert not layout.viewer_entry.exists(), "one Image Viewer in the menus, not two"
    _old, new_view = layout.switcher_view
    assert new_view.read_text(encoding="utf-8") == "gallery", "the switcher opens in the view it was left in"
    assert session.calls[-1] == ("daemon-reload",)

    session.active = set()
    undone = switch(layout, session).rollback()
    assert "started desktop-osd" in undone
    assert ("start", "desktop-menus.service") in session.calls
    assert snapshot(root) == before


def test_rollback_keeps_later_edits(layout: migrate.DesktopLayout) -> None:
    session = Session()
    switch(layout, session).run()
    text = layout.hyprland_lua.read_text(encoding="utf-8")
    layout.hyprland_lua.write_text(text + 'hl.bind("SUPER + G", hl.dsp.exec_cmd("mgba"))\n', encoding="utf-8")
    switch(layout, session).rollback()
    restored = layout.hyprland_lua.read_text(encoding="utf-8")
    assert restored == HYPRLAND + 'hl.bind("SUPER + G", hl.dsp.exec_cmd("mgba"))\n'


@pytest.mark.parametrize(
    ("prepare", "message"),
    [
        (lambda lay: lay.bar_manifest.unlink(), "switch the bar first"),
        (lambda lay: (lay.scripts / f"osd{migrate.DESKTOP_BACKUP}").write_text("x"), "already exists"),
    ],
)
def test_run_refuses_and_changes_nothing(layout: migrate.DesktopLayout, prepare: object, message: str) -> None:
    assert callable(prepare)
    prepare(layout)
    before = snapshot(layout.home.parent)
    session = Session()
    with pytest.raises(migrate.MigrationError, match=message):
        switch(layout, session).run()
    assert snapshot(layout.home.parent) == before
    assert not any(call[0] == "stop" for call in session.calls)


def test_run_refuses_without_neodesks_viewer_or_warm_host(layout: migrate.DesktopLayout) -> None:
    with pytest.raises(migrate.MigrationError, match="install the neodesk package first"):
        switch(layout, Session(), viewer=False).run()
    with pytest.raises(migrate.MigrationError, match="install the neodesk package first"):
        switch(layout, Session(units=set())).run()
    assert not layout.manifest.exists()


def test_it_runs_once_and_rolls_back_once(layout: migrate.DesktopLayout) -> None:
    session = Session()
    with pytest.raises(migrate.MigrationError, match="nothing to roll back"):
        switch(layout, session).rollback()
    switch(layout, session).run()
    with pytest.raises(migrate.MigrationError, match="already retired"):
        switch(layout, session).run()
    record = json.loads(layout.manifest.read_text(encoding="utf-8"))
    assert set(record) == {"changes", "moved", "created", "enabled", "active"}


def test_a_changed_archive_stops_the_rollback_before_anything_moves(layout: migrate.DesktopLayout) -> None:
    session = Session()
    switch(layout, session).run()
    (layout.scripts / f"power-menu{migrate.DESKTOP_BACKUP}").write_text("edited", encoding="utf-8")
    during = snapshot(layout.home.parent)
    with pytest.raises(migrate.MigrationError, match="changed since the migration"):
        switch(layout, session).rollback()
    assert snapshot(layout.home.parent) == during
