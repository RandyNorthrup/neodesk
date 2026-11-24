# Spike: drive letters by UUID (AC-FILES-0-4)

Decision Q13: drives get Windows letters, C: for the system drive, the others D:, E: … in order of first sight,
remembered per drive; `C:\…` is accepted in the address bar. The questions: what identifies a drive stably, which
mounts are drives, and how letters behave across re-plugs, restarts and a full alphabet.

## What was built and run

- `crates/neodesk-explorer-core/src/drive_letters.rs` (NeoDesk's own code, MIT): drive ids, the letter assignment,
  the state file and reading `X:\…` / `\\server\share\…` back to real paths, with unit tests.
- `crates/neodesk-explorer-core/examples/spike_drives.rs`: reads `/proc/self/mountinfo`, `/dev/disk/by-uuid` and
  GIO's volume monitor, assigns letters through the module into a scratch state file, twice.

```sh
cargo build -p neodesk-explorer-core --examples
packaging/test-scope.sh .venv/bin/python -m tests.spikes.explorer_file_ops drives
packaging/test-scope.sh cargo test -p neodesk-explorer-core --locked --lib drive_letters
```

Results: `reports/files-spikes.json`, key `drive_letters` (UUIDs replaced by `uuid-1`, `uuid-2`).

## Results

- This machine: five filesystems have a UUID (`/dev/disk/by-uuid`): the root ext4 (mounted at `/`), the EFI vfat
  partition (mounted at `/boot/efi`), swap, and an APFS and a vfat partition that are not mounted (the Mac side).
- Drives: the root filesystem is C:, by its UUID. The EFI partition is mounted but not shown by GIO (not a user
  mount), so it gets no letter, as Windows hides its EFI partition. The second run read the state file and gave the
  same letters.
- In the test session GIO has only its Unix volume monitor (no GVfs udisks2 monitor: it needs the system bus, which
  the sandbox refuses), so it lists no volumes; the unmounted APFS and vfat partitions, phones and network shares
  appear only through GVfs in the real session.
- Unit tests: C: for the root; D:, E: in order of first sight; a re-plugged drive keeps its letter while others come
  and go; letters survive the state file round trip; a new system drive takes C: and the old one becomes ordinary;
  with D:–Z: all held, the absent drive seen longest ago gives its letter up; a drive gets no letter only when all
  23 are held by present drives; garbled state files are rejected with the line and reason; `C:\home\me`,
  `e:/Photos`, `E:`, `..` and `\\nas\photos\2026` are read back, `C:folder` and unknown letters are not.

## Decision

- A drive is identified by its filesystem UUID (`uuid:…`, as `/dev/disk/by-uuid` names it), and a drive without one
  (network shares, phones, cameras: GVfs mounts) by the location it is mounted from (`uri:smb://nas/photos`,
  `uri:mtp://…`); never by device node or mount point, which change between plugs.
- Drives are the root filesystem (C:), GIO's user-visible mounts and volumes, and GVfs mounts; system mounts (EFI,
  `/boot`, tmpfs) have no letter.
- Letters are kept per drive like Windows' mount manager; when every letter is held, File Explorer reuses the letter
  of the absent drive seen longest ago instead of leaving the new drive without one (Windows would give none). The
  state file is `$XDG_STATE_HOME/neodesk/explorer/drive-letters`, one `LETTER<TAB>ID<TAB>LAST-SEEN` per line; a
  garbled file is reported and replaced, never half read.

## Changes to the Phase 1 plan

- Unmounted volumes (the vfat partition here) get their letter when the volume is first listed, by its UUID from
  udisks2 through GVfs, so the letter is the same before and after mounting.
- The Drives section and widget tests need udisks2 mocked on a private system bus (python-dbusmock's udisks2
  template) to list volumes in the sandbox.
- Not run: re-plugging a real stick and a reboot (no hardware or root in the sandbox); the unit tests cover the logic
  and the reference machine run in Phase 1 covers the hardware.
- NET-02's Map Network Drive picks letters from Z: downward, as Windows does; not built yet.
