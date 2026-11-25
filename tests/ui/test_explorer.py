"""File Explorer, driven from outside as a user and the desktop drive it (AC-FILES-1-3, 4, 5, 7, 9, 10, 11).

Each scenario starts ``neodesk-explorer`` in the headless test compositor with a private home holding a fixture tree,
a private session bus (with a private GVfs where the Recycle Bin is needed) and a private accessibility bus. It then
uses only what is outside the process: the keyboard, ``org.freedesktop.FileManager1``, the socket, the accessibility
tree, the files on disk and other programs (``gio trash --list``, a GTK file dialog).
"""

import subprocess
import sys
import time
from pathlib import Path

import pytest

from tests.explorer_branding import branding_violations
from tests.ui import explorer_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

ROOT = Path(__file__).resolve().parents[2]
GIO_TIMEOUT_S = 10.0
DIALOG_TIMEOUT_S = 30.0
# Roles a user acts on: each needs a name a screen reader can say (AC-FILES-1-10).
INTERACTIVE = {
    "button",
    "push button",
    "toggle button",
    "check box",
    "radio button",
    "menu item",
    "page tab",
    "text",
    "entry",
}
TRASH_NOTE = "notes.md"


def window_titled(explorer: Explorer, title: str) -> bool:
    return any(t == f"{title} - File Explorer" for t in explorer.titles())


def wait_title(explorer: Explorer, title: str) -> None:
    assert explorer.wait(lambda: window_titled(explorer, title)), f"no window {title!r}: {explorer.titles()}"


def row(explorer: Explorer, name: str) -> dict[str, object] | None:
    """The showing row of the item called ``name`` (its accessible name starts with the item's name)."""
    return next((n for n in explorer.starting(name) if n["role"] in explorer_driver.ROW_ROLES and n["showing"]), None)


def select(explorer: Explorer, name: str) -> None:
    """Type the item's name to jump to it (VIEW-16), as a user selects by keyboard."""
    explorer.type(name)
    assert explorer.wait(lambda: any(r.startswith(name) for r in explorer.selected_rows())), (
        f"{name} was not selected: {explorer.selected_rows()}"
    )
    time.sleep(explorer_driver.TYPE_AHEAD_S)  # the next letters start a new name, as in Windows


def gio(explorer: Explorer, *args: str) -> str:
    done = subprocess.run(  # noqa: S603 - gio with fixed arguments, in the test session
        ["/usr/bin/gio", *args],
        env=explorer.shell.env,
        capture_output=True,
        text=True,
        timeout=GIO_TIMEOUT_S,
        check=False,
    )
    return done.stdout


# ── AC-FILES-1-10: names and keys ─────────────────────────────────────────────────────────────────────────────────


def test_every_control_is_named_and_nothing_says_files(tmp_path: Path) -> None:
    with running(tmp_path) as explorer:
        wait_title(explorer, "Home")
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        nodes = [n for n in explorer.shell.tree() if n["showing"]]
        unnamed = [n for n in nodes if n["role"] in INTERACTIVE and not str(n["name"]).strip()]
        assert unnamed == [], "controls a screen reader cannot name"
        for name in ("Back", "Forward", "Up", "Refresh", "New tab", "Minimize", "Maximize", "Close", "Search"):
            assert explorer.has(name), f"{name} is not offered"
        # the branding rule, on the rendered surface (AC-FILES-6-5's scan, now)
        said = [str(n["name"]) for n in nodes]
        assert [s for s in said if branding_violations(s)] == []


def test_core_actions_work_from_the_keyboard(tmp_path: Path) -> None:
    with running(tmp_path) as explorer:
        home = explorer.home
        wait_title(explorer, "Home")
        explorer.go(home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        # New folder (Ctrl+Shift+N) is renamed in place at once
        explorer.key("n", "ctrl-shift")
        assert explorer.wait((home / "Documents" / "New folder").is_dir)
        assert explorer.wait(lambda: explorer.editing("New folder")), "the new folder is renamed in place"
        explorer.type("Fresh")
        explorer.key("Return")
        assert explorer.wait(
            lambda: (home / "Documents" / "Fresh").is_dir() and not (home / "Documents" / "New folder").exists()
        )
        # F2 renames the selection
        select(explorer, "report")
        explorer.key("F2")
        assert explorer.wait(lambda: explorer.editing("report.txt"))
        explorer.type("summary")  # the name without the extension is selected, as Windows selects it
        explorer.key("Return")
        assert explorer.wait((home / "Documents" / "summary.txt").exists)
        assert not (home / "Documents" / "report.txt").exists()
        # Ctrl+Z undoes the rename
        explorer.key("z", "ctrl")
        assert explorer.wait((home / "Documents" / "report.txt").exists)
        # Ctrl+C, into a folder (Enter), Ctrl+V
        select(explorer, "notes")
        explorer.key("c", "ctrl")
        select(explorer, "Projects")
        explorer.key("Return")
        wait_title(explorer, "Projects")
        explorer.key("v", "ctrl")
        assert explorer.wait((home / "Documents" / "Projects" / "notes.md").exists)
        assert (home / "Documents" / "notes.md").exists(), "a copy leaves the original"
        # Alt+Left goes back, Alt+Right forward, Alt+Up up
        explorer.key("Left", "alt")
        wait_title(explorer, "Documents")
        explorer.key("Right", "alt")
        wait_title(explorer, "Projects")
        explorer.key("Up", "alt")
        wait_title(explorer, "Documents")
        # Ctrl+T opens a tab, Ctrl+W closes it
        tabs = len(explorer.shell.showing("Close tab"))
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: len(explorer.shell.showing("Close tab")) == tabs + 1)
        explorer.key("w", "ctrl")
        assert explorer.wait(lambda: len(explorer.shell.showing("Close tab")) == tabs)
        wait_title(explorer, "Documents")
        # Alt+Enter: Properties
        select(explorer, "notes")
        explorer.key("Return", "alt")
        assert explorer.wait(lambda: any(t == "notes.md Properties" for t in explorer.titles()))
        explorer.key("Escape")
        assert explorer.wait(lambda: not any(t.endswith("Properties") for t in explorer.titles()))


KEY_ROUNDS = 24
KEY_STEP_S = 0.004  # the key lands across the removal of the focused row and the frame after it


def victims(home: Path) -> None:
    for i in range(KEY_ROUNDS):
        (home / "Documents" / f"victim{i:02}.txt").write_text("x", encoding="utf-8")


def test_a_key_right_after_the_focused_item_goes_is_not_lost(tmp_path: Path) -> None:
    with running(tmp_path, prepare=victims) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        lost = []
        for i in range(KEY_ROUNDS):
            select(explorer, f"victim{i:02}")
            (explorer.home / "Documents" / f"victim{i:02}.txt").unlink()
            time.sleep(0.04 + i * KEY_STEP_S)  # changes are applied 50 ms after the first: 40 to 132 ms are swept
            explorer.key("l", "ctrl")  # once
            if not explorer.wait(explorer.address_bar_has_keys, 3.0):
                lost.append(i)
            explorer.key("Escape")
            assert explorer.wait(lambda: not explorer.address_bar_has_keys())
        assert lost == [], "Ctrl+L reached the window every time"


# ── AC-FILES-1-2: a large folder in Grid ──────────────────────────────────────────────────────────────────────────
LARGE = 2000


def large(home: Path) -> None:
    folder = home / "large"
    folder.mkdir()
    for i in range(LARGE):
        (folder / f"item {i:04}.txt").touch()


def test_a_large_folder_in_grid_makes_tiles_only_around_what_is_shown(tmp_path: Path) -> None:
    """GTK keeps 30 rows of the Grid's most columns made; unbounded, that was a tile for every item (minutes)."""
    with running(tmp_path, prepare=large) as explorer:
        explorer.key("4", "ctrl-shift")  # Grid
        explorer.go(explorer.home / "large")
        wait_title(explorer, "large")
        assert explorer.wait(lambda: explorer.has(f"{LARGE:,} items", "label"), DIALOG_TIMEOUT_S)
        assert explorer.has("item 0000.txt"), "the Grid shows the folder's items"
        tiles = explorer.stats()["grid_tiles"]
        assert isinstance(tiles, int)
        assert 0 < tiles < LARGE // 2, f"{tiles} tiles made for {LARGE} items"


# ── AC-FILES-1-7: FileManager1, the command and xdg-open ─────────────────────────────────────────────────────────


def test_other_apps_show_folders_and_items_through_file_manager1(tmp_path: Path) -> None:
    with running(tmp_path, open_window=False) as explorer:
        report = explorer.home / "Documents" / "report.txt"
        done = explorer.file_manager("ShowItems", [report.as_uri()])
        assert done.returncode == 0, done.stderr
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: any(r.startswith("report.txt") for r in explorer.selected_rows())), (
            "ShowItems selects the item"
        )
        assert explorer.file_manager("ShowFolders", [(explorer.home / "Music").as_uri()]).returncode == 0
        wait_title(explorer, "Music")
        # the viewer's "show in folder" goes through NeoDesk's launching.reveal (the launcher's Ctrl+Enter is the same
        # call in neodesk-core): FileManager1's ShowItems
        reveal = "from neodesk import launching; import sys; launching.reveal(sys.argv[1], lambda argv: sys.exit(argv))"
        photo = explorer.home / "Pictures" / "photo.png"
        shown = subprocess.run(  # noqa: S603 - our interpreter and NeoDesk's own module
            [sys.executable, "-c", reveal, str(photo)], env=explorer.shell.env, timeout=GIO_TIMEOUT_S, check=False
        )
        assert shown.returncode == 0, "reveal reached FileManager1 (it did not fall back to opening the folder)"
        wait_title(explorer, "Pictures")
        assert explorer.wait(lambda: any(r.startswith("photo.png") for r in explorer.selected_rows()))


def test_the_command_and_xdg_open_reach_file_explorer(tmp_path: Path) -> None:
    entry = (ROOT / "data" / "applications" / "org.neodesk.FileExplorer.desktop").read_text(encoding="utf-8")
    command = explorer_driver.BINARY.with_name("neodesk")
    apps = {"org.neodesk.FileExplorer.desktop": entry.replace("Exec=neodesk explorer", f"Exec={command} explorer")}

    def default_folder_app(home: Path) -> None:
        (home / ".config").mkdir(exist_ok=True)
        (home / ".config" / "mimeapps.list").write_text(
            "[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop\n", encoding="utf-8"
        )

    with running(tmp_path, open_window=False, prepare=default_folder_app, apps=apps) as explorer:
        neodesk = explorer.shell.neodesk("explorer", str(explorer.home / "Documents"))
        assert neodesk.returncode == 0, neodesk.stderr
        wait_title(explorer, "Documents")
        opened = subprocess.run(  # noqa: S603 - gio, as xdg-open runs it outside a desktop that has its own
            ["/usr/bin/gio", "open", str(explorer.home / "Music")],
            env=explorer.shell.env,
            capture_output=True,
            text=True,
            timeout=GIO_TIMEOUT_S,
            check=False,
        )
        assert opened.returncode == 0, opened.stderr
        wait_title(explorer, "Music")


def test_what_is_not_there_is_told_and_never_another_folder(tmp_path: Path) -> None:
    """A path that does not exist, from every caller: the message, and no window on some other folder."""

    def told(explorer: Explorer, path: Path) -> bool:
        words = f"File Explorer can't find '{path}'. Check the spelling and try again."
        return explorer.wait(lambda: explorer.has(words, "label"))

    def dismissed(explorer: Explorer, titles: list[str]) -> bool:
        explorer.key("Return")
        return explorer.wait(lambda: sorted(explorer.titles()) == sorted(titles))

    with running(tmp_path, open_window=False) as explorer:
        gone = explorer.home / "nonexistent_folder"
        # the command: told on screen, with no folder's window, and an error to whoever ran it
        done = explorer.shell.neodesk("explorer", str(gone))
        assert done.returncode != 0
        assert "can't find" in done.stderr, done.stderr
        assert told(explorer, gone)
        assert explorer.titles() == ["File Explorer"], "the message alone"
        assert dismissed(explorer, [])
        # with a place that is there beside it, that place opens and the other is told over it
        assert explorer.shell.neodesk("explorer", str(gone), str(explorer.home / "Music")).returncode != 0
        assert told(explorer, gone)
        wait_title(explorer, "Music")
        assert dismissed(explorer, ["Music - File Explorer"])
        # other apps: a folder that is gone is an error to them and told; nothing else is shown for it
        for method in ("ShowFolders", "ShowItemProperties"):
            assert explorer.file_manager(method, [gone.as_uri()]).returncode != 0, method
            assert told(explorer, gone), method
            assert dismissed(explorer, ["Music - File Explorer"]), method
        inside = gone / "file.txt"
        assert explorer.file_manager("ShowItems", [inside.as_uri()]).returncode != 0
        assert told(explorer, inside)
        assert dismissed(explorer, ["Music - File Explorer"])
        # an item that is gone from a folder that is there: its folder, with the item told over it
        missing = explorer.home / "Documents" / "gone.txt"
        assert explorer.file_manager("ShowItems", [missing.as_uri()]).returncode == 0
        assert told(explorer, missing)
        wait_title(explorer, "Documents")
        assert dismissed(explorer, ["Documents - File Explorer"])
        # xdg-open's path (gio open) refuses by itself what is not there
        opened = subprocess.run(  # noqa: S603 - gio with fixed arguments, in the test session
            ["/usr/bin/gio", "open", str(gone)], env=explorer.shell.env, timeout=GIO_TIMEOUT_S, check=False
        )
        assert opened.returncode != 0
        assert explorer.titles() == ["Documents - File Explorer"]
        # typed in the address bar
        explorer.go(gone)
        assert explorer.wait(lambda: any("no longer there" in str(n["name"]) for n in explorer.shell.tree()))


def test_a_first_start_on_a_missing_path_tells_it(tmp_path: Path) -> None:
    gone = tmp_path / "gone"
    command = [str(explorer_driver.BINARY), "--open", str(gone)]
    with running(tmp_path, open_window=False, command=command) as explorer:
        words = f"File Explorer can't find '{gone}'. Check the spelling and try again."
        assert explorer.wait(lambda: explorer.has(words, "label"))
        assert explorer.titles() == ["File Explorer"], "the message alone"


# ── AC-FILES-1-9: Pin to Sidebar and Add to Favorites ─────────────────────────────────────────────────────────────

DIALOG = """
import sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, Gtk
app = Gtk.Application(application_id="org.neodesk.test.Dialog")
def show(app):
    dialog = Gtk.FileChooserDialog(title="Other app", action=Gtk.FileChooserAction.OPEN, application=app)
    dialog.set_current_folder(Gio.File.new_for_path(sys.argv[1]))
    dialog.present()
    print("shown", flush=True)
app.connect("activate", show)
app.run([])
"""


def test_a_pinned_folder_reaches_other_apps_dialogs_and_a_favorite_does_not(tmp_path: Path) -> None:
    with running(tmp_path) as explorer:
        home = explorer.home
        explorer.go(home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "Projects")
        explorer.key("Menu")
        assert explorer.wait(lambda: explorer.has("Pin to Sidebar")), "the folder's menu offers Pin to Sidebar"
        assert explorer.act("Pin to Sidebar")
        bookmarks = home / ".config" / "gtk-3.0" / "bookmarks"
        projects = (home / "Documents" / "Projects").as_uri()
        assert explorer.wait(lambda: bookmarks.exists() and projects in bookmarks.read_text(encoding="utf-8"))
        select(explorer, "report")
        explorer.key("Menu")
        assert explorer.wait(lambda: explorer.has("Add to Favorites"))
        assert explorer.act("Add to Favorites")
        favorites = tmp_path / "data" / "neodesk" / "explorer" / "favorites"
        report = (home / "Documents" / "report.txt").as_uri()
        assert explorer.wait(lambda: favorites.exists() and report in favorites.read_text(encoding="utf-8"))
        assert report not in bookmarks.read_text(encoding="utf-8"), "a file never goes into GTK's bookmarks"
        # File Explorer's sidebar and Home show both
        assert explorer.wait(lambda: explorer.has("Projects", "list item"))
        assert explorer.wait(lambda: explorer.has("report.txt", "list item")), "Favorites in the sidebar"
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: explorer.has("Projects", "button")), "Quick access on Home"
        assert explorer.wait(lambda: explorer.has("report.txt", "button")), "Favorites on Home"
        # another GTK app's file dialog
        with subprocess.Popen(  # noqa: S603 - our interpreter and a fixed script
            [sys.executable, "-c", DIALOG, str(home / "Music")],
            env=explorer.shell.env,
            stdout=subprocess.PIPE,
            text=True,
        ) as dialog:
            try:
                assert dialog.stdout is not None
                assert dialog.stdout.readline().strip() == "shown"
                assert explorer.wait(
                    lambda: any(n["name"] == "Projects" and n["showing"] for n in explorer.tree_of(dialog.pid))
                )
                assert not any(n["name"] == "report.txt" for n in explorer.tree_of(dialog.pid)), "not a bookmark"
            finally:
                dialog.terminate()
                dialog.wait(timeout=GIO_TIMEOUT_S)


# ── AC-FILES-1-4: the Recycle Bin ─────────────────────────────────────────────────────────────────────────────────


def test_delete_goes_to_the_shared_trash_and_restore_brings_it_back(tmp_path: Path) -> None:
    with running(tmp_path, gvfs=True) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "notes")
        explorer.key("Delete")
        assert explorer.wait(lambda: any(t == "Delete item" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        assert explorer.wait(lambda: not (documents / TRASH_NOTE).exists())
        listed = gio(explorer, "trash", "--list")
        assert str(documents / TRASH_NOTE) in listed, f"gio trash --list (other apps) sees it: {listed!r}"
        info = gio(explorer, "info", "-a", "trash::orig-path,trash::deletion-date", "trash:///" + TRASH_NOTE)
        assert "trash::deletion-date" in info
        # the Recycle Bin lists it with its original place; Restore puts it back
        explorer.go("Recycle Bin")
        wait_title(explorer, "Recycle Bin")
        assert explorer.wait(lambda: row(explorer, TRASH_NOTE) is not None)
        assert explorer.has("Original path")
        select(explorer, "notes")
        assert explorer.act("Restore", "button")
        assert explorer.wait((documents / TRASH_NOTE).exists)
        assert str(documents / TRASH_NOTE) not in gio(explorer, "trash", "--list")
        # Shift+Delete asks, with Permanently delete ticked, and deletes for good
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "report")
        explorer.key("Delete", "shift")
        assert explorer.wait(lambda: any(t == "Delete item" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        assert any(n["name"] == "Permanently delete" and n["checked"] for n in explorer.shell.tree())
        explorer.key("Return")
        assert explorer.wait(lambda: not (documents / "report.txt").exists())
        assert "report.txt" not in gio(explorer, "trash", "--list"), "deleted for good, not recycled"


def test_where_there_is_no_recycle_bin_permanent_deletion_is_offered(tmp_path: Path) -> None:
    # GLib refuses to trash on the session's runtime folder (a tmpfs: a "system internal" mount)
    with running(tmp_path, gvfs=True) as explorer:
        scratch = explorer.shell.session.runtime_dir / "on-tmpfs"
        scratch.mkdir()
        (scratch / "draft.txt").write_text("x", encoding="utf-8")
        explorer.go(scratch)
        wait_title(explorer, "on-tmpfs")
        select(explorer, "draft")
        explorer.key("Delete")
        assert explorer.wait(lambda: any(t == "Delete item" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        assert explorer.wait(lambda: any(t == "Delete permanently" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        assert explorer.wait(lambda: not (scratch / "draft.txt").exists())
