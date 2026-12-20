# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's Properties window as Files has it (PROP-01..04, OPS-38 and OPS-39 as PROP-04 opens them).

Files' `MainPropertiesPage`: the page list (General is the only page built), Save and Cancel; `GeneralPage`: the name
changed by Save, the Read-only and Hidden attributes written only when changed to a decided value (so a mixed
selection keeps its own), Hidden as the folder's `.hidden` (decision Q12); for a drive, its ring of the space used
and "Cleanup your drive contents" and "Format drive". Format asks first, naming the drive, and Cancel does nothing.

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py). A drive other
than C: is a FUSE stick in File Explorer's own mount namespace, where udisks2 mounts a user's stick
(``/run/media/$USER``; tests/ui/fuse_stick.py), so GIO lists it as a drive whatever folder the test runs in. The
sandbox has no system bus: nothing here reaches udisks2. With ``NEODESK_SHOTS`` set, the screens of each surface are
kept there (``prop-*.png``).
"""

import contextlib
import hashlib
import os
import stat
import time
from functools import partial
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests.ui import fuse_stick
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.shell_driver import wait_for
from tests.ui.test_explorer import row, select, wait_title
from tests.ui.test_explorer_commands import sidebar_menu
from tests.ui.test_explorer_look import Box, Screen, origin
from tests.ui.test_explorer_operations import MEDIA, on_a_stick, stick_gone
from tests.ui.test_explorer_views import click, config

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SHOTS = os.environ.get("NEODESK_SHOTS", "")
PROPERTIES = "Properties"
THEMES = ["dark", "light"]
SETTLE_S = 1.5
PAGE_NOTCHES = 10  # more than the page is taller than the window
SCROLLED_S = 0.5  # the wheel's scrolling eases out
HIDDEN_ROW = 1
CACHED_BYTES = 4096  # a dialog that would follow an answer would be there by now
# The stick says 3/8 of its blocks are free: 62.5 % used, "63%" as .NET rounds it (Rust's own format gives "62").
STICK_FREE = fuse_stick.BLOCKS * 3 // 8
STICK_PERCENT = "63%"
ITEM_NAME = "Item Name"  # the name box's accessible name (its placeholder)
SYSTEM_DRIVE = "Local Disk (C:)"
# A volume in fstab, not mounted, on the system's disk as the owner's Mac partition is: the block device the root is
# on, or, where the root is no block device (a container), a device that cannot be read, which counts as the system's.
NOT_MOUNTED = "Backup"
NO_DEVICE = "/dev/neodesk-test-no-device"
FORMAT_WARNING = (
    "WARNING: Formatting will erase ALL data on this disk.\nTo format the disk, click OK. To quit, click CANCEL."
)


def shoot(explorer: Explorer, name: str) -> None:
    """Keep the screen as ``name`` when screens are kept."""
    if SHOTS:
        explorer.shell.save_screen(Path(SHOTS) / f"{name}.png")


def themed(theme: str) -> Callable[[Path], None]:
    return config(f'[explorer]\ntheme = "{theme}"\n')


def open_properties(explorer: Explorer) -> None:
    explorer.key("Return", "alt")
    assert explorer.wait(lambda: PROPERTIES in explorer.titles()), explorer.titles()


def name_box(explorer: Explorer) -> dict[str, object]:
    """The Properties window's name box, as a screen reader has it."""
    return next(n for n in explorer.shell.tree() if n["name"] == ITEM_NAME and n["showing"] and "text" in n)


def name_stays(explorer: Explorer, name: str) -> None:
    """The name box shows ``name`` and offers no editing: a click gives it no keyboard, and typing changes nothing."""
    assert name_box(explorer)["text"] == name
    click(explorer, Screen(explorer).one("explorer-properties-name", window=PROPERTIES))
    explorer.type("x")
    box = name_box(explorer)
    assert not box["focused"], "the click gave it the keyboard"
    assert box["text"] == name, f"no letter taken off, nothing typed: {box['text']!r}"


def properties_closed(explorer: Explorer) -> bool:
    return PROPERTIES not in explorer.titles()


def in_documents(explorer: Explorer) -> None:
    explorer.go(explorer.home / "Documents")
    wait_title(explorer, "Documents")
    assert explorer.wait(lambda: row(explorer, "report.txt") is not None)


def node(explorer: Explorer, name: str, role: str | None = None) -> dict[str, object]:
    found = explorer.showing(name, role)
    assert found, f"no {name!r} ({role}) showing"
    return found[0]


def to_the_end(explorer: Explorer) -> None:
    """Turn the wheel over the page until its end shows (the Attributes are below the window's height)."""
    page = Screen(explorer).one("explorer-properties-page", window=PROPERTIES)
    left, top = origin(explorer, PROPERTIES)
    explorer.shell.pointer(left + page.x + page.w / 2, top + page.y + page.h / 4)
    explorer.shell.scroll(PAGE_NOTCHES)
    time.sleep(SCROLLED_S)


def attribute_check(explorer: Explorer, index: int) -> Box:
    """The check box of the Attributes' row ``index`` (Read-only, Hidden) on screen."""
    screen = Screen(explorer)
    rows = screen.one("explorer-properties-attributes", window=PROPERTIES)
    return [b for b in screen.below(rows) if b.data["node"] == "checkbutton"][index]


def names_starting(explorer: Explorer, prefix: str) -> list[str]:
    """The names in the accessibility tree that start with ``prefix``."""
    return sorted(str(n["name"]) for n in explorer.shell.tree() if str(n["name"]).startswith(prefix))


def type_name(explorer: Explorer, text: str) -> None:
    """Click the name box, select what it holds and type ``text``."""
    click(explorer, Screen(explorer).one("explorer-properties-name", window=PROPERTIES))
    assert explorer.wait(lambda: any(n["focused"] and n["name"] == "Item Name" for n in explorer.shell.tree()))
    explorer.key("a", "ctrl")
    explorer.type(text)


@pytest.mark.parametrize("theme", THEMES)
def test_the_window_lists_its_pages_and_saves_or_cancels(tmp_path: Path, theme: str) -> None:
    """PROP-01/02: "Properties", the page list (General, shown), Back disabled, Save, Cancel; Cancel, Escape close."""
    with running(tmp_path, prepare=themed(theme)) as explorer:
        in_documents(explorer)
        select(explorer, "notes")
        open_properties(explorer)
        general = node(explorer, "General", "list item")
        assert general["selected"], "the page shown is marked in the list"
        # the main window's Back goes back to Home; Properties' has no page to go back to
        assert sorted(bool(n["sensitive"]) for n in explorer.showing("Back", "button")) == [False, True]
        node(explorer, "Save", "button")
        assert explorer.editing("notes.md"), "the name box holds the name"
        location = f"Location: {explorer.home / 'Documents'}"
        assert explorer.wait(lambda: explorer.has(location, "label")), "More details is open, with the location"
        sizes = partial(names_starting, explorer, "Size")
        assert explorer.wait(lambda: "Size: 8 B (8 bytes)" in sizes()), sizes()
        shoot(explorer, f"prop-general-{theme}")
        assert explorer.act("Attributes", "button")
        assert explorer.wait(lambda: explorer.has("Hidden", "check box"))
        to_the_end(explorer)
        shoot(explorer, f"prop-attributes-{theme}")
        assert explorer.act("Cancel", "button")
        assert explorer.wait(lambda: properties_closed(explorer))
        open_properties(explorer)
        explorer.key("Escape")
        assert explorer.wait(lambda: properties_closed(explorer))
        # several items: no name box, their count, and what they are
        explorer.key("a", "ctrl")
        open_properties(explorer)
        assert explorer.wait(lambda: explorer.has("3 files, 1 folder", "label")), "the folders inside count too"
        assert explorer.has("Type: Different types", "label")
        assert not explorer.showing("Item Name"), "no name for several items"
        shoot(explorer, f"prop-several-{theme}")


def test_save_renames_the_item_and_refuses_a_name_no_drive_allows(tmp_path: Path) -> None:
    """PROP-02: Save gives the item the name typed; a name with "/" is refused in Files' words and nothing changes."""
    documents = tmp_path / "home" / "Documents"
    with running(tmp_path) as explorer:
        in_documents(explorer)
        select(explorer, "report")
        open_properties(explorer)
        type_name(explorer, "summary.txt")
        assert explorer.act("Save", "button")
        assert explorer.wait(lambda: properties_closed(explorer)), "Save closes the window"
        assert explorer.wait((documents / "summary.txt").exists)
        assert not (documents / "report.txt").exists()
        assert explorer.wait(lambda: row(explorer, "summary.txt") is not None), "the list shows the new name"
        select(explorer, "summary")
        open_properties(explorer)
        type_name(explorer, "a/b")
        assert explorer.act("Save", "button")
        assert explorer.wait(lambda: "This action cannot be done" in explorer.titles()), explorer.titles()
        assert explorer.has("The specified item name is invalid", "label")
        assert (documents / "summary.txt").exists(), "nothing was renamed"


def test_save_on_a_mixed_selection_keeps_each_items_attributes(tmp_path: Path) -> None:
    """PROP-01/03: Read-only and Hidden of a mixed selection show indeterminate, and Save leaves each item as it was."""
    documents = tmp_path / "home" / "Documents"

    def mixed(home: Path) -> None:
        (home / "Documents" / "report.txt").chmod(stat.S_IRUSR)  # read-only; notes.md is not
        (home / "Documents" / ".hidden").write_text("notes.md\n", encoding="utf-8")  # hidden; report.txt is not
        themed("dark")(home)
        config_file = home / ".config" / "neodesk" / "config.toml"
        config_file.write_text(config_file.read_text(encoding="utf-8") + "show_hidden_items = true\n", encoding="utf-8")

    with running(tmp_path, prepare=mixed) as explorer:
        in_documents(explorer)
        select(explorer, "notes")
        explorer.key("Down", "shift")
        both = ("notes.md", "report.txt")
        assert explorer.wait(lambda: all(any(r.startswith(n) for r in explorer.selected_rows()) for n in both))
        open_properties(explorer)
        assert explorer.act("Attributes", "button")
        assert explorer.wait(lambda: explorer.has("Read only", "check box"))
        for name in ("Read only", "Hidden"):
            check = node(explorer, name, "check box")
            assert check["indeterminate"], f"{name}: some items have it and some do not"
        to_the_end(explorer)
        shoot(explorer, "prop-mixed-dark")
        assert explorer.act("Save", "button")
        assert explorer.wait(lambda: properties_closed(explorer))
        assert not (documents / "report.txt").stat().st_mode & stat.S_IWUSR, "report.txt is still read-only"
        assert (documents / "notes.md").stat().st_mode & stat.S_IWUSR, "notes.md is still writable"
        assert (documents / ".hidden").read_text(encoding="utf-8") == "notes.md\n", "Hidden is as it was"


def test_hidden_is_written_to_the_folders_list_and_the_item_goes(tmp_path: Path) -> None:
    """PROP-03, Q12: Hidden ticked and saved lists the name in the folder's `.hidden`; with hidden items off it goes."""
    documents = tmp_path / "home" / "Documents"
    with running(tmp_path) as explorer:
        in_documents(explorer)
        select(explorer, "report")
        open_properties(explorer)
        assert explorer.act("Attributes", "button")
        assert explorer.wait(lambda: explorer.has("Hidden", "check box"))
        assert not node(explorer, "Hidden", "check box")["checked"]
        to_the_end(explorer)
        click(explorer, attribute_check(explorer, HIDDEN_ROW))
        assert explorer.wait(lambda: node(explorer, "Hidden", "check box")["checked"])
        assert explorer.act("Save", "button")
        assert explorer.wait(lambda: properties_closed(explorer))
        assert explorer.wait((documents / ".hidden").exists)
        assert (documents / ".hidden").read_text(encoding="utf-8") == "report.txt\n"
        assert explorer.wait(lambda: row(explorer, "report.txt") is None), "a hidden item is not listed"
        assert row(explorer, "notes.md") is not None, "the others are"


def test_save_with_hidden_ticked_and_a_new_name_hides_the_renamed_item(tmp_path: Path) -> None:
    """PROP-02/03 (found in the live check of 97474f9): Hidden ticked and the name changed, then Save.

    Save writes Hidden, then renames (`SaveBaseAsync`); on Windows the attribute is the file's and goes with the
    rename, so the renamed item is hidden, and the old name hides nothing.
    """
    documents = tmp_path / "home" / "Documents"
    with running(tmp_path) as explorer:
        in_documents(explorer)
        select(explorer, "report")
        open_properties(explorer)
        type_name(explorer, "summary.txt")
        assert explorer.act("Attributes", "button")
        assert explorer.wait(lambda: explorer.has("Hidden", "check box"))
        to_the_end(explorer)
        click(explorer, attribute_check(explorer, HIDDEN_ROW))
        assert explorer.wait(lambda: node(explorer, "Hidden", "check box")["checked"])
        shoot(explorer, "prop-hidden-rename-before")
        assert explorer.act("Save", "button")
        assert explorer.wait(lambda: properties_closed(explorer))
        assert explorer.wait((documents / "summary.txt").exists), "renamed"
        hidden_list = documents / ".hidden"
        assert explorer.wait(
            lambda: hidden_list.exists() and hidden_list.read_text(encoding="utf-8") == "summary.txt\n"
        )
        assert explorer.wait(lambda: row(explorer, "summary.txt") is None), "the renamed item is hidden"
        assert row(explorer, "report.txt") is None, "and listed under no other name"
        shoot(explorer, "prop-hidden-rename-after")
        (documents / "report.txt").write_text("a new report\n", encoding="utf-8")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None), "the old name hides nothing"


def stick_env() -> dict[str, str]:
    return {fuse_stick.FREE: str(STICK_FREE)}


def with_stick(
    tmp_path: Path, theme: str = "dark", then: str = ""
) -> tuple[Path, Path, list[str], Callable[[Path], None]]:
    """A stick mounted in File Explorer's namespace at ``/run/media/$USER/stick``, as udisks2 mounts one."""
    stick, pull = MEDIA / "stick", tmp_path / "pull"
    return stick, pull, on_a_stick(stick, pull, then), themed(theme)


def drive_properties(explorer: Explorer, stick: Path) -> None:
    """Go to the stick and open Properties with nothing selected: the drive's own (`OpenPropertiesWindow`)."""
    explorer.go(stick)
    wait_title(explorer, "stick")
    open_properties(explorer)
    assert explorer.wait(lambda: explorer.has(STICK_PERCENT, "progress bar")), "the drive's page"


@contextlib.contextmanager
def stick_running(
    tmp_path: Path, theme: str = "dark", extra_env: dict[str, str] | None = None, then: str = ""
) -> Iterator[tuple[Explorer, Path]]:
    stick, pull, command, look = with_stick(tmp_path, theme, then)
    try:
        with running(tmp_path, prepare=look, command=command, extra_env=stick_env() | (extra_env or {})) as explorer:
            yield explorer, stick
    finally:
        pull.touch()  # the stick's process ends
        wait_for(partial(stick_gone, pull))


@pytest.mark.parametrize("theme", THEMES)
def test_a_drives_page_has_its_ring_and_both_cards(tmp_path: Path, theme: str) -> None:
    """PROP-04: the ring says the share used ("63%", .NET's rounding), the legend's sizes, Clean up and Format."""
    with stick_running(tmp_path, theme) as (explorer, stick):
        drive_properties(explorer, stick)
        assert explorer.has("Type: Fixed Disk Drive", "label")
        assert explorer.has("Used space: 2.5 GiB", "label"), "5/8 of the stick's 4 GiB"
        assert explorer.has("Free space: 1.5 GiB", "label")
        assert explorer.has("Capacity: 4 GiB", "label")
        assert explorer.has("Cleanup your drive contents", "button")
        assert explorer.has("Format drive", "button")
        assert not explorer.showing("Attributes"), "a drive has no attributes"
        shoot(explorer, f"prop-drive-{theme}")
        click(explorer, Screen(explorer).one("explorer-properties-name", window=PROPERTIES))
        assert explorer.wait(lambda: name_box(explorer)["focused"]), "a stick's name can be changed"
        assert explorer.wait(lambda: name_box(explorer)["text"] == "stick"), "letter off (GettingFocus)"
        assert explorer.act("Bytes", "toggle button")
        assert explorer.wait(lambda: explorer.has("2.5 GiB (2,684,354,560 bytes)", "label")), "the long size"
        shoot(explorer, f"prop-bytes-{theme}")


def test_the_system_drive_is_never_offered_for_formatting(tmp_path: Path) -> None:
    """PROP-04, OPS-38: C:'s page has Clean up and no Format (`FormatVisibility`), and its name is read-only."""
    with running(tmp_path) as explorer:
        explorer.go("/")
        assert explorer.wait(lambda: any("(C:)" in t for t in explorer.titles())), explorer.titles()
        open_properties(explorer)
        assert explorer.wait(lambda: explorer.has("Cleanup your drive contents", "button"))
        assert not explorer.showing("Format drive"), "the system drive is not formatted"
        kind = root_filesystem()
        assert explorer.has(f"File system: {kind}", "label"), f"the mount's {kind}, not GIO's statfs name (ext3/ext4)"
        name_stays(explorer, SYSTEM_DRIVE)


def root_filesystem() -> str:
    """The mount table's type of the root file system ("ext4" on the owner's machine; Windows has no name for it)."""
    for line in Path("/proc/self/mountinfo").read_text(encoding="utf-8").splitlines():
        fields, _, rest = line.partition(" - ")
        if fields.split()[4] == "/":
            return rest.split()[0]
    msg = "no root file system"
    raise AssertionError(msg)


def root_device() -> str:
    """The block device the root file system is on, or :data:`NO_DEVICE` when it is on none."""
    for line in Path("/proc/self/mountinfo").read_text(encoding="utf-8").splitlines():
        fields, _, rest = line.partition(" - ")
        source = rest.split()[1]
        if fields.split()[4] == "/" and source.startswith("/dev/") and Path(source).is_block_device():
            return source
    return NO_DEVICE


def test_a_volume_not_mounted_on_the_systems_disk_has_no_cleanup_and_a_fixed_name(tmp_path: Path) -> None:
    """PROP-04: a partition of the system's disk not mounted has Properties alone, without Clean up or a new name.

    As the owner's Mac partition, which Linux cannot mount: its page has no Clean up (nothing is there to clean until
    it is mounted), no Format, and a read-only name (the owner's rule: nothing on the system's disk is relabelled).
    GIO lists it from fstab (``LIBMOUNT_FSTAB``, read by libmount for GLib): a "user" entry, not mounted.
    """
    fstab = tmp_path / "fstab"
    fstab.write_text(f"{root_device()} {MEDIA / NOT_MOUNTED} ext4 noauto,user 0 0\n", encoding="utf-8")
    with running(tmp_path, extra_env={"LIBMOUNT_FSTAB": str(fstab)}) as explorer:
        assert sidebar_menu(explorer, NOT_MOUNTED) == [
            PROPERTIES,
            "Create Drive Image…",
            "Clone Drive to Another Disk…",
        ], "only Properties and disk imaging"
        assert explorer.act(PROPERTIES, "menu item")
        assert explorer.wait(lambda: PROPERTIES in explorer.titles()), explorer.titles()
        assert explorer.wait(lambda: explorer.has("Type: Unmounted Drive", "label")), "the drive's own page"
        shoot(explorer, "prop-not-mounted")
        assert not explorer.showing("Cleanup your drive contents"), "nothing to clean on a volume not mounted"
        assert not explorer.showing("Format drive"), "on the system's disk"
        name_stays(explorer, NOT_MOUNTED)


@pytest.mark.parametrize("theme", THEMES)
def test_format_asks_naming_the_drive_and_cancel_does_nothing(tmp_path: Path, theme: str) -> None:
    """OPS-38: Start asks with Windows' warning, titled with the drive and its letter; Cancel leaves everything.

    The stick is no block device, so OK there is answered as Windows answers a drive it cannot format, without any
    call to udisks2 (the sandbox has no system bus: a call would fail with D-Bus' message instead).
    """
    with stick_running(tmp_path, theme) as (explorer, stick):
        drive_properties(explorer, stick)
        assert explorer.act("Format drive", "button")
        title = "Format stick (D:)"
        assert explorer.wait(lambda: title in explorer.titles()), explorer.titles()
        for field in ("Capacity:", "File system", "Allocation unit size", "Volume label", "Quick Format"):
            assert explorer.shell.showing(field), f"{field} missing"
        shoot(explorer, f"prop-format-{theme}")
        assert explorer.act("Start", "button")
        assert explorer.wait(lambda: explorer.titles().count(title) == 2), "the question, over the dialog"
        assert explorer.has(FORMAT_WARNING, "label")
        shoot(explorer, f"prop-format-confirm-{theme}")
        assert explorer.shell.act_after(FORMAT_WARNING, "Cancel"), "the question's Cancel (Properties has one too)"
        assert explorer.wait(lambda: explorer.titles().count(title) == 1), "the question went"
        assert not wait_for(lambda: len(explorer.titles()) != 3, SETTLE_S), explorer.titles()
        assert explorer.has("Start", "button"), "the Format dialog stays, nothing done"
        assert explorer.act("Start", "button")
        assert explorer.wait(lambda: explorer.has(FORMAT_WARNING, "label"))
        assert explorer.shell.act_after(FORMAT_WARNING, "OK")
        assert explorer.wait(lambda: explorer.has("File Explorer was unable to complete the format.", "label"))


def test_disk_cleanup_lists_what_it_frees_and_deletes_only_what_is_ticked(tmp_path: Path) -> None:
    """OPS-39: the thumbnails (ticked, as Windows ticks them) and the cache; OK asks, Delete Files deletes the ticked.

    The drive is the stick, holding File Explorer's cache folder (``XDG_CACHE_HOME``). Only File Explorer's namespace
    may use the stick, so what is on it is made there first, and what is left is seen in File Explorer's own list.
    """
    cache = MEDIA / "stick" / "cache"
    made = (
        'mkdir -p "$2/cache/thumbnails/normal" "$2/cache/app" '
        f'&& head -c {CACHED_BYTES} /dev/zero > "$2/cache/thumbnails/normal/a.png" '
        f'&& head -c {CACHED_BYTES} /dev/zero > "$2/cache/app/blob" && '
    )
    with stick_running(tmp_path, extra_env={"XDG_CACHE_HOME": str(cache)}, then=made) as (explorer, stick):
        explorer.go(stick)
        wait_title(explorer, "stick")
        open_properties(explorer)
        assert explorer.act("Cleanup your drive contents", "button")
        assert explorer.wait(lambda: "Disk Cleanup for stick (D:)" in explorer.titles()), explorer.titles()
        assert explorer.wait(
            lambda: explorer.has("Thumbnails", "check box") and explorer.has("Cache files", "check box")
        )
        assert node(explorer, "Thumbnails", "check box")["checked"]
        assert not node(explorer, "Cache files", "check box")["checked"]
        intro = partial(names_starting, explorer, "You can use")
        assert explorer.wait(lambda: bool(intro())), "every size counted"
        assert intro() == ["You can use Disk Cleanup to free up to 8 KiB of disk space on stick (D:)."], intro()
        shoot(explorer, "prop-cleanup-dark")
        assert explorer.act("OK", "button")
        assert explorer.wait(lambda: explorer.has("Delete Files", "button"))
        shoot(explorer, "prop-cleanup-confirm-dark")
        assert explorer.act("Delete Files", "button")
        assert explorer.wait(lambda: "Disk Cleanup for stick (D:)" not in explorer.titles()), "done, it closes"
        explorer.key("Escape")  # Properties closes
        assert explorer.wait(lambda: properties_closed(explorer))
        explorer.go(cache / "thumbnails")
        wait_title(explorer, "thumbnails")
        assert explorer.wait(lambda: explorer.has("This folder is empty.", "label")), "the thumbnails went"
        explorer.go(cache / "app")
        wait_title(explorer, "app")
        assert explorer.wait(lambda: row(explorer, "blob") is not None), "what was not ticked stays"


def test_permissions_and_hashes_pages_navigate_verify_and_save_mode(tmp_path: Path) -> None:
    """PROP-11 & PROP-14: Permissions toggles execute bit on Save; Hashes computes digests and Back returns."""
    documents = tmp_path / "home" / "Documents"
    with running(tmp_path) as explorer:
        in_documents(explorer)
        notes = documents / "notes.md"
        expected_sha256 = hashlib.sha256(notes.read_bytes()).hexdigest()
        select(explorer, "notes")
        open_properties(explorer)
        screen = Screen(explorer)
        pane = screen.one("explorer-properties-pane", window=PROPERTIES)
        click(explorer, screen.label(pane, "Permissions"))
        assert explorer.wait(lambda: explorer.has("Allow executing file as program", "check box"))
        # Back button in Properties is now enabled after navigating away from General.
        assert all(bool(n["sensitive"]) for n in explorer.showing("Back", "button"))
        shoot(explorer, "prop-permissions-dark")
        screen = Screen(explorer)
        click(
            explorer,
            screen.label(
                screen.one("explorer-properties-content", window=PROPERTIES), "Allow executing file as program"
            ),
        )
        screen = Screen(explorer)
        pane = screen.one("explorer-properties-pane", window=PROPERTIES)
        click(explorer, screen.label(pane, "Hashes"))
        assert explorer.wait(lambda: explorer.has(expected_sha256, "label")), "SHA-256 computed on worker"
        assert explorer.wait(lambda: explorer.has("All hashes computed.", "label"))
        shoot(explorer, "prop-hashes-dark")
        assert explorer.act("Save", "button")
        assert explorer.wait(lambda: properties_closed(explorer))
        assert bool(notes.stat().st_mode & stat.S_IXUSR), "Owner execute bit saved to disk"
