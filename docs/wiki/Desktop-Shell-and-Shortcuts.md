# Desktop Shell & Shortcuts

Every core desktop interaction in NeoDesk is hosted by the resident `neodesk-shell` (`neodesk-warm.service`) for instant key-to-screen responsiveness.

---

## Arc Burst Dock & All Applications

Tap `Super` (or approach the bottom edge with the pointer) to wake the frosted-glass **Arc Burst Orb**, which expands into a smooth curved arc of pinned and running applications with macOS-style hover magnification, running badges, and minimized-window previews.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/dock-arc-burst.png" alt="NeoDesk Arc Burst Dock" width="90%">
</p>

Press `Super+A` (or click the grid tile on the dock) to open **All Applications** — a frosted-glass app launcher with instant search, category filters (`Internet`, `Development`, `Media`, `Graphics`, `Office`, `Utilities`, `System`, `Other`), sorting, and Favorites.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/all-apps.png" alt="NeoDesk All Applications" width="88%">
</p>

---

## Spotlight Launcher

Press `Super+Space` (`neodesk launcher`) to launch apps, jump to open windows, search files through `neodesk-indexer` (SQLite FTS5), perform exact arbitrary-precision math (`2^100`), convert units (`72 f to c`, `5 km to mi`), and optionally search browser history or live web suggestions.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/launcher.png" alt="NeoDesk Spotlight Launcher" width="82%">
</p>

---

## Window Snap Zones & Workspace Overview

- **Window Snap Zones (`Super+Z` / `neodesk snap`):** Hover or press `1–8` to snap the focused window into Left/Right Halves, Quarters, Center Focus, or Maximize with a real-time frosted-glass target preview.
- **Workspace Overview (`Super+Tab` / `neodesk overview`):** Live bird's-eye overview across workspaces.
- **Window Switcher (`F3` / `neodesk switcher`):** Grid, List, and Gallery views with native `ext-image-copy-capture-v1` window thumbnails.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/snap-zones.png" alt="NeoDesk Window Snap Zones" width="88%">
</p>

---

## Screenshots, Screen Recording, Clipboard & Colour Picker

- **macOS-Style Screenshots & Recording (`Alt+Shift+Super+3/4/5`, `Print`):** Full screen, single isolated window (native Wayland capture), adjustable region, freehand transparent lasso, and video recording with selectable system/mic/mixed audio (`wf-recorder` + `ffmpeg`). Saves to `~/Pictures/Screenshots` and copies to clipboard with a floating bottom-right preview thumbnail.
- **Clipboard History (`Super+V` / `neodesk clipboard`):** Local `0600` SQLite clipboard history with instant search, pinning, and clear controls.
- **Screen Colour Picker (`Super+Shift+C` / `neodesk colour-picker`):** Magnified pixel picker with instant HEX, RGB, HSL copy and swatch history.
- **Key OSD (`neodesk osd`) & Power Menu (`XF86PowerOff` / `neodesk power-menu`):** Instant rose-gold glass cards for brightness, keyboard backlight, volume, mute, and MPRIS media playback.

---

## Default Keyboard Shortcuts

| Shortcut | Command | Action |
|---|---|---|
| `Super` (tap) | `neodesk dock toggle` | Wake / toggle Arc Burst Dock |
| `Super + Space` | `neodesk launcher` | Toggle Spotlight Launcher |
| `Super + A` | `neodesk apps` | Toggle All Applications |
| `Super + Tab` | `neodesk overview` | Toggle Workspace Overview |
| `F3` (`XF86LaunchA`) | `neodesk switcher` | Toggle Window Switcher |
| `Super + E` | `neodesk explorer` | Open File Explorer |
| `Super + Z` | `neodesk snap` | Open Window Snap Zones |
| `Super + .` | `neodesk emoji` | Open Emoji & Symbol Picker |
| `Super + V` | `neodesk clipboard` | Open Clipboard History |
| `Super + Ctrl + K` | `neodesk keyboard` | Toggle On-Screen Keyboard |
| `Super + Shift + C` | `neodesk colour-picker` | Open Screen Colour Picker |
| `Super + ,` | `neodesk settings` | Open Settings |
| `Ctrl + Shift + Esc` | `neodesk task-manager` | Open Task Manager |
| `Super + M` | `neodesk-comp` minimize | Minimize window into the Dock |
| `Alt + Shift + Super + 3` | `neodesk screenshot screen` | Capture full screen |
| `Alt + Shift + Super + 4` | `neodesk screenshot selection` | Freeze screen for region / Space window pick |
| `Alt + Shift + Super + 5` / `Print` | `neodesk screenshot toolbar` | Open full capture & recording toolbar |
| `Power Key` (`XF86PowerOff`) | `neodesk power-menu` | Open Lock / Sleep / Restart / Shut down / Log out |
