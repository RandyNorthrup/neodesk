# Spike: the Recycle Bin across devices, and restore (AC-FILES-0-4)

File Explorer's Recycle Bin is the shared freedesktop trash through GIO (OPS-04, TRASH). GIO has no restore call.
The questions: where does GIO trash files on other devices, how is the trash listed, how is an item restored to its
place, and what happens when the folder is gone or the name is taken?

## What was run

```sh
cargo build -p neodesk-explorer-core --examples
packaging/test-scope.sh .venv/bin/python -m tests.spikes.explorer_file_ops xattrs-trash
```

In the private test session and a private user and mount namespace (see `reports/files-spike-xattrs.md`): the
session home (tmpfs), a bind mount of an ext4 folder as a second device, a second tmpfs and a ramfs; a private
`gvfsd` and `gvfsd-metadata` on the session's bus, so `trash:///` is the GVfs trash back end the real session uses.
Files (with tags) were trashed with `g_file_trash` from each place, listed through `trash:///` and `gio trash
--list`, and restored with `g_file_move` from the `trash:///` item to `trash::orig-path`. Results:
`reports/files-spikes.json`, key `trash_restore`.

GLib marks every bind mount "system internal" (its root is not the filesystem's root; the same goes for btrfs
subvolumes) and refuses to trash on it. A stick mounted by udisks under `/run/media` is not one. So the ext4 bind
mount was given GLib's documented override, an fstab entry with `x-gvfs-trash`, from a private fstab bound over
`/etc/fstab` in the namespace only; past that gate the code paths are those of a real second drive.

## Results

- **Home**: files go to `~/.local/share/Trash/files`, with `.trashinfo` `Path=` absolute and `DeletionDate=` local
  time without a zone (`2026-11-23T17:15:30`), as the spec says. A second `report.txt` from another folder becomes
  `report.2.txt` in the trash, its display name still `report.txt`.
- **Another device**: GIO creates `$topdir/.Trash-1000` at that filesystem's top folder; `Path=` is relative to the
  top folder (`docs/report.txt`), as the spec says. The files keep their xattrs (a rename).
- **Refused**: tmpfs and ramfs ("Trashing on system internal mounts is not supported"), and any bind mount or btrfs
  subvolume without `x-gvfs-trash`. In this case Windows asks "permanently delete?"; so will File Explorer.
- **Listing**: `trash:///` lists all five items, home and other device together, with `trash::orig-path` (absolute
  for both), `trash::deletion-date` and a physical `standard::target-uri`. An item from another device is named with
  its escaped physical path (`\tmp\…\.Trash-1000\files\report.txt`); its display name is the file name, so File
  Explorer shows `standard::display-name`. `gio trash --list` (other apps) lists the same five.
- **Restore** with `g_file_move(trash:///NAME → orig-path)`:
  - home and other device: restored, xattrs kept, `.trashinfo` removed by the back end, item count back to 0;
  - original folder deleted: fails with "No such file or directory"; after creating the folder again it restores;
  - name taken at the original place: fails with "File exists"; with `OVERWRITE` it replaces the file there.

## Decision

- Restore is `g_file_move` from the `trash:///` item to its `trash::orig-path` (the back end removes the
  `.trashinfo`), never File Explorer moving files out of `Trash/files` itself.
- Missing original folder: File Explorer creates it (with its parents) and restores, as Windows does.
- Name taken: the same conflict dialog as a paste (Replace / Skip / Keep both), "Keep both" with Files' unique
  name rule (the conformance cases of AC-FILES-0-3); Replace is `OVERWRITE`.
- Where GIO refuses to trash (system mounts, bind mounts, subvolumes), Delete asks to delete permanently, Windows'
  wording; File Explorer never trashes to another filesystem's trash.
- Tests of the Recycle Bin run a private `gvfsd` and `gvfsd-metadata` on the session bus, as this spike does, and stop
  the whole process tree after (gvfsd's back ends outlive it otherwise: the sandbox caught a leaked `gvfsd-trash`).

## Changes to the Phase 1 plan

- TRASH and OPS-04 gain the "cannot be recycled → delete permanently?" path and the recreate-folder restore.
- The owner's home is on the root ext4 filesystem, so everyday deletes recycle; removable drives get their own
  `.Trash-1000`. A real stick (FAT/exFAT under `/run/media`) and a btrfs subvolume are to be checked on the reference
  machine in Phase 1 (not possible here without root or hardware).
