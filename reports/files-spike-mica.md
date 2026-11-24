# File Explorer spike: Mica from the wallpaper (THEME-03, Q4)

## What was run

`crates/neodesk-explorer/examples/spike_mica.rs` is a borderless GTK 4 window that draws Mica itself:

- the wallpaper, scaled to cover the monitor;
- offset by the window's position, which it reads from Hyprland's socket every 16 ms (`j/clients`, its own pid);
- blurred (radius 60 logical px);
- a luminosity blend with the tint colour (the wallpaper's colours, the tint's lightness);
- the tint at its opacity on top.

It blurs in one of two ways:

- **live:** a `GskBlurNode` on every frame;
- **baked:** the whole monitor's wallpaper is blurred once on the GPU (`GskRenderer::render_texture`) and each frame only
  crops that texture.

`tests/spikes/mica.py` drives it on the nested Hyprland of the glass audit (`tests/ui/hyprland_nest.py`), never on the
owner's session. The wallpaper is staged: a rainbow from left to right, so the hue at a point of the window says which
part of the wallpaper is drawn there. For each variant the driver:

- measures 120 frames drawn back to back;
- moves the window five times and times each move to the first frame drawn at the new place (`CLOCK_MONOTONIC` on both
  sides);
- reads the window's memory;
- checks the hue on screen against the wallpaper behind the window at each place;
- keeps a screenshot, which was looked at.

Command:

```sh
packaging/test-scope.sh .venv/bin/python -m tests.spikes.mica reports/files-spike-mica.json
```

## Results

Measured on a debug build at load 1.9–2.2, with other sessions working. All waits had a ceiling and the whole run had
a 30-minute timeout. The data is in `reports/files-spike-mica.json`.

| Variant | Paint (CPU, median) | Frame interval median / max | Move → frame median / max | RSS | Largest hue error |
|---|---|---|---|---|---|
| live, Mica, dark | 0.09 ms | 16.67 / 17.5 ms | 36.0 / 52.2 ms | 143.7 MB | 3.8° |
| baked, Mica, dark | 0.08 ms | 16.66 / 17.9 ms | 32.6 / 39.2 ms | 145.1 MB | 3.8° |
| baked, Mica Alt, dark | 0.07 ms | 16.67 / 24.0 ms | 33.1 / 58.5 ms | 145.3 MB | 1.9° |
| baked, Mica, light | 0.08 ms | 16.67 / 22.7 ms | 32.9 / 34.7 ms | 145.1 MB | 4.6° |

- **Both blurs hold 60 fps.** On this GPU the frame interval stays at the 16.7 ms refresh either way. GSK caches the
  live blur between identical frames, so the CPU paint time barely differs.
- **Baked is the more predictable cost:** a single blur per wallpaper and monitor, and each frame is a crop. The live
  blur's cost would grow during a move, when every frame shows a different region.
- **The backdrop follows moves.** At every place the hue on screen matched the wallpaper behind the window within 5°
  (the tolerance was 12°).
- **Latency comes from polling.** About 33 ms from the compositor moving the window to the frame drawn there: the
  16 ms poll, plus a socket round trip, plus the next frame. Hyprland 0.57 sends no event when a window is moved or
  resized (the minimise spike confirmed it), so the position has to be asked for.
- **Looked at:**
  - Dark Mica is a near-black surface with a faint warm-to-cool cast, as on Windows.
  - Light Mica is a pale pastel wash of the wallpaper's colours.
  - Mica Alt dark is darker still, with more of the wallpaper's hue, because its tint opacity is 0.

## Decision

1. File Explorer draws Mica itself, as Q4 says, from NeoDesk's `[wallpaper]` image:
   - the wallpaper is blurred once per wallpaper, monitor and theme into a GPU texture;
   - each frame crops that texture at the window's position;
   - the luminosity blend and the tint go on top.
   No compositor blur is needed for Mica; Acrylic still uses `backdrop-filter`.
2. The window's position is read from Hyprland's socket, not waited for. File Explorer polls about every 16 ms only
   while its window can be moving:
   - from the start of a pointer drag on its title bar until a short while after it ends;
   - on workspace, monitor and fullscreen events.
   It does not poll at idle, so the idle budget stays at no wake-ups.
3. The tint colours come from WinUI (`Common_themeresources_any.xaml`): Mica #202020 / #F3F3F3, Mica Alt
   #0A0A0A / #DADADA. The opacities are not in any open source; Files keeps `MicaController`'s defaults. The spike
   uses the values other reimplementations of Mica use:
   - Mica: tint opacity 0.8 dark, 0.5 light;
   - Mica Alt: tint opacity 0 dark, 0.5 light;
   - luminosity opacity 1 for both.
   They stay provisional until a Windows capture (Q27) or the owner's eye settles them.

## What this changes in the Phase 1 plan

- The plan's line "offset by the window's position (read from the compositor and updated on move)" should say *read
  by polling while the window may be moving*, because Hyprland emits no move event.
- The Mica opacities are an open item for the owner, or for a Windows capture.
- Re-measure the move latency on the release build at idle, and on the reference machine's real Hyprland when File
  Explorer runs there.
