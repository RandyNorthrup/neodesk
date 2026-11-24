# File Explorer spike: Mica from the wallpaper (THEME-03, Q4)

## Status: NOT done

The rendering spike (a GTK 4 window drawing the staged wallpaper at its position, blurred and tinted, following
moves on the nested Hyprland, with per-frame cost and memory) was not built: the session's time went to the other
three spikes and to fixing the minimise spike's hang. What was established on the way:

## Findings that settle part of the design

- **Tint colours** (open source): WinUI 3 at winui3/release/2.7.0 (commit 1b5b1a0c),
  `src/controls/dev/CommonStyles/Common_themeresources_any.xaml`: `SolidBackgroundFillColorBase` #202020 (Dark,
  line 68) / #F3F3F3 (Light, line 272) and `SolidBackgroundFillColorBaseAlt` #0A0A0A (Dark, line 75) / #DADADA
  (Light, line 279); these are Mica's and Mica Alt's base colours (and fallbacks).
- **Opacities are not in any open source.** Files sets only `MicaController.Kind` (`Base`/`BaseAlt`,
  `src/Files.App/Helpers/UI/AppSystemBackdrop.cs` lines 108-122) and keeps the controller's defaults; `MicaBackdrop`
  in WinUI (`src/controls/dev/Materials/MicaBackdrop/MicaBackdrop.cpp`) only forwards `Kind`; `MicaController` lives
  in the closed composition part of the Windows App SDK (not in microsoft/WindowsAppSDK v2.7.0's tree), and Microsoft
  Learn's `MicaController.TintOpacity` page gives no default. Files' Thin Acrylic values are explicit
  (AppSystemBackdrop.cs lines 152-162: Light tint #D3D3D3 opacity 0, luminosity 0.44; Dark tint #545454 opacity 0,
  luminosity 0.64). Mica's tint and luminosity opacities therefore need a Windows capture (Q27) or a stated
  approximation the owner judges.
- **Window position**: Hyprland 0.57 reports no event when a floating window is moved or resized (its IPC events
  and Lua `hl.on` events cover open, close, focus, workspace moves, fullscreen, floating and pin state, but no
  geometry), so File Explorer cannot follow moves by events alone: it must read its position (`j/clients` or Lua
  `hl.get_window`) when a move can have happened (pointer drag end, `window.update_state`, workspace and monitor
  events) or poll while a drag is under way.

## Decision so far, and what remains for Phase 1

- Mica is drawn by File Explorer (as planned): the wallpaper from `[wallpaper]`, scaled to the monitor, offset by the
  window's position, blurred (GskBlurNode through `snapshot.push_blur`, or a blurred, downscaled texture made once
  per wallpaper and monitor: the cheaper one to be measured), then the luminosity and tint layers over it with the
  colours above.
- Remaining spike work, first in Phase 1: build it, measure per-frame cost of both blur strategies and move-to-update
  latency on the nested Hyprland, choose the opacities (Windows capture or approximation agreed with the owner).
