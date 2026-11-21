# The native desktop process (`neodesk-shell`)

One resident process replaces the Python warm host (`src/neodesk/warm.py`, `surfaces.py`): the dock, All
applications, the launcher, Settings, the key OSD, the power menu, the window switcher, the wallpaper and the
prompts. It serves the same socket (`$XDG_RUNTIME_DIR/neodesk-warm.sock`) with the same requests and replies, so
the native `neodesk` command and every existing test talk to it unchanged. Read `docs/native/BRIEF.md` first.

## The dock and All applications are one surface

Agreed with the owner on 2026-11-21: All applications is part of the dock system, not an overlay the dock hands
over to. Today the dock closes and a separate overlay appears; natively, one layer surface hosts the orb, the arc
of tiles and the All applications sheet, so opening it is one continuous motion:

1. A click on the dock's apps tile (or `neodesk apps`) starts the transition; the dock does not close.
2. The glass sheet grows out of the apps tile to its full size (the sheet's corner radius, glass and position are
   the current overlay's, pixel for pixel, once it has grown).
3. Each pinned tile glides from its place on the arc to its place in the sheet's grid; the other apps fade in
   around them.
4. Closing (Esc, a click outside, the apps tile or `neodesk apps` again) reverses it: the grid gathers back into
   the arc and the orb.
5. Reduced motion: no growth or glide; the sheet appears at once, as today's overlay does with reduced motion.
6. Motion holds 60 fps; the orb's resting animation stays at its own low rate.

The surface covers the output only while the sheet is open (input region and keyboard follow), so the desktop
under the resting dock stays clickable as now.

## Looks and behaviour

Every surface is recreated from its Python implementation and certified against its pixel goldens
(`tests/golden/`) and its behaviour, re-expressed outside-in (requests, AT-SPI, simulated input). The latency
measurement (`stats`, `src/neodesk/ui/latency.py`) is ported, and the key-to-screen standard (≤ 50 ms) is
measured on the owner's machine.
