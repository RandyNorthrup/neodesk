# Screenshots and screen recording (owner, 2026-11-23)

A native part of NeoDesk (REQ-ENVIRONMENT, AC-ENV-SCREENSHOT), in the macOS style. Agreed with the owner through
questions on 2026-11-23; nothing here is to be redesigned without asking.

## Keys

| Key | Does |
|---|---|
| Alt+Shift+Super+3 | Capture the whole screen (the monitor under the pointer; every monitor when chosen in the toolbar) |
| Alt+Shift+Super+4 | Select: drag a rectangle; **Space** switches to window pick (hover highlights a window, click captures it); Esc cancels |
| Alt+Shift+Super+5, Print Screen | The toolbar: every capture mode, recording, and options |

Shift+Super+N keeps moving the focused window to workspace N (the owner chose to keep it). The macOS keys
Shift+Super+3/4/5 are therefore not used.

## Capture modes

- **Full screen**, **active window** (the focused window, its exact frame), **region** (a rectangle; resize and move
  it before confirming, the size shown while dragging), **freehand lasso** ("fuzzy select": draw any outline with the
  pointer; the image is cut to that outline and transparent outside it, saved as PNG).
- **A window is the window alone** (owner, 2026-11-24), as on macOS: just that window's own contents, even where
  another window or a panel overlaps it on screen (Hyprland's toplevel export copies the window by itself). This is
  Space in selection mode, the toolbar's window mode and `neodesk screenshot window`; everything else is the frozen
  screen.
- **All screens saves one file per screen** (owner, 2026-11-24), as macOS does: `… (1).png`, `… (2).png`, numbered
  left to right, each at its own scale.
- Selection is pixel-exact at every output scale and across monitors.
- The overlay appears within 50 ms of the key; the screen under it is frozen at the moment of the key, so what is
  captured is what was on screen when the key was pressed.

## After a capture

- Saved to `~/Pictures/Screenshots` (`Screenshot YYYY-MM-DD at HH.MM.SS.png`) and the image copied to the clipboard.
- A thumbnail floats in the bottom-right corner for a few seconds, macOS-style: click opens it in Image Viewer
  *(inline annotate & crop editor is tracked on the post-v0.1.0 roadmap)*, drag drops the file into an app, swipe right discards it (the file is deleted). It never blocks the
  next capture.

## Recording

- From the toolbar: the whole screen, a window or a region.
- Sound, chosen in the toolbar and remembered: none (the default), system sound, microphone, or both.
- While recording, an indicator in the bar shows the elapsed time; clicking it, or the toolbar key, stops it.
- Saved as a video to `~/Pictures/Screenshots`, with the same thumbnail.

## Look

The toolbar and the selection overlay follow the theme (frosted glass, the theme's colours), like the rest of
NeoDesk; the toolbar's layout follows macOS's screenshot toolbar.
