"""``neodesk migrate --explorer``: File Explorer takes over folders, "show in folder" and the keys from Thunar."""

import json
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from pathlib import Path

import pytest

from neodesk import migrate

HYPRLAND = """-- Thunar is glass (GTK theme RoseGold-Glass, translucent surfaces): blur what is behind it.
hl.window_rule({ name = "thunar-glass", match = { class = "^[Tt]hunar$" }, no_blur = false })
hl.bind("SUPER + RETURN", hl.dsp.exec_cmd("kitty"))
hl.bind("SUPER + F", hl.dsp.exec_cmd("thunar"))  -- Files
hl.bind("SUPER + SHIFT + E", hl.dsp.exit())
hl.bind("SUPER + D", hl.dsp.exec_cmd("/usr/bin/Thunar ~/Downloads"))
"""
EXPECTED_HYPRLAND = """-- Thunar is glass (GTK theme RoseGold-Glass, translucent surfaces): blur what is behind it.
hl.window_rule({ name = "thunar-glass", match = { class = "^[Tt]hunar$" }, no_blur = false })
hl.bind("SUPER + RETURN", hl.dsp.exec_cmd("kitty"))
hl.bind("SUPER + F", hl.dsp.exec_cmd("neodesk explorer"))  -- Files
hl.bind("SUPER + E", hl.dsp.exec_cmd("neodesk explorer"))  -- File Explorer
hl.bind("SUPER + SHIFT + E", hl.dsp.exit())
hl.bind("SUPER + D", hl.dsp.exec_cmd("neodesk explorer ~/Downloads"))
"""
MIMEAPPS = """[Default Applications]
inode/directory=thunar.desktop
text/plain=org.gnome.TextEditor.desktop

[Added Associations]
image/png=org.neodesk.ImageViewer.desktop;gimp.desktop;
inode/directory=thunar.desktop;org.gnome.baobab.desktop;

[Removed Associations]
inode/directory=thunar.desktop;
"""
EXPECTED_MIMEAPPS = """[Default Applications]
inode/directory=org.neodesk.FileExplorer.desktop
text/plain=org.gnome.TextEditor.desktop

[Added Associations]
image/png=org.neodesk.ImageViewer.desktop;gimp.desktop;
inode/directory=org.neodesk.FileExplorer.desktop;org.gnome.baobab.desktop;

[Removed Associations]
inode/directory=thunar.desktop;
"""
SERVICE = """[D-BUS Service]
Name=org.freedesktop.FileManager1
Exec=/usr/bin/neodesk-explorer
SystemdService=neodesk-explorer.service
"""


@dataclass
class Session:
    """systemctl --user, recorded: File Explorer's unit is installed, neither enabled nor running yet."""

    units: set[str] = field(default_factory=lambda: {"neodesk-explorer.service"})
    enabled: set[str] = field(default_factory=set)
    active: set[str] = field(default_factory=set)
    calls: list[tuple[str, ...]] = field(default_factory=list)

    def systemctl(self, args: Sequence[str]) -> int:
        self.calls.append(tuple(args))
        if args[0] == "cat":
            return 0 if args[1] in self.units else 1
        if args[0] == "is-active":
            return 0 if args[-1] in self.active else 3
        if args[0] == "is-enabled":
            return 0 if args[-1] in self.enabled else 1
        return 0


@pytest.fixture
def layout(tmp_path: Path) -> migrate.ExplorerLayout:
    lay = migrate.ExplorerLayout(tmp_path / "config", tmp_path / "data", tmp_path / "state" / "neodesk")
    lay.hyprland_lua.parent.mkdir(parents=True)
    lay.hyprland_lua.write_text(HYPRLAND, encoding="utf-8")
    lay.mimeapps.write_text(MIMEAPPS, encoding="utf-8")
    return lay


def switch(layout: migrate.ExplorerLayout, session: Session, *, entry: bool = True) -> migrate.ExplorerSwitch:
    return migrate.ExplorerSwitch(layout, session.systemctl, lambda app_id: entry and app_id == migrate.EXPLORER_ENTRY)


def snapshot(root: Path) -> dict[str, bytes]:
    """Every file below ``root`` and its bytes (what a rollback must give back exactly)."""
    return {str(p.relative_to(root)): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}


def test_the_keys_that_ran_thunar_run_file_explorer_and_super_e_is_bound() -> None:
    assert migrate.edit_explorer_keys(HYPRLAND) == EXPECTED_HYPRLAND
    assert migrate.edit_explorer_keys(EXPECTED_HYPRLAND) == EXPECTED_HYPRLAND, "a second edit changes nothing"


def test_super_e_goes_after_the_last_bind_or_at_the_end_without_super_f() -> None:
    assert migrate.edit_explorer_keys('hl.bind("SUPER + Q", hl.dsp.kill())\n-- end\n') == (
        'hl.bind("SUPER + Q", hl.dsp.kill())\n' + migrate.EXPLORER_BIND + "-- end\n"
    )
    assert migrate.edit_explorer_keys("-- no binds") == "-- no binds\n" + migrate.EXPLORER_BIND
    assert migrate.edit_explorer_keys("") == migrate.EXPLORER_BIND


@pytest.mark.parametrize(
    "line",
    [
        'hl.bind("SUPER + E", hl.dsp.exec_cmd("nautilus"))\n',
        'hl.bind("super+e", hl.dsp.exec_cmd("nautilus"))\n',
        'hl.bind("SUPER + F", hl.dsp.exec_cmd("thunar --daemon"))\n',
    ],
)
def test_keys_it_would_take_from_something_else_are_refused(line: str) -> None:
    with pytest.raises(migrate.MigrationError, match="nothing was changed"):
        migrate.edit_explorer_keys(HYPRLAND + line)


def test_the_folder_default_becomes_file_explorer_and_nothing_else_changes() -> None:
    assert migrate.edit_folder_default(MIMEAPPS) == EXPECTED_MIMEAPPS
    other = "[Default Applications]\ninode/directory=org.gnome.Nautilus.desktop;thunar.desktop;\n"
    assert migrate.edit_folder_default(other) == (
        "[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop;org.gnome.Nautilus.desktop;\n"
    )
    assert migrate.edit_folder_default("[Added Associations]\ntext/plain=a.desktop\n") == (
        "[Added Associations]\ntext/plain=a.desktop\n\n[Default Applications]\n"
        "inode/directory=org.neodesk.FileExplorer.desktop\n"
    )
    assert migrate.edit_folder_default("[Default Applications]\ntext/plain=a.desktop") == (
        "[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop\ntext/plain=a.desktop"
    )


def test_run_takes_over_and_rollback_gives_back_every_file_byte_for_byte(
    layout: migrate.ExplorerLayout, tmp_path: Path
) -> None:
    before = snapshot(tmp_path)
    session = Session()
    done = switch(layout, session).run()
    assert layout.hyprland_lua.read_text(encoding="utf-8") == EXPECTED_HYPRLAND
    assert layout.mimeapps.read_text(encoding="utf-8") == EXPECTED_MIMEAPPS
    assert layout.file_manager_service.read_text(encoding="utf-8") == SERVICE
    assert "thunar-glass" in EXPECTED_HYPRLAND, "Thunar's own rule stays until Thunar is removed"
    assert done == [
        "edited hyprland.lua (kept hyprland.lua.before-neodesk-explorer)",
        "edited mimeapps.list (kept mimeapps.list.before-neodesk-explorer)",
        "created org.freedesktop.FileManager1.service",
        "started neodesk-explorer",
    ]
    assert ("enable", "--now", "neodesk-explorer.service") in session.calls
    record = json.loads(layout.manifest.read_text(encoding="utf-8"))
    assert record["enabled"] is False
    assert record["active"] is False
    undone = switch(layout, session).rollback()
    assert snapshot(tmp_path) == before
    assert undone == [
        "stopped neodesk-explorer",
        "restored hyprland.lua",
        "restored mimeapps.list",
        "removed org.freedesktop.FileManager1.service (created by the migration)",
    ]
    assert ("disable", "neodesk-explorer.service") in session.calls


def test_a_unit_that_already_ran_is_left_running_by_the_rollback(layout: migrate.ExplorerLayout) -> None:
    session = Session(enabled={"neodesk-explorer.service"}, active={"neodesk-explorer.service"})
    switch(layout, session).run()
    session.calls.clear()
    switch(layout, session).rollback()
    assert [c for c in session.calls if c[0] in {"stop", "disable"}] == []


def test_a_missing_default_apps_file_is_created_and_removed_again(layout: migrate.ExplorerLayout) -> None:
    layout.mimeapps.unlink()
    switch(layout, Session()).run()
    assert layout.mimeapps.read_text(encoding="utf-8") == (
        "[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop\n"
    )
    switch(layout, Session()).rollback()
    assert not layout.mimeapps.exists()


def test_rollback_keeps_later_edits_elsewhere(layout: migrate.ExplorerLayout) -> None:
    switch(layout, Session()).run()
    edited = layout.hyprland_lua.read_text(encoding="utf-8") + 'hl.bind("SUPER + B", hl.dsp.exec_cmd("brave"))\n'
    layout.hyprland_lua.write_text(edited, encoding="utf-8")
    done = switch(layout, Session()).rollback()
    assert layout.hyprland_lua.read_text(encoding="utf-8") == (
        HYPRLAND + 'hl.bind("SUPER + B", hl.dsp.exec_cmd("brave"))\n'
    )
    assert any("later changes kept" in step for step in done)
    assert layout.hyprland_lua.with_name("hyprland.lua.before-neodesk-explorer").exists()  # it differs: kept


def _backup_in_the_way(layout: migrate.ExplorerLayout) -> None:
    layout.mimeapps.with_name("mimeapps.list.before-neodesk-explorer").write_text("mine", encoding="utf-8")


def _super_e_taken(layout: migrate.ExplorerLayout) -> None:
    text = layout.hyprland_lua.read_text(encoding="utf-8") + 'hl.bind("SUPER + E", hl.dsp.exec_cmd("emacs"))\n'
    layout.hyprland_lua.write_text(text, encoding="utf-8")


def _foreign_service(layout: migrate.ExplorerLayout) -> None:
    layout.file_manager_service.parent.mkdir(parents=True)
    layout.file_manager_service.write_text("[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=nemo\n")


@pytest.mark.parametrize(
    ("prepare", "message"),
    [
        (_backup_in_the_way, "mimeapps.list.before-neodesk-explorer already exists"),
        (_super_e_taken, "SUPER \\+ E is already bound"),
        (_foreign_service, "is not File Explorer's"),
    ],
)
def test_run_refuses_and_changes_nothing(
    layout: migrate.ExplorerLayout, tmp_path: Path, prepare: Callable[[migrate.ExplorerLayout], None], message: str
) -> None:
    prepare(layout)
    before = snapshot(tmp_path)
    session = Session()
    with pytest.raises(migrate.MigrationError, match=message):
        switch(layout, session).run()
    assert snapshot(tmp_path) == before
    assert not [c for c in session.calls if c[0] in {"enable", "start", "daemon-reload"}]


@pytest.mark.parametrize(("unit", "entry"), [(False, True), (True, False)])
def test_run_refuses_while_file_explorer_is_not_installed(
    layout: migrate.ExplorerLayout, tmp_path: Path, *, unit: bool, entry: bool
) -> None:
    before = snapshot(tmp_path)
    session = Session(units={"neodesk-explorer.service"} if unit else set())
    with pytest.raises(migrate.MigrationError, match="File Explorer is not installed"):
        switch(layout, session, entry=entry).run()
    assert snapshot(tmp_path) == before


def test_it_runs_once_and_rolls_back_once(layout: migrate.ExplorerLayout) -> None:
    with pytest.raises(migrate.MigrationError, match="nothing to roll back"):
        switch(layout, Session()).rollback()
    switch(layout, Session()).run()
    with pytest.raises(migrate.MigrationError, match="already taken over"):
        switch(layout, Session()).run()
    switch(layout, Session()).rollback()
    assert not layout.manifest.exists()


def test_a_recorded_line_edited_away_stops_the_rollback_before_anything_changes(
    layout: migrate.ExplorerLayout, tmp_path: Path
) -> None:
    switch(layout, Session()).run()
    text = layout.mimeapps.read_text(encoding="utf-8").replace(migrate.EXPLORER_ENTRY, "org.gnome.Nautilus.desktop")
    layout.mimeapps.write_text(text, encoding="utf-8")
    before = snapshot(tmp_path)
    session = Session()
    with pytest.raises(migrate.MigrationError, match="no longer has the lines the migration wrote"):
        switch(layout, session).rollback()
    assert snapshot(tmp_path) == before
    assert session.calls == []
