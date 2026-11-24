# File Explorer spike: minimise to a special workspace (WIN-02, Q17)

Run 2026-11-23 on the nested Hyprland 0.57.1 of the glass audit (`tests/ui/hyprland_nest.py`, scale 2), never on the
owner's compositor:

```sh
packaging/test-scope.sh .venv/bin/python -m tests.spikes.minimise_special report.json
```

Two GTK 4 test windows; the one under test is floated at (200, 150), 700x450, and has text typed in an entry and a
frame counter (tick callback). Load 2.9-3.0 during the run (busy machine: the timings below are indicative only).

## Results

| Check | Result |
|---|---|
| Hyprland 0.57 dispatchers | Lua only: `hyprctl dispatch 'hl.dsp.window.move({ workspace = "special:minimized", follow = false, window = "address:0x…" })'`; the old `movetoworkspacesilent` text form is refused (exit 7) |
| Hidden from view | yes: the window's border is drawn before (1.0) and after restore (1.0), gone while minimised (0.0); screenshots looked at |
| Listed while minimised | yes: `hyprctl clients` keeps it, `workspace.name = "special:minimized"`, `mapped = true`, `hidden = false` |
| Focus | moves to the other window while minimised; back to the window after restore + `hl.dsp.focus` |
| State kept | entry text kept; the process lives on |
| Drawing while minimised | 0 frames in 3 s (60 fps shown): Hyprland stops frame callbacks, so a minimised File Explorer costs no rendering |
| Restore | `hl.dsp.window.move({ workspace = <original id>, follow = false, … })` + `hl.dsp.focus`: same workspace, position, size and floating state, exactly |
| Timings (20 rounds, hyprctl round trip included, hyprctl alone ≈ 10 ms) | minimise median 12.2 ms (max 41.8); restore + focus median 20.5 ms (max 33.3) |
| Client-requested minimise | GTK sends `xdg_toplevel.set_minimized` (`GdkToplevel.minimize()` returned True), but Hyprland's Lua event `window.minimize` fired 0 times for it with `hl.on("window.minimize", …)`, so a compositor-side hook does not catch other apps' minimise buttons |
| The special workspace | not shown on the monitor (`specialWorkspace` empty); it would appear if someone toggled `special:minimized` |

## Decision

- File Explorer's minimise button moves its own window: it asks Hyprland (through `neodesk-core::compositor`, which
  already talks Lua over `hyprctl`/the socket) to move the window to `special:minimized` without following, and
  remembers the original workspace itself.
- Restore = move back to the remembered workspace (or the active one if it is gone) + focus. The dock and the
  switcher find minimised windows in the client list by their workspace name `special:minimized` and restore them
  the same way; NeoDesk needs one shared "minimised" helper in `neodesk-core::compositor` (dock, switcher, File
  Explorer).
- Not relying on `xdg_toplevel.set_minimized` (Hyprland 0.57 does not deliver it to the Lua hook). Other apps'
  minimise buttons stay as Hyprland has them; worth re-checking on each Hyprland update.

## Phase 1 changes

- WIN-02 needs the shared minimise/restore helper in `neodesk-core::compositor` and the dock/switcher reading
  `special:minimized` (the dock part sits with OPS-36/WIN-14 in Phase 5 unless the owner wants it earlier).
- Dispatchers must be written in Hyprland's Lua form (0.57).

## The hang of the first long run (fixed)

A run of this spike hung for hours: the driver read the test window's answer with a blocking `readline()` and no
time limit, and the window (reading its requests through Python's buffered `sys.stdin`) never answered the
"minimize" request. Both ends are fixed: the window reads its requests unbuffered from the file descriptor, and every
read of its answers has a 10 s ceiling (`read_line`), failing with a message naming what was awaited.
