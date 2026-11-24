# Spike: GIO copy progress and cancel on large trees (AC-FILES-0-4)

The operations engine (OPS-02, STAT-04) must copy trees with live progress, a prompt Cancel and Explorer's
name-clash choices. The question: can it be GIO's per-file `g_file_copy` driven by our own walk, and what do
progress, cancel and clashes look like?

## What was run

```sh
cargo build -p neodesk-explorer-core --examples
timeout 3600 packaging/test-scope.sh .venv/bin/python -m tests.spikes.explorer_file_ops copy
```

`crates/neodesk-explorer-core/examples/spike_copy.rs` walks the source with `enumerate_children` (the "Calculating…"
pass: every folder and file and the total size first), makes each folder, then `gio::File::copy` per file with a
progress callback and a `Cancellable` cancelled from another thread. It also runs the alternative, `chunked`: a
`std::io::copy` of a `Take<&File>`, which is one bounded `copy_file_range` call, so the kernel still copies (and
reflinks where the filesystem can) while progress and cancel are checked between chunks. The tree: 5 000 files of
4 KiB in 20 folders plus two of 256 MiB, on the root ext4 filesystem (in the test cache). Cancels used a 1 GiB file
on the same filesystem and a 512 MiB file copied from the session's tmpfs to ext4 (another device). Results:
`reports/files-spikes.json`, key `copy_progress_cancel`.

**Load:** each timing waited for an idle machine (load ≤ 1.5) within a 20-minute wall-clock budget for the whole
run. Other agents were building on the machine. Tree rounds 1 and 2 ran idle at load 1.49. Round 3 and every
cancel and cross-device timing ran **not idle**, at load 4.2–5.3, and are labelled so. They are not idle numbers.
The behaviour below (how often progress comes, when a cancel takes effect, what is left behind) does not depend on
the load. The milliseconds do.

## Results

Tree copy, 5 002 files, 532 MB (page cache warm after the first copy):

| round | load | GIO | GIO, `ALL_METADATA` | `cp -r` |
|---|---|---|---|---|
| 1 | 1.49 (idle) | 1.83 s | 1.07 s | 0.37 s |
| 2 | 1.49 (idle) | 0.58 s | 0.64 s | 0.42 s |
| 3 | 4.70 (**not idle**) | 2.68 s | 2.18 s | 1.87 s |

- **Progress, same filesystem:** one callback per file, at its end. Each 256 MiB file reported once, so the longest
  gap between callbacks was 92–780 ms. GLib copies a local file with a single `copy_file_range` over the whole file.
- **Progress, across devices** (tmpfs → ext4): GLib falls back to splicing, with a callback every 1 MiB (513 for
  512 MiB; longest gap 18 ms, not idle).
- **Cancel, same filesystem:** a cancel at 50 ms or 400 ms took effect only when the whole 1 GiB file was done (2.5 s
  and 2.8 s later, not idle). The call still returned "Operation was cancelled" and left a complete 1 GiB
  destination behind. For a 50 GB file Cancel would do nothing for minutes.
- **Cancel, across devices:** returned in 6 ms (not idle) and left the partial destination (50 MiB of 512) on disk.
  **GIO never removes a partial file.**
- **Chunked `copy_file_range`, 8 MiB:** a cancel at 50 ms returned 13 ms later (not idle); the partial file was
  removed by the spike; the whole 1 GiB copied in 128 chunks in 2.7 s, against GIO's 2.8 s at the same load. The
  copy is byte-identical (checked with `cmp` in a trial run).
- **Name clashes** (`FileCopyFlags`):
  - an existing target without `OVERWRITE` gives `Exists` and leaves the target unchanged;
  - `OVERWRITE` replaces it; `OVERWRITE | BACKUP` keeps the old one as `b.txt~`;
  - copying a folder gives `WouldRecurse` (folders are ours to walk);
  - a file over a folder, even with `OVERWRITE`, gives `IsDirectory`.

## Decision

- The engine walks trees itself, as the spike does (sizes first for the total, then folders, then files), on a
  worker thread. Progress is aggregated as bytes of finished files plus the current file's bytes, sampled for the
  status center.
- **Local files are copied by File Explorer itself**, in bounded `copy_file_range` chunks (8 MiB) via
  `std::io::copy` of a `Take<&File>`. This keeps the kernel copy and reflinks, gives progress per chunk, and lets a
  cancel take effect within a chunk. It needs no `unsafe` and no new crate.
- **GIO's `g_file_copy` is used only for non-local locations** (GVfs: SFTP, SMB, MTP, `admin://`), which stream in
  chunks with progress and cancel.
- **Partial files are File Explorer's to clean up.** Each file is written to a temporary name in the destination
  folder (hidden, unique) and renamed into place when complete. The temporary file is removed on cancel or error,
  so other apps never see a half file and a replaced file survives until its replacement is complete.
- **Name clashes are decided before copying,** from the walk, through the conflict dialog: Replace, Skip, or Keep
  both, with Files' unique-name rule from the conformance cases. GIO's `OVERWRITE` carries out a Replace; `BACKUP` is
  not used (Explorer has no `~` backups).
- Throughput: GIO per-file copying of many small files was slower than `cp -r` in these runs (0.58–1.83 s against
  0.37–0.42 s idle), so the engine's small-file path, its own chunked copy with metadata, is measured against
  `cp -r` on an idle machine in Phase 1 with a budget.

## Changes to the Phase 1 plan

- OPS-02's row "GIO per-file copy with progress" becomes: our chunked copy for local files, GIO for GVfs locations,
  temporary-name-and-rename, conflicts decided up front.
- Re-measure the throughput and cancel latency on an idle reference machine. The latencies here were taken at load
  4–5 and are labelled not idle.
