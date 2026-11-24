# Spike: extended attributes across copy, move and the trash (AC-FILES-0-4)

File Explorer keeps tags in the `user.neodesk.tags` extended attribute (decision Q10) and shows other `user.`
attributes as Windows' alternate data streams (OPS-17). The question: does GIO carry them through copy, move and the
trash, across filesystems, and how does File Explorer know a target will lose them (FIRST-04)?

## What was run

```sh
cargo build -p neodesk-explorer-core --examples
packaging/test-scope.sh .venv/bin/python -m tests.spikes.explorer_file_ops xattrs-trash
```

`tests/spikes/explorer_file_ops.py` runs in the private test session, then in a private user and mount namespace
(visible to this run only; no root, no loop device, nothing in the owner's file manager) with three filesystems
besides the session's home (tmpfs, with user xattrs):

- a bind mount of a folder on the root ext4 filesystem: a second device with user xattrs;
- a ramfs: no user xattrs, standing in for FAT and exFAT, which have none;
- a second tmpfs (used by the trash spike).

GIO runs with a private `gvfsd` and `gvfsd-metadata` on the session's own bus, as in the real session. Each file got
`user.neodesk.tags=1,4` and `user.example.note`; every copy and move was made with GIO (`g_file_copy`,
`g_file_move`) with `FileCopyFlags::NONE` and with `ALL_METADATA`, from home and from ext4 to the same filesystem,
the other one, and ramfs. Results: `reports/files-spikes.json`, key `xattrs` (and `trash_restore` for the trash).

## Results

| | to the same filesystem | to the other device (ext4 ↔ tmpfs) | to ramfs (no xattrs) |
|---|---|---|---|
| copy, `NONE` | kept | kept | **dropped silently**, copy succeeds |
| copy, `ALL_METADATA` | kept | kept | **dropped silently**, copy succeeds |
| move, `NONE` | kept (rename) | kept (copy + delete) | **dropped silently**, source deleted |
| move, `ALL_METADATA` | kept | kept | **dropped silently**, source deleted |

- GIO reads and writes user xattrs as its `xattr::` namespace: `xattr::neodesk.tags` is `user.neodesk.tags` on disk,
  both ways.
- GIO copies a file's user xattrs even without `ALL_METADATA`.
- To a filesystem without user xattrs GIO reports success and drops them; a move then deletes the source, so the
  tags are gone for good with no error anywhere.
- Folders: GIO's `g_file_copy` does not copy folders (`WOULD_RECURSE`), so File Explorer makes each folder itself.
  `g_file_copy_attributes` (with `NONE` and with `ALL_METADATA`) copies the xattrs but then fails with "Setting
  attribute standard::size not supported" on every filesystem. Querying `xattr::*` and setting exactly that info
  with `g_file_set_attributes_from_info` copies them cleanly, and on ramfs fails with "Operation not supported".
- The trash keeps them: trashing (a rename into `Trash/files`, on home and on the other device) and restoring (a move
  out of `trash:///`) keep both attributes.
- Detecting a filesystem without user xattrs: setting and removing a probe attribute (`user.neodesk.probe`) on the
  target folder fails with `EOPNOTSUPP` on ramfs and works on tmpfs and ext4. `filesystem::type` says "ramfs",
  "tmpfs" and "ext3/ext4".

## Decision

- File Explorer lets GIO carry file xattrs (no own copy needed for files) and copies a folder's xattrs itself, as its
  `xattr::*` attributes with `g_file_set_attributes_from_info`, never with `g_file_copy_attributes`.
- GIO does not warn, so FIRST-04's warning ("tags and streams will be lost") is File Explorer's own check, made before
  a copy or move starts when any source item has user xattrs: probe the destination folder with a set-and-remove of
  `user.neodesk.probe` (exact for any filesystem, FAT, exFAT, NFS, SMB and FUSE included), cached per mount for the
  operation. A filesystem-type list would miss mount options (`nouser_xattr`) and network filesystems.

## Changes to the Phase 1 plan

- The operations engine needs the destination probe and the folder-xattr copy above (OPS-02, OPS-17, FIRST-04,
  TAG-03).
- Not run: a real FAT or exFAT stick (needs root or hardware); ramfs shows the same "no user xattrs" behaviour and the
  probe does not depend on the type. To repeat on the reference machine with a stick in Phase 1.
