# File Explorer, Phase 0: foundations and spikes

This is the report on Phase 0 of TASK-FILES, the native port of files-community/Files at commit 802ee68
(`docs/native/files-port.md`). It was built on branch `worktree-agent-a257db76732c0b13b`, from `m0-foundation`
1a48275 and later merged with 3effd12. Three forks did part of the work, and their branches are merged into it:

- the look spec;
- the file-operation spikes;
- the GUI spikes.

## What Phase 0 produced

### The two crates

- **`crates/neodesk-explorer-core`** has no GTK. Its licence is `MIT AND MPL-2.0`. It holds the files Phase 0
  translated or wrote:
  - `options.rs`: Files' sort and group options. This file is MPL-2.0.
  - `natural.rs`: the natural name order.
  - `size.rs`: size strings, translating Files and ByteSizeLib 2.1.2.
  - `grouping.rs`: grouping by size, name, type, folder and date.
  - `names.rs`: name checks, shortcut names and the unique-name loop.
  - `dotnet_collation.rs`: .NET's kana and width collation rules, translated from dotnet/runtime v10.0.14.
  - `calendar.rs`: .NET's calendar arithmetic and English date patterns.
  - `culture.rs`: .NET's case-insensitive culture comparison on ICU4X, its character classes and invariant casing.
  - `dotnet_format.rs`: .NET's `0.##` and `#,##0` number formats.
  - `drive_letters.rs`: drive letters by UUID, with persistence and `C:\` path parsing.
  - Spike examples: `spike_copy`, `spike_drives`.
- **`crates/neodesk-explorer`** is the GTK 4 program. Its licence is `MIT`, because it holds no MPL file yet.
  - It holds the licence files `LICENSE-MIT` (Files Community), `LICENSE-MPL` and `NOTICE.md` (NaturalStringComparer,
    ByteSize, the .NET runtime and ICU4X).
  - It holds `PROVENANCE.toml`, generated from the file headers.
  - Spike examples: `spike_columnview`, `spike_mica`.
- **Headers:** every Rust file in both crates starts with an SPDX line and its copyright lines. A translated file also
  has a `Translated from <upstream> <rev>: <path> (<licence>)` line for each of its sources. MPL-2.0 files keep MPL's
  Exhibit A notice and Files Community's copyright. Nothing a user sees carries Files' name, and there is no UI yet.
- **Licence texts:** the PKGBUILD's `_install_licences` installs `LICENSE`, `LICENSE-MIT`, `LICENSE-MPL` and
  `NOTICE.md` in `/usr/share/licenses/neodesk/`. A unit test runs that function against a temporary folder.
- **New workspace dependencies:** `icu_collator` (with the `unstable` feature, for the infallible root collator),
  `icu_properties` and `icu_casemap`, all 2.4 and licensed Unicode-3.0. They exist because .NET compares strings
  with ICU, and ICU4X is ICU's own Rust implementation of the same data.

### Tools

- **`tests/reference.py`** fetches the pinned upstreams, read-only, into `~/.cache/neodesk-tests/<name>-src`:
  - Files 802ee68;
  - ByteSize 2.1.2;
  - two files of dotnet/runtime;
  - WinUI 2.7.0's build lists and pages.

  It checks a revision mark on each copy. `python -m tests.reference --remove` deletes the copies.
- **`tests/explorer_provenance.py`** checks the licence rules and writes the provenance table (`--write`).
- **The look spec:** `tests/conformance/files_look.py` and `make_files_look_spec.py` produce
  `tests/conformance/files_look_spec.json`.
- **The conformance generator:**
  - `tests/conformance/make_files_cases.py` builds and runs the .NET harness.
  - `tests/conformance/csharp_extract.py` cuts members and statement blocks out of C# verbatim.
  - `tests/conformance/files_harness/` holds the stand-ins for Windows types.
  - The four files it writes are `tests/conformance/files_{natural_sort,size,grouping,unique_names}_cases.json`.
- **Spike drivers** in `tests/spikes/`: `explorer_file_ops.py`, `minimise_special.py`, `portal_filechooser.py` (with
  `portal_backend.py`), `columnview.py` and `mica.py`.
- **`dotnet-sdk`** was installed with `sudo -n pacman -S --needed`. `--print` showed four new packages
  (`dotnet-host`, `-runtime`, `-targeting-pack`, `-sdk` 10.0.14) and no upgrades. It is a development tool only. It is
  also on CI's install list; `just ci-local` reads the install step from `ci.yml`.

## Acceptance criteria and their evidence

### AC-FILES-0-1: the look spec

`files_look_spec.json` covers all seven surfaces in light and dark:

| Surface | Elements |
|---|---|
| MainPage | 125 |
| TabBar | 38 |
| NavigationToolbar | 167 |
| Toolbar | 717 |
| Sidebar | 268 |
| StatusBar | 146 |
| DetailsLayoutPage | 192 |

- **Contents:** 174 styles, 54 of them with visual-state setters. 1 395 resources resolve.
- **Unresolved, each recorded with what asked for it and why:**
  - the `SystemAccentColor` family, which Windows sets at run time; File Explorer uses NeoDesk's accent (Q3);
  - `PivotSegmentedStyle`, which lives in a CommunityToolkit package outside Files' source.
- **Sources:** each source is recorded with its revision, sha256 and licence.
- **Which WinUI pages:** they are picked the way WinUI's release build picks them, from `ProjectImports.targets` and
  each control's `.vcxitems`. The perf2026 set is excluded because Files does not enable `DefaultStyleOptimizations`.
- **Determinism:** a second run is byte-identical.
- **Tests:** `tests/integration/test_files_look_spec.py` (fresh run equals the committed file; determinism; coverage)
  and `tests/unit/test_files_look_spec.py` (the resolver's order).
- **Drills:** `files-look-spec-current` and `files-look-merge-order` both caught their defect.
- **The plan's values, checked against the sources:**
  - Confirmed: control radius 4, overlay radius 8, and the type ramp 12 / 14 / 20 / 28.
  - The 180–500 px sidebar and the 750 px dual-pane threshold live in `Constants.cs`, and they match.
  - **Correction:** SidebarView.xaml's own `MaxWidth` is 480, not 500.

### AC-FILES-0-2: provenance

- **What the check enforces** (`tests/explorer_provenance.py`):
  - an SPDX line is present, and it is MIT or MPL-2.0;
  - any MPL-2.0 source makes the file MPL-2.0, and the file must then carry Exhibit A;
  - NeoDesk's own files must be MIT;
  - each upstream's copyright line is kept, along with third-party lines (Mohammad Babayi for NaturalStringComparer);
  - revisions are the pinned ones;
  - each crate's `license` follows its files;
  - `PROVENANCE.toml` is current.
- **Tests:**
  - `tests/unit/test_explorer_provenance.py` (16 cases) covers every rule on synthetic trees, the real tree, and the
    installed licence texts.
  - `tests/integration/test_explorer_provenance.py` checks every declared source against the upstream at its pinned
    commit: it exists and has the licence its line names. It also checks that the .NET tables in
    `dotnet_collation.rs` equal `pal_collation.c` value for value.
- **Drills:**
  - `explorer-provenance-mpl-marked-mit` reported: *"crates/neodesk-explorer-core/src/options.rs: translates the
    MPL-2.0 file src/Files.App/Data/Enums/SortOption.cs but is marked MIT"*.
  - `explorer-provenance-source-licence` reported: *"grouping.rs: src/Files.App/Data/Enums/GroupOption.cs is MPL-2.0,
    not MIT"*.

### AC-FILES-0-3: conformance

- **What runs under .NET.** Files' own C# runs under .NET 10.0.14 on Linux, in culture en-US and time zone UTC. Each
  piece is a whole file, or members and statement blocks cut out verbatim, with substitutions that are declared and
  checked to match exactly once:
  - `NaturalStringComparer`, run whole;
  - Files' `ByteSize`, run whole;
  - `StringExtensions`' size members;
  - `GroupingHelper`'s size groups and keys;
  - `AbstractDateTimeFormatter.ToTimeSpanLabel` (`DateTimeOffset.Now` replaced by the case's "now");
  - `PathNormalization`'s trim and parent;
  - `FilesystemHelpers`' name checks and shortcut naming (the registry read replaced by the case's template);
  - `CopyAsync`'s unique-name loop (the copy call replaced by an attempt to create the name).
- **What the cases hold:**
  - 91 names compared pairwise (8 281 pairs) and 7 sorted lists;
  - 48 sizes, each in both unit settings, short and long, plus Files' own `ByteSize`;
  - grouping by size, by name (20 cases), by type (8), by folder (10), and 312 date groups (4 "now" moments × 26
    times × year, month and day);
  - 30 names checked with streams shown and hidden, 7 shortcut names and 11 unique-name cases.
- **Result:** `crates/neodesk-explorer-core/tests/conformance.rs` reproduces every case.
  - The natural order matches only with .NET's own collation rules for kana and width added to ICU's root collation,
    and with unpaired UTF-16 surrogates kept in code-unit order, as ICU4C does.
  - With ICU4X alone, 18 pairs differed.
- **Staleness test:** `tests/integration/test_files_conformance_cases.py` fails when a fresh run differs from the
  committed cases.
- **Drills:**
  - `files-natural-leading-zeros` reported 14 of 8 281 pairs differing.
  - `files-natural-dotnet-tailoring` reported *"あいう" vs "アイウ": Files -1, native 0*.
  - `files-cases-current` reported *"run python -m tests.conformance.make_files_cases and commit:
    ['files_size_cases.json'] changed"*.
- **Files' own behaviour, reproduced faithfully** (the product may differ, decided in Phase 1):
  - 1 000 to 1 023 bytes show as "1000 B" in binary units, and 1 048 575 bytes as "1024 KiB".
  - The unique-name loop turns ".bashrc" into " (1).bashrc".
  - The shortcut suffix is lower case ("X - shortcut.lnk").
- **One deliberate difference:** grouping by name takes the first whole character. Files takes the first UTF-16 code
  unit, which for an emoji is half a character that cannot be shown. This is documented in `grouping.rs`.

### AC-FILES-0-4: the spikes

Each spike has a report in `reports/files-spike-*.md`. Machine-readable results are in `reports/files-spikes.json`
(file operations) and `reports/files-spikes-ui.json` (GUI).

| Spike | Result | Decision |
|---|---|---|
| GIO copy progress and cancel (`files-spike-copy.md`) | Within one filesystem, GIO reports progress once per file, at its end. Cancelling a 1 GiB copy took effect only after the whole file was copied (about 2.5 s), and the full file stayed. Across devices GIO reports every 1 MiB and cancels in about 6 ms, but leaves a partial file. Copying in 8 MiB `copy_file_range` chunks cancels in 13 ms at GIO's speed. Tree of 5 002 files (532 MB): GIO 1.83 s / 0.58 s, `cp -r` 0.37 s / 0.42 s. | Local files use File Explorer's own chunked copy to a temporary name, renamed into place, with the temporary file deleted on cancel or error. GIO copies only GVfs locations (SFTP, SMB, MTP, admin). Name clashes are decided before copying. |
| xattrs across copy, move and trash (`files-spike-xattrs.md`) | GIO kept `user.` attributes in all 16 copies and moves between filesystems that have them, with or without `ALL_METADATA`. To a filesystem without them (ramfs, standing in for FAT/exFAT) it succeeded silently and dropped them; moves deleted the source. `g_file_copy_attributes` fails on folders (`standard::size`); copying `xattr::*` alone works. Trash and restore keep tags. | GIO carries file tags. File Explorer copies folder tags itself. FIRST-04's "attributes will be lost" warning comes from probing the destination with a `user.neodesk.probe` write before the operation. |
| Trash restore across devices (`files-spike-trash-restore.md`) | Home trash and `$topdir/.Trash-1000` follow the spec. GLib refuses to trash on tmpfs, ramfs, bind mounts and btrfs subvolumes. Moving the `trash:///` item to `trash::orig-path` restores it, keeps tags and removes the `.trashinfo`. It fails "No such file" when the folder is gone and "Exists" when the name is taken. | Restore is `g_file_move`, recreating a missing folder first. A taken name goes to the paste conflict dialog. Where GIO refuses to trash, Delete asks "Delete permanently?". |
| Drive letters by UUID (`files-spike-drive-letters.md`) | On this machine the root ext4 gets C: by UUID, and the EFI vfat partition is hidden, as Windows does. Unmounted partitions appear only through udisks2. The same letters came out on a second run. | Drives are keyed by filesystem UUID, otherwise by mount URI (`uri:smb://…`). Letters are kept in `$XDG_STATE_HOME/neodesk/explorer/drive-letters`. When D: to Z: are all taken, the absent drive seen longest ago gives up its letter. `C:\…` and `\\server\share` are read back to real paths. `drive_letters.rs` has 11 tests and 2 drills. |
| 100 000-row GtkColumnView (`files-spike-columnview.md`) | Both models scroll at about 61 fps (p95 16.6 ms) at 10 000 and 100 000 rows. A GObject per row (`gio::ListStore`) uses more memory (188 MB against 172 MB) and takes 3.3 s for 1 000 single inserts, against 0.1 s for a light model over a Rust `Vec`. Sorting 100 000 names took about 1.2 s in the debug build. | A light list model over a Rust `Vec`, with sorting and inserts in Rust, sort keys computed once, and items delivered in chunks. The budgets look attainable once program start-up (300–400 ms) is excluded, which a resident process (Q18) does not pay per folder. |
| FileChooser portal per toolkit (`files-spike-portal.md`) | xdg-desktop-portal 1.22.1 with a test back end on a private bus. Chrome 154 and Electron 42 reach it by default. GTK 4 and zenity reach it with `GDK_DEBUG=portals`, GTK 3 with `GTK_USE_PORTAL=1`. Qt 5 and Qt 6 did not reach it in any configuration tried; `qt6-wayland` is not installed. | Phase 5: File Explorer is the FileChooser back end. `neodesk migrate --explorer` writes the FileChooser line of `hyprland-portals.conf` and sets both variables, with rollback. Qt needs its own investigation. |
| Minimise to a special workspace (`files-spike-minimise.md`) | On the nested Hyprland 0.57.1, moving the window to `special:minimized` and back restores its workspace, position, size and floating state exactly. While minimised it is hidden, still listed by `hyprctl clients`, and stops drawing; focus moves on. Minimise takes about 12 ms and restore about 21 ms, with hyprctl's round trip included. Hyprland 0.57 accepts dispatchers only in Lua form. A client's own minimise request never reaches the `window.minimize` hook. | File Explorer's minimise button moves its own window and remembers where it was. One shared minimise/restore helper goes in `neodesk-core::compositor`, so the dock and switcher find and restore minimised windows the same way. |
| Mica from the wallpaper (`files-spike-mica.md`) | Both blurs hold 60 fps: GTK's blur node every frame, or the blur baked once into a texture and cropped. The backdrop matches the wallpaper behind the window within 5° of hue at every place. A move reaches the screen in about 33 ms median. Hyprland sends no move event, so the position is read from its socket. | File Explorer draws Mica itself, baked once per wallpaper, monitor and theme, then cropped at the window's position, with a luminosity blend and the tint on top. It polls the position only while the window can be moving. The tint colours come from WinUI. The opacities are provisional until a Windows capture or the owner's eye settles them. |

## Changes to the Phase 1 plan

1. **OPS-02:** a chunked local copy engine (temporary name, rename, cleanup on cancel) replaces "GIO per-file copy".
   GIO stays for GVfs locations.
2. **Operations engine:** it probes the destination's `user.` attribute support before an operation (FIRST-04), and
   copies folder tags itself.
3. **TRASH:** add "Delete permanently?" where GLib refuses to trash, and a restore that recreates a missing folder.
4. **NAV-13:** an unmounted volume takes its letter from its udisks2 UUID when first listed. The Drives tests need
   udisks2 mocked on a private system bus.
5. **VIEW-01:** a light list model over a Rust `Vec`, not a `gio::ListStore` of GObjects.
6. **WIN-02 / Q17:** the minimise/restore helper goes in `neodesk-core::compositor`, using Hyprland 0.57's Lua
   dispatchers.
7. **THEME-03 / Q4:** the window position is polled while the window can be moving (no move event exists). Mica's
   opacities are an open question for the owner, or for a Windows capture.
8. **Q21 / WIN-11 (Phase 5):** name `GDK_DEBUG=portals` for GTK 4. Qt needs a separate investigation.
9. **Sidebar:** the XAML `MaxWidth` is 480. Pick between the XAML's 480 and `Constants.cs`' 500 and record the
   choice.
10. **Re-measure on an idle machine:** the GtkColumnView budgets (release build, idle) and the copy and cancel timings
    that ran while the machine was busy.

## Gates

- **`just rust`** (with `CARGO_BUILD_JOBS=1`):
  - fmt and clippy (`-D warnings`) are clean;
  - 433 tests pass across the workspace.
  - In the first full run the neodesk-bar doc-test step could not find `neodesk_services`'s rlib in the shared build
    folder. A rerun of every doc-test passed, so it looks like the shared build folder changed under the run (another
    worktree's build); not reproduced.
  - The merge of the file-operation branch needed one fix: `drive_letters.rs` passes `&char` to
    `RangeInclusive::contains`.
- **ruff, ruff format --check and mypy:** clean on every file added or changed.
- **Suites added:**
  - unit: `test_explorer_provenance.py`, `test_csharp_extract.py`, `test_files_look_spec.py`, and
    `test_conformance_cases.py` (updated);
  - integration: `test_explorer_provenance.py`, `test_files_conformance_cases.py`, `test_files_look_spec.py`;
  - Rust: the core's unit tests and `tests/conformance.rs`.
- **Red drills:** 9 for Phase 0, all caught and restored green, each recorded in `reports/red-drills.json`:
  - files-look-spec-current, files-look-merge-order;
  - explorer-provenance-mpl-marked-mit, explorer-provenance-source-licence;
  - files-natural-leading-zeros, files-natural-dotnet-tailoring, files-cases-current;
  - explorer-drive-letter-kept-on-replug, explorer-drive-letter-state-rejects-duplicates.

## Not done

- **The stylesheet generator and ThemedIcon to SVG.** They are in the plan's Phase 0 scope line but not in this
  task's list. They belong at the start of Phase 1, before the first widgets.
- **cargo-deny.** The repository has no cargo-deny configuration, and nothing in Phase 0 requires one. Proposal: add
  `deny.toml` allowing MIT, Apache-2.0, Unicode-3.0, MPL-2.0 (for the explorer crates) and the licences already in
  the lock.
- **Timings on an idle machine.** Other sessions kept the load at 2–5 throughout, so the column view, copy and cancel
  timings are recorded as indicative.
- **Real hardware.** A real FAT or exFAT stick, re-plugging and a reboot could not be tried without root or hardware.
  To do on the reference machine in Phase 1.
- **Qt and the portal.** Why Qt does not reach the portal was not resolved.
- **The reference copies.** They are deleted from `~/.cache/neodesk-tests` at the end of Phase 0. The integration
  tests and Phase 1 fetch them again on demand (Files is 38 MB, about 4 s).
