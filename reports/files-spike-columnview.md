# File Explorer spike: a GtkColumnView with 10 000 and 100 000 items (VIEW-01)

`crates/neodesk-explorer/examples/spike_columnview.rs` (five Details columns: icon, Name, Date modified, Type, Size)
in the headless test compositor drawn on the GPU, driven by `tests/spikes/columnview.py`:

```sh
packaging/test-scope.sh .venv/bin/python -m tests.spikes.columnview report.json   # release build, waits for idle
```

Two models: `store` (a `gio::ListStore` holding a `GObject` per item, sorted by `GtkSortListModel` + `CustomSorter`)
and `lazy` (a list model over a plain `Vec`, handing out a `GObject` only for the item GTK asks for; sorted and
inserted in Rust, then `items_changed`). Items arrive in chunks, as an enumeration delivers them.

## Status: timings NOT certified

The driver waits for an idle machine (load ≤ 1.5); the load stayed 2.8-4.4 for the whole session (other agents'
builds), so it took no timings. The numbers below come from one functional run of the **debug** build at load
3.7-4.1: they show the design's shape, not the budgets.

| Model, items, chunk | first screen | all on screen | RSS loaded | scroll (240 frames) | sort to frame | 1 000 inserts |
|---|---|---|---|---|---|---|
| store 10 000 / 10 000 | 552 ms | 552 ms | 154 MB | 61.3 fps, p95 16.8 ms | 158 ms | 1 229 ms |
| lazy 10 000 / 1 000 | 475 ms (1 000 items) | 617 ms | 152 MB | 61.3 fps, p95 16.7 ms | 365 ms | 77 ms |
| store 100 000 / 100 000 | 964 ms | 964 ms | 188 MB | 61.6 fps, p95 16.6 ms | 1 222 ms | 3 270 ms |
| lazy 100 000 / 100 000 | 526 ms | 526 ms | 172 MB | 61.6 fps, p95 16.5 ms | 1 230 ms | 100 ms |
| lazy 100 000 / 5 000 | 443 ms (5 000 items) | 753 ms | 171 MB | 61.4 fps, p95 16.6 ms | 1 040 ms | 104 ms |

"First screen" counts from process start: about 300-400 ms of it is the GTK program's own start-up (first frame,
shader cache) before any item exists, which a resident File Explorer (Q18) does not pay per folder.

## Findings

- Scrolling holds the 60 Hz output's rate at 100 000 items with either model: GTK binds only visible rows.
- The `GObject`-per-item store costs memory and time up front (100 000 items: +16 MB, ~440 ms more than lazy) and
  `GtkSortListModel` makes single inserts slow (3.3 s for 1 000 at 100 000 items: each append re-sorts in place).
- Sorting 100 000 names takes about a second in the debug build (the comparison is a lowercase compare here; Files'
  natural, ICU-collated comparison will cost more).

## Decision (to confirm with idle, release-build timings)

- The lazy model: a Rust `Vec` of entries behind a `GListModel`, items made on demand; File Explorer sorts in Rust
  (off the GTK thread for large folders) and reports `items_changed`; monitor events insert by binary search.
- Precomputed sort keys (ICU4X collation keys) for large folders, so a sort is a key comparison.
- Enumeration delivers chunks (a few thousand) so the first screen shows before the folder is complete.
- Budgets: the scroll budget is met; the 10 000-item first screen (≤ 100 ms in a resident process) and complete
  (≤ 1 s) look attainable once start-up is excluded, but are to be measured on an idle machine with the release
  build (`tests/spikes/columnview.py`) before Phase 1 relies on them.
